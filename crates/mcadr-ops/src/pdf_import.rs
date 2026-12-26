//! Vector path extraction from PDF pages via `hayro-interpret`.

use std::f64::consts::PI;

use hayro_interpret::font::GlyphRun;
use hayro_interpret::hayro_syntax::Pdf;
use hayro_interpret::kurbo::{Affine, BezPath, PathEl, Point, Rect};
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache, InterpreterSettings, Paint, SoftMask,
    StrokeProps, TransformExt, interpret_page,
};
use mcadr_math::Vec2;

const PT_TO_MM: f64 = 25.4 / 72.0;
const DEGENERATE_TOL_MM: f64 = 1e-3;
const CIRCLE_FIT_REL_TOL: f64 = 1e-2;
const ARC_FIT_REL_TOL: f64 = 1e-3;
const ARC_FIT_ABS_TOL_MM: f64 = 0.01;
const MIN_ARC_SPAN_RAD: f64 = 0.05;
const MAX_ARC_SPAN_RAD: f64 = PI - 1e-3;
const MAX_ARC_RADIUS_MM: f64 = 1e6;

/// Underlay placement parameters matching `mcadr-view`'s `Underlay::pixel_to_world`.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfPlacement {
    pub width_px: u32,
    pub height_px: u32,
    pub scale: f64,
    pub center: [f64; 2],
    pub rotation_deg: f64,
    pub crop: Option<[u32; 4]>,
}

/// Options controlling PDF vector extraction.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfImportOptions {
    /// 1-based page index.
    pub page: u32,
    /// Optional underlay placement mapping page coordinates into sketch mm.
    pub placement: Option<PdfPlacement>,
    /// Optional lower bound on stroke width (mm).
    pub min_stroke_mm: Option<f64>,
    /// Optional upper bound on stroke width (mm).
    pub max_stroke_mm: Option<f64>,
}

impl Default for PdfImportOptions {
    fn default() -> Self {
        Self { page: 1, placement: None, min_stroke_mm: None, max_stroke_mm: None }
    }
}

/// Extracted curve primitive in sketch coordinates (mm, Y up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PdfCurve {
    Line { from: Vec2, to: Vec2 },
    Arc { center: Vec2, from: Vec2, to: Vec2 },
    Circle { center: Vec2, radius: f64 },
    Bezier { from: Vec2, c1: Vec2, c2: Vec2, to: Vec2 },
}

/// One extracted vector primitive with its stroke style.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfVectorItem {
    pub curve: PdfCurve,
    pub stroke_width_mm: f64,
    pub stroke_rgb: Option<[u8; 3]>,
}

/// Result of extracting vector paths from a single PDF page.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfVectors {
    pub page: u32,
    pub page_count: u32,
    pub page_size_pt: [f64; 2],
    pub items: Vec<PdfVectorItem>,
    pub raster_images: usize,
    pub skipped: usize,
}

#[derive(Clone, Copy)]
enum RawSeg {
    Line(Point, Point),
    Cubic(Point, Point, Point, Point),
}

struct Subpath {
    segs: Vec<RawSeg>,
    closed: bool,
}

#[derive(Clone, Copy)]
struct PixelBbox {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

impl PixelBbox {
    fn from_point(p: Point) -> Self {
        Self { min_x: p.x, min_y: p.y, max_x: p.x, max_y: p.y }
    }

    fn include(&mut self, p: Point) {
        self.min_x = self.min_x.min(p.x);
        self.min_y = self.min_y.min(p.y);
        self.max_x = self.max_x.max(p.x);
        self.max_y = self.max_y.max(p.y);
    }

    fn union(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }

    fn intersects_crop(self, crop: [u32; 4]) -> bool {
        let cx0 = f64::from(crop[0]);
        let cy0 = f64::from(crop[1]);
        let cx1 = cx0 + f64::from(crop[2]);
        let cy1 = cy0 + f64::from(crop[3]);
        self.max_x >= cx0 && self.min_x <= cx1 && self.max_y >= cy0 && self.min_y <= cy1
    }
}

struct PageMapper {
    page_w: f64,
    page_h: f64,
    placement: Option<PlacementTransform>,
}

struct PlacementTransform {
    px_per_pt_x: f64,
    px_per_pt_y: f64,
    half_w: f64,
    half_h: f64,
    scale: f64,
    center: [f64; 2],
    sin_r: f64,
    cos_r: f64,
    crop: Option<[u32; 4]>,
}

impl PageMapper {
    fn new(page_w: f64, page_h: f64, placement: Option<&PdfPlacement>) -> Result<Self, String> {
        let placement = match placement {
            Some(pl) => {
                if pl.width_px == 0 || pl.height_px == 0 {
                    return Err(format!("invalid PDF placement size {} x {}", pl.width_px, pl.height_px));
                }
                if !pl.scale.is_finite() || pl.scale <= 0.0 {
                    return Err("invalid PDF placement scale: must be positive and finite".into());
                }
                if !pl.center.iter().all(|v| v.is_finite()) {
                    return Err("invalid PDF placement center: must be finite".into());
                }
                if !pl.rotation_deg.is_finite() {
                    return Err("invalid PDF placement rotation_deg: must be finite".into());
                }
                if let Some([cx, cy, cw, ch]) = pl.crop
                    && (cw == 0 || ch == 0 || cx.saturating_add(cw) > pl.width_px || cy.saturating_add(ch) > pl.height_px)
                {
                    return Err(format!("invalid PDF crop [{cx}, {cy}, {cw}, {ch}] for {} x {}", pl.width_px, pl.height_px));
                }
                let (sin_r, cos_r) = libm::sincos(pl.rotation_deg * PI / 180.0);
                Some(PlacementTransform {
                    px_per_pt_x: f64::from(pl.width_px) / page_w,
                    px_per_pt_y: f64::from(pl.height_px) / page_h,
                    half_w: 0.5 * f64::from(pl.width_px),
                    half_h: 0.5 * f64::from(pl.height_px),
                    scale: pl.scale,
                    center: pl.center,
                    sin_r,
                    cos_r,
                    crop: pl.crop,
                })
            }
            None => None,
        };
        Ok(Self { page_w, page_h, placement })
    }

    fn to_world(&self, pt: Point) -> Vec2 {
        match &self.placement {
            Some(pl) => {
                let px = pt.x * pl.px_per_pt_x;
                let py = pt.y * pl.px_per_pt_y;
                let lx = (px - pl.half_w) * pl.scale;
                let ly = (pl.half_h - py) * pl.scale;
                Vec2::new(pl.center[0] + pl.cos_r * lx - pl.sin_r * ly, pl.center[1] + pl.sin_r * lx + pl.cos_r * ly)
            }
            None => {
                let _ = self.page_w;
                Vec2::new(pt.x * PT_TO_MM, (self.page_h - pt.y) * PT_TO_MM)
            }
        }
    }

    fn crop(&self) -> Option<[u32; 4]> {
        self.placement.as_ref().and_then(|pl| pl.crop)
    }

    fn point_to_px(&self, pt: Point) -> Option<Point> {
        self.placement.as_ref().map(|pl| Point::new(pt.x * pl.px_per_pt_x, pt.y * pl.px_per_pt_y))
    }

    fn seg_bbox_px(&self, seg: RawSeg) -> Option<PixelBbox> {
        match seg {
            RawSeg::Line(a, b) => {
                let mut bb = PixelBbox::from_point(self.point_to_px(a)?);
                bb.include(self.point_to_px(b)?);
                Some(bb)
            }
            RawSeg::Cubic(p0, p1, p2, p3) => {
                let mut bb = PixelBbox::from_point(self.point_to_px(p0)?);
                bb.include(self.point_to_px(p1)?);
                bb.include(self.point_to_px(p2)?);
                bb.include(self.point_to_px(p3)?);
                Some(bb)
            }
        }
    }

    fn in_crop(&self, seg: RawSeg) -> bool {
        let Some(crop) = self.crop() else { return true };
        self.seg_bbox_px(seg).is_some_and(|bb| bb.intersects_crop(crop))
    }

    fn subpath_in_crop(&self, segs: &[RawSeg]) -> bool {
        let Some(crop) = self.crop() else { return true };
        let mut iter = segs.iter().filter_map(|&s| self.seg_bbox_px(s));
        let Some(first) = iter.next() else { return false };
        let total = iter.fold(first, PixelBbox::union);
        total.intersects_crop(crop)
    }
}

struct VectorDevice {
    mapper: PageMapper,
    min_stroke_mm: Option<f64>,
    max_stroke_mm: Option<f64>,
    items: Vec<PdfVectorItem>,
    raster_images: usize,
    skipped: usize,
}

impl VectorDevice {
    fn stroke_accepted(&self, width_mm: f64) -> bool {
        if let Some(min) = self.min_stroke_mm
            && width_mm < min
        {
            return false;
        }
        if let Some(max) = self.max_stroke_mm
            && width_mm > max
        {
            return false;
        }
        true
    }

    fn push_stroke(&mut self, path: &BezPath, transform: Affine, paint: &Paint<'_>, stroke: &StrokeProps) {
        let stroke_width_mm = stroke_width_in_mm(stroke.line_width, transform);
        let stroke_rgb = paint_rgb(paint);
        let subpaths = collect_subpaths(path, transform);

        if !self.stroke_accepted(stroke_width_mm) {
            for sp in subpaths {
                self.skipped += sp.segs.len();
            }
            return;
        }

        for sp in subpaths {
            if sp.segs.is_empty() {
                continue;
            }
            if sp.closed && sp.segs.len() == 4 {
                if !self.mapper.subpath_in_crop(&sp.segs) {
                    self.skipped += sp.segs.len();
                    continue;
                }
                if let Some(circle) = try_fit_circle(&sp.segs, &self.mapper) {
                    self.items.push(PdfVectorItem { curve: circle, stroke_width_mm, stroke_rgb });
                    continue;
                }
            }

            for seg in sp.segs {
                if !self.mapper.in_crop(seg) {
                    self.skipped += 1;
                    continue;
                }
                match seg {
                    RawSeg::Line(a, b) => {
                        let from = self.mapper.to_world(a);
                        let to = self.mapper.to_world(b);
                        if dist(from, to) <= DEGENERATE_TOL_MM {
                            self.skipped += 1;
                        } else {
                            self.items.push(PdfVectorItem { curve: PdfCurve::Line { from, to }, stroke_width_mm, stroke_rgb });
                        }
                    }
                    RawSeg::Cubic(p0, p1, p2, p3) => {
                        let from = self.mapper.to_world(p0);
                        let c1 = self.mapper.to_world(p1);
                        let c2 = self.mapper.to_world(p2);
                        let to = self.mapper.to_world(p3);
                        if dist(from, to) <= DEGENERATE_TOL_MM && dist(from, c1) <= DEGENERATE_TOL_MM && dist(from, c2) <= DEGENERATE_TOL_MM {
                            self.skipped += 1;
                            continue;
                        }
                        let curve = try_fit_arc(from, c1, c2, to).unwrap_or(PdfCurve::Bezier { from, c1, c2, to });
                        self.items.push(PdfVectorItem { curve, stroke_width_mm, stroke_rgb });
                    }
                }
            }
        }
    }
}

impl<'a> Device<'a> for VectorDevice {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, draw_mode: &DrawMode) {
        match draw_mode {
            DrawMode::Stroke(stroke) | DrawMode::FillAndStroke(_, stroke) => {
                self.push_stroke(path, props.transform, &props.paint, stroke);
            }
            DrawMode::Fill(_) | DrawMode::Invisible => {}
        }
    }

    fn push_clip_path(&mut self, _: &ClipPath) {}

    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}

    fn draw_glyph_run(&mut self, _: &GlyphRun<'_, 'a>, _: DrawProps<'a>, _: &DrawMode) {}

    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {
        self.raster_images += 1;
    }

    fn pop_clip(&mut self) {}

    fn pop_transparency_group(&mut self) {}
}

/// Extracts stroked vector paths from a single PDF page into sketch coordinates (mm, Y up).
pub fn extract_pdf_vectors(bytes: &[u8], options: &PdfImportOptions) -> Result<PdfVectors, String> {
    if options.page == 0 {
        return Err("PDF page index must be >= 1".into());
    }
    if let Some(min) = options.min_stroke_mm
        && (!min.is_finite() || min < 0.0)
    {
        return Err("min_stroke_mm must be a non-negative finite number".into());
    }
    if let Some(max) = options.max_stroke_mm
        && (!max.is_finite() || max < 0.0)
    {
        return Err("max_stroke_mm must be a non-negative finite number".into());
    }
    if let (Some(min), Some(max)) = (options.min_stroke_mm, options.max_stroke_mm)
        && min > max
    {
        return Err("min_stroke_mm cannot exceed max_stroke_mm".into());
    }

    let pdf = Pdf::new(bytes.to_vec()).map_err(|e| format!("failed to parse PDF: {e}"))?;
    let pages = pdf.pages();
    let page_count = u32::try_from(pages.len()).map_err(|_| "PDF has too many pages".to_string())?;
    if page_count == 0 {
        return Err("PDF contains no pages".into());
    }
    let page_index = usize::try_from(options.page - 1).map_err(|_| "invalid PDF page index".to_string())?;
    let page = pages.get(page_index).ok_or_else(|| format!("PDF page {} is out of range (1..={page_count})", options.page))?;

    let (pw_f32, ph_f32) = page.render_dimensions();
    let pw = f64::from(pw_f32);
    let ph = f64::from(ph_f32);
    if !pw.is_finite() || !ph.is_finite() || pw <= 0.0 || ph <= 0.0 {
        return Err(format!("PDF page {} has invalid dimensions ({pw} x {ph})", options.page));
    }

    let mapper = PageMapper::new(pw, ph, options.placement.as_ref())?;
    let initial = page.initial_transform(true).to_kurbo();
    let cache = InterpreterCache::new();
    let mut context = Context::new(initial, Rect::new(0.0, 0.0, pw, ph), &cache, page.xref(), InterpreterSettings::default());
    let mut device = VectorDevice {
        mapper,
        min_stroke_mm: options.min_stroke_mm,
        max_stroke_mm: options.max_stroke_mm,
        items: Vec::new(),
        raster_images: 0,
        skipped: 0,
    };

    interpret_page(page, &mut context, &mut device);

    Ok(PdfVectors {
        page: options.page,
        page_count,
        page_size_pt: [pw, ph],
        items: device.items,
        raster_images: device.raster_images,
        skipped: device.skipped,
    })
}

fn stroke_width_in_mm(line_width: f32, transform: Affine) -> f64 {
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let sx = libm::hypot(a, b);
    let sy = libm::hypot(c, d);
    let avg_scale = 0.5 * (sx + sy);
    let width = f64::from(line_width) * avg_scale * PT_TO_MM;
    if width.is_finite() && width >= 0.0 { width } else { 0.0 }
}

fn paint_rgb(paint: &Paint<'_>) -> Option<[u8; 3]> {
    match paint {
        Paint::Color(color) => {
            let [r, g, b, _] = color.to_rgba().to_rgba8();
            Some([r, g, b])
        }
        Paint::Pattern(_) => None,
    }
}

fn collect_subpaths(path: &BezPath, transform: Affine) -> Vec<Subpath> {
    let mut subpaths: Vec<Subpath> = Vec::new();
    let mut segs: Vec<RawSeg> = Vec::new();
    let mut start = Point::ZERO;
    let mut cur = Point::ZERO;

    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) => {
                if !segs.is_empty() {
                    subpaths.push(Subpath { segs: std::mem::take(&mut segs), closed: false });
                }
                let tp = transform * p;
                start = tp;
                cur = tp;
            }
            PathEl::LineTo(p) => {
                let tp = transform * p;
                segs.push(RawSeg::Line(cur, tp));
                cur = tp;
            }
            PathEl::QuadTo(q1, q2) => {
                let tq1 = transform * q1;
                let tq2 = transform * q2;
                let c1 = Point::new(cur.x + (2.0 / 3.0) * (tq1.x - cur.x), cur.y + (2.0 / 3.0) * (tq1.y - cur.y));
                let c2 = Point::new(tq2.x + (2.0 / 3.0) * (tq1.x - tq2.x), tq2.y + (2.0 / 3.0) * (tq1.y - tq2.y));
                segs.push(RawSeg::Cubic(cur, c1, c2, tq2));
                cur = tq2;
            }
            PathEl::CurveTo(p1, p2, p3) => {
                let tp1 = transform * p1;
                let tp2 = transform * p2;
                let tp3 = transform * p3;
                segs.push(RawSeg::Cubic(cur, tp1, tp2, tp3));
                cur = tp3;
            }
            PathEl::ClosePath => {
                if libm::hypot(cur.x - start.x, cur.y - start.y) > 1e-6 {
                    segs.push(RawSeg::Line(cur, start));
                }
                if !segs.is_empty() {
                    subpaths.push(Subpath { segs: std::mem::take(&mut segs), closed: true });
                }
                cur = start;
            }
        }
    }

    if !segs.is_empty() {
        subpaths.push(Subpath { segs, closed: false });
    }
    subpaths
}

fn dist(a: Vec2, b: Vec2) -> f64 {
    libm::hypot(a.x - b.x, a.y - b.y)
}

fn cubic_eval(p0: Vec2, c1: Vec2, c2: Vec2, p3: Vec2, t: f64) -> Vec2 {
    let u = 1.0 - t;
    let b0 = u * u * u;
    let b1 = 3.0 * u * u * t;
    let b2 = 3.0 * u * t * t;
    let b3 = t * t * t;
    Vec2::new(b0 * p0.x + b1 * c1.x + b2 * c2.x + b3 * p3.x, b0 * p0.y + b1 * c1.y + b2 * c2.y + b3 * p3.y)
}

fn wrap_signed_angle(angle: f64) -> f64 {
    let mut a = angle;
    while a > PI {
        a -= 2.0 * PI;
    }
    while a < -PI {
        a += 2.0 * PI;
    }
    a
}

fn angle_from(center: Vec2, p: Vec2) -> f64 {
    libm::atan2(p.y - center.y, p.x - center.x)
}

/// Recognizes a closed 4-segment cubic Bezier circle approximation.
fn try_fit_circle(segs: &[RawSeg], mapper: &PageMapper) -> Option<PdfCurve> {
    if segs.len() != 4 {
        return None;
    }
    let z = Vec2::new(0.0, 0.0);
    let mut cubics = [(z, z, z, z); 4];
    for (i, seg) in segs.iter().enumerate() {
        let RawSeg::Cubic(p0, p1, p2, p3) = *seg else { return None };
        cubics[i] = (mapper.to_world(p0), mapper.to_world(p1), mapper.to_world(p2), mapper.to_world(p3));
    }

    // Subpath endpoints must form a closed chain.
    for i in 0..4 {
        let next = (i + 1) % 4;
        if dist(cubics[i].3, cubics[next].0) > DEGENERATE_TOL_MM * 10.0 {
            return None;
        }
    }

    let center = Vec2::new(0.25 * cubics.iter().map(|c| c.0.x).sum::<f64>(), 0.25 * cubics.iter().map(|c| c.0.y).sum::<f64>());
    let radius = 0.25 * cubics.iter().map(|c| dist(c.0, center)).sum::<f64>();
    if !radius.is_finite() || radius <= DEGENERATE_TOL_MM {
        return None;
    }

    let tol = CIRCLE_FIT_REL_TOL * radius;
    let mut signed_sum = 0.0;
    let mut expected_sign = 0.0f64;

    for &(p0, c1, c2, p3) in &cubics {
        if libm::fabs(dist(p0, center) - radius) > tol {
            return None;
        }
        let d_ang = wrap_signed_angle(angle_from(center, p3) - angle_from(center, p0));
        if libm::fabs(d_ang) < 0.4 || libm::fabs(d_ang) > 2.2 {
            return None;
        }
        if expected_sign == 0.0 {
            expected_sign = if d_ang > 0.0 { 1.0 } else { -1.0 };
        } else if d_ang * expected_sign <= 0.0 {
            return None;
        }
        signed_sum += d_ang;

        for &t in &[0.25, 0.5, 0.75] {
            let q = cubic_eval(p0, c1, c2, p3, t);
            if libm::fabs(dist(q, center) - radius) > tol {
                return None;
            }
        }
    }

    if libm::fabs(libm::fabs(signed_sum) - 2.0 * PI) > 0.1 {
        return None;
    }

    Some(PdfCurve::Circle { center, radius })
}

/// Fits a circle through three points `(a, b, c)` using exact circumcenter algebra.
fn circumcenter(a: Vec2, b: Vec2, c: Vec2) -> Option<(Vec2, f64)> {
    let ax = a.x;
    let ay = a.y;
    let bx = b.x;
    let by = b.y;
    let cx = c.x;
    let cy = c.y;
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if !d.is_finite() || libm::fabs(d) <= 1e-9 {
        return None;
    }
    let a2 = ax * ax + ay * ay;
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
    let uy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
    if !ux.is_finite() || !uy.is_finite() {
        return None;
    }
    let center = Vec2::new(ux, uy);
    let radius = dist(a, center);
    if !radius.is_finite() || radius <= DEGENERATE_TOL_MM || radius >= MAX_ARC_RADIUS_MM {
        return None;
    }
    Some((center, radius))
}

/// Recognizes a single cubic Bezier segment that closely approximates a circular arc (< pi).
/// Returns an `Arc` oriented CCW from `from` to `to` to match `mcadr-sketch`'s convention.
fn try_fit_arc(p0: Vec2, c1: Vec2, c2: Vec2, p3: Vec2) -> Option<PdfCurve> {
    if dist(p0, p3) <= DEGENERATE_TOL_MM {
        return None;
    }
    let mid = cubic_eval(p0, c1, c2, p3, 0.5);
    let (center, radius) = circumcenter(p0, mid, p3)?;

    let a0 = angle_from(center, p0);
    let am = angle_from(center, mid);
    let a3 = angle_from(center, p3);
    let d1 = wrap_signed_angle(am - a0);
    let d2 = wrap_signed_angle(a3 - am);
    if d1 * d2 <= 0.0 {
        return None;
    }
    let span = d1 + d2;
    let abs_span = libm::fabs(span);
    if !(MIN_ARC_SPAN_RAD..=MAX_ARC_SPAN_RAD).contains(&abs_span) {
        return None;
    }

    let tol = (ARC_FIT_REL_TOL * radius).min(ARC_FIT_ABS_TOL_MM);
    let sign = if span > 0.0 { 1.0 } else { -1.0 };
    let mut prev_progress = 0.0;

    for &t in &[0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875] {
        let q = cubic_eval(p0, c1, c2, p3, t);
        if libm::fabs(dist(q, center) - radius) >= tol {
            return None;
        }
        let progress = wrap_signed_angle(angle_from(center, q) - a0) * sign;
        if progress <= prev_progress || progress >= abs_span {
            return None;
        }
        prev_progress = progress;
    }

    let (from, to) = if span > 0.0 { (p0, p3) } else { (p3, p0) };
    Some(PdfCurve::Arc { center, from, to })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn build_pdf(page_w_pt: f64, page_h_pt: f64, content: &str, image_xobj: Option<&str>) -> Vec<u8> {
        let mut objs: Vec<String> = Vec::new();
        // 1: Catalog, 2: Pages, 3: Page, 4: Content stream, optional 5: Image XObject
        objs.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
        objs.push("<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string());
        let resources = if image_xobj.is_some() { "<< /XObject << /Im0 5 0 R >> >>" } else { "<< >>" };
        objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_w_pt} {page_h_pt}] /Resources {resources} /Contents 4 0 R >>"));
        objs.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
        if let Some(img) = image_xobj {
            objs.push(img.to_string());
        }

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
        out
    }

    fn circle_path_pt(cx: f64, cy: f64, r: f64) -> String {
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
    fn extracts_lines_circle_arc_bezier_and_quad() {
        let r_circle = 10.0 / PT_TO_MM;
        let r_arc = 15.0 / PT_TO_MM;
        let k_arc = 4.0 * (libm::sqrt(2.0) - 1.0) / 3.0 * r_arc;
        let lw_thick = 0.5 / PT_TO_MM;
        let lw_thin = 0.25 / PT_TO_MM;

        let content = format!(
            // Thick red line from (10,10) to (60,10) mm
            "{lw_thick:.4} w 1 0 0 RG\n{:.4} {:.4} m {:.4} {:.4} l S\n\
             // Thin blue circle centered at (30,40) mm with R=10 mm\n\
             {lw_thin:.4} w 0 0 1 RG\n{}\n\
             // Quarter-circle arc centered at (50,50) mm with R=15 mm (clockwise in PDF -> flipped to CCW)\n\
             0 0 0 RG\n{:.4} {:.4} m {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} c S\n\
             // Non-circular cubic Bezier (S-curve)\n\
             10 10 m 20 80 80 -30 120 20 c S\n",
            10.0 / PT_TO_MM,
            10.0 / PT_TO_MM,
            60.0 / PT_TO_MM,
            10.0 / PT_TO_MM,
            circle_path_pt(30.0 / PT_TO_MM, 40.0 / PT_TO_MM, r_circle),
            50.0 / PT_TO_MM,
            50.0 / PT_TO_MM + r_arc,
            50.0 / PT_TO_MM + k_arc,
            50.0 / PT_TO_MM + r_arc,
            50.0 / PT_TO_MM + r_arc,
            50.0 / PT_TO_MM + k_arc,
            50.0 / PT_TO_MM + r_arc,
            50.0 / PT_TO_MM,
        );

        let pdf = build_pdf(283.4646, 283.4646, &content, None); // 100 x 100 mm
        let v = extract_pdf_vectors(&pdf, &PdfImportOptions::default()).unwrap();
        assert_eq!(v.page, 1);
        assert_eq!(v.page_count, 1);
        assert_eq!(v.raster_images, 0);
        assert_eq!(v.items.len(), 4, "{:?}", v.items);

        // 1: thick red line
        assert!((v.items[0].stroke_width_mm - 0.5).abs() < 1e-3, "{}", v.items[0].stroke_width_mm);
        assert_eq!(v.items[0].stroke_rgb, Some([255, 0, 0]));
        let PdfCurve::Line { from, to } = v.items[0].curve else { panic!("expected line") };
        assert!((from.x - 10.0).abs() < 0.01 && (from.y - 10.0).abs() < 0.01);
        assert!((to.x - 60.0).abs() < 0.01 && (to.y - 10.0).abs() < 0.01);

        // 2: thin blue circle
        assert!((v.items[1].stroke_width_mm - 0.25).abs() < 1e-3, "{}", v.items[1].stroke_width_mm);
        assert_eq!(v.items[1].stroke_rgb, Some([0, 0, 255]));
        let PdfCurve::Circle { center, radius } = v.items[1].curve else { panic!("expected circle: {:?}", v.items[1].curve) };
        assert!((center.x - 30.0).abs() < 0.02 && (center.y - 40.0).abs() < 0.02, "{center:?}");
        assert!((radius - 10.0).abs() < 0.02, "{radius}");

        // 3: quarter-circle arc oriented CCW
        let PdfCurve::Arc { center, from, to } = v.items[2].curve else { panic!("expected arc: {:?}", v.items[2].curve) };
        assert!((center.x - 50.0).abs() < 0.02 && (center.y - 50.0).abs() < 0.02, "{center:?}");
        let cross = (from.x - center.x) * (to.y - center.y) - (from.y - center.y) * (to.x - center.x);
        assert!(cross > 0.0, "arc must be CCW in sketch mm, cross={cross}");

        // 4: non-circular S-curve stays Bezier
        assert!(matches!(v.items[3].curve, PdfCurve::Bezier { .. }));

        // Stroke width filter keeps only thick line
        let filtered = extract_pdf_vectors(&pdf, &PdfImportOptions { min_stroke_mm: Some(0.4), ..PdfImportOptions::default() }).unwrap();
        assert_eq!(filtered.items.len(), 1);
        assert_eq!(filtered.items[0].stroke_rgb, Some([255, 0, 0]));
        assert!(filtered.skipped > 0);
    }

    #[test]
    fn maps_coordinates_with_underlay_placement_and_crop() {
        // 200 x 100 pt page. Line 1 at left (20,50)-(60,50), Line 2 at right (140,50)-(180,50).
        let content = "1 w\n20 50 m 60 50 l S\n140 50 m 180 50 l S\n";
        let pdf = build_pdf(200.0, 100.0, content, None);
        let pl = PdfPlacement {
            width_px: 400,
            height_px: 200,
            scale: 0.5, // 200 x 100 mm
            center: [10.0, 20.0],
            rotation_deg: 90.0,
            crop: Some([0, 0, 200, 200]), // left half only
        };
        let v = extract_pdf_vectors(&pdf, &PdfImportOptions { placement: Some(pl), ..PdfImportOptions::default() }).unwrap();
        assert_eq!(v.items.len(), 1);
        assert_eq!(v.skipped, 1);

        // (20, 50) pt -> px (40, 100) -> local ((-160)*0.5, 0) = (-80, 0) -> rotated +90 deg = (0, -80) + (10, 20) = (10, -60)
        let PdfCurve::Line { from, to } = v.items[0].curve else { panic!("expected line") };
        assert!((from.x - 10.0).abs() < 1e-6 && (from.y - -60.0).abs() < 1e-6, "{from:?}");
        assert!((to.x - 10.0).abs() < 1e-6 && (to.y - -20.0).abs() < 1e-6, "{to:?}");
    }

    #[test]
    fn detects_raster_only_pdf() {
        let img =
            "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\x00\nendstream";
        let content = "q 100 0 0 100 0 0 cm /Im0 Do Q";
        let pdf = build_pdf(100.0, 100.0, content, Some(img));
        let v = extract_pdf_vectors(&pdf, &PdfImportOptions::default()).unwrap();
        assert!(v.items.is_empty());
        assert_eq!(v.raster_images, 1);
    }

    #[test]
    fn rejects_bad_page_and_is_deterministic() {
        let pdf = build_pdf(100.0, 100.0, "1 w 10 10 m 90 10 l S", None);
        assert!(extract_pdf_vectors(&pdf, &PdfImportOptions { page: 0, ..PdfImportOptions::default() }).is_err());
        assert!(extract_pdf_vectors(&pdf, &PdfImportOptions { page: 2, ..PdfImportOptions::default() }).is_err());
        assert!(extract_pdf_vectors(b"not a pdf", &PdfImportOptions::default()).is_err());
        let a = extract_pdf_vectors(&pdf, &PdfImportOptions::default()).unwrap();
        let b = extract_pdf_vectors(&pdf, &PdfImportOptions::default()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn quad_to_elevates_cleanly() {
        let segs = collect_subpaths(
            &{
                let mut p = BezPath::new();
                p.move_to((0.0, 0.0));
                p.quad_to((50.0, 100.0), (100.0, 0.0));
                p
            },
            Affine::IDENTITY,
        );
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].segs.len(), 1);
        let RawSeg::Cubic(p0, c1, c2, p3) = segs[0].segs[0] else { panic!("expected cubic") };
        assert_eq!(p0, Point::new(0.0, 0.0));
        assert_eq!(p3, Point::new(100.0, 0.0));
        assert!((c1.x - 100.0 / 3.0).abs() < 1e-9 && (c1.y - 200.0 / 3.0).abs() < 1e-9);
        assert!((c2.x - 200.0 / 3.0).abs() < 1e-9 && (c2.y - 200.0 / 3.0).abs() < 1e-9);
    }
}
