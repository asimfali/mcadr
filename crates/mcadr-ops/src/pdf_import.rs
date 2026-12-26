//! Vector path extraction from PDF pages via `hayro-interpret`.

use std::collections::{BTreeMap, BTreeSet};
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

const POLY_CIRCLE_MIN_SEGS: usize = 8;
const POLY_CIRCLE_MIN_RADIUS_MM: f64 = 0.05;
const POLY_CIRCLE_REL_TOL: f64 = 0.015;
const POLY_CIRCLE_ABS_TOL_MM: f64 = 0.02;
const POLY_CIRCLE_MAX_CHORD_RATIO: f64 = 3.0;
const POLY_CIRCLE_MAX_CHORD_RADIUS_RATIO: f64 = 0.9;

const POLY_ARC_MIN_SEGS: usize = 4;
const POLY_ARC_MAX_TURN_RAD: f64 = 40.0 * PI / 180.0;
const POLY_ARC_MIN_SWEEP_RAD: f64 = 10.0 * PI / 180.0;
const POLY_ARC_MIN_CUM_TURN_RAD: f64 = 11.0 * PI / 180.0;
const POLY_ARC_MAX_SWEEP_RAD: f64 = 350.0 * PI / 180.0;
const POLY_ARC_REL_TOL: f64 = 0.015;
const POLY_ARC_ABS_TOL_MM: f64 = 0.015;
const POLY_ARC_MIN_SAGITTA_MM: f64 = 0.01;
const POLY_ARC_MAX_RADIUS_CHORD_RATIO: f64 = 50.0;
const POLY_ARC_MAX_CHORD_RATIO: f64 = 3.0;

const COLLINEAR_TOL_RAD: f64 = 1e-4;
const CHAIN_WELD_TOL_MM: f64 = 5e-3;
const CHAIN_MAX_COORD_MM: f64 = 1e12;
const ARC_CLUSTER_REL_TOL: f64 = 0.015;
const ARC_CLUSTER_ABS_TOL_MM: f64 = 0.02;
const ARC_MERGE_ANGLE_TOL_RAD: f64 = 0.02;
const FULL_CIRCLE_GAP_TOL_RAD: f64 = 0.05;
const CIRCLE_DEDUP_TOL_MM: f64 = 0.02;
const CHORD_ABSORB_MAX_RADIUS_RATIO: f64 = 0.6;
const CHORD_ABSORB_REL_TOL: f64 = 0.02;
const CHORD_ABSORB_ABS_TOL_MM: f64 = 0.03;
const CHORD_ABSORB_ANGLE_TOL_RAD: f64 = 0.05;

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

            let all_lines = sp.segs.iter().all(|s| matches!(s, RawSeg::Line(_, _)));
            if all_lines {
                self.push_line_run(&sp.segs, sp.closed, stroke_width_mm, stroke_rgb);
                continue;
            }

            let mut line_start: Option<usize> = None;
            for (idx, &seg) in sp.segs.iter().enumerate() {
                match seg {
                    RawSeg::Line(_, _) => {
                        if line_start.is_none() {
                            line_start = Some(idx);
                        }
                    }
                    RawSeg::Cubic(p0, p1, p2, p3) => {
                        if let Some(ls) = line_start.take()
                            && let Some(slice) = sp.segs.get(ls..idx)
                        {
                            self.push_line_run(slice, false, stroke_width_mm, stroke_rgb);
                        }
                        if !self.mapper.in_crop(seg) {
                            self.skipped += 1;
                            continue;
                        }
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
            if let Some(ls) = line_start
                && let Some(slice) = sp.segs.get(ls..)
            {
                self.push_line_run(slice, false, stroke_width_mm, stroke_rgb);
            }
        }
    }

    fn push_line_run(&mut self, segs: &[RawSeg], closed: bool, stroke_width_mm: f64, stroke_rgb: Option<[u8; 3]>) {
        let mut chain: Option<PolyChain> = None;
        for &seg in segs {
            let RawSeg::Line(a, b) = seg else { continue };
            let from = self.mapper.to_world(a);
            let to = self.mapper.to_world(b);
            if dist(from, to) <= DEGENERATE_TOL_MM {
                self.skipped += 1;
                continue;
            }
            let seg_in_crop = self.mapper.in_crop(seg);
            if let Some(ref mut ch) = chain {
                let connected = ch.verts.last().is_some_and(|&prev| dist(prev, from) <= DEGENERATE_TOL_MM * 10.0);
                if connected {
                    ch.verts.push(to);
                    ch.in_crop.push(seg_in_crop);
                    ch.raw_counts.push(1);
                    continue;
                }
                if let Some(finished) = chain.take() {
                    self.emit_polyline_chain(finished, stroke_width_mm, stroke_rgb);
                }
            }
            chain = Some(PolyChain { verts: vec![from, to], in_crop: vec![seg_in_crop], raw_counts: vec![1], closed: false });
        }

        if let Some(mut ch) = chain {
            let _ = closed;
            let touches_start = ch.verts.len() >= 3
                && match (ch.verts.first(), ch.verts.last()) {
                    (Some(&first), Some(&last)) => dist(first, last) <= DEGENERATE_TOL_MM * 10.0,
                    _ => false,
                };
            if touches_start {
                ch.verts.pop();
                ch.closed = true;
            }
            self.emit_polyline_chain(ch, stroke_width_mm, stroke_rgb);
        }
    }

    fn emit_polyline_chain(&mut self, chain: PolyChain, stroke_width_mm: f64, stroke_rgb: Option<[u8; 3]>) {
        self.skipped += recognize_polyline_chain(chain, stroke_width_mm, stroke_rgb, &mut self.items);
    }
}

fn recognize_polyline_chain(mut chain: PolyChain, stroke_width_mm: f64, stroke_rgb: Option<[u8; 3]>, out: &mut Vec<PdfVectorItem>) -> usize {
    let mut skipped = 0usize;
    if chain.in_crop.is_empty() {
        return skipped;
    }
    if chain.closed {
        if chain.verts.len() >= POLY_CIRCLE_MIN_SEGS
            && let Some(circle) = try_fit_polyline_circle(&chain.verts)
        {
            if chain.in_crop.iter().any(|&b| b) {
                out.push(PdfVectorItem { curve: circle, stroke_width_mm, stroke_rgb });
            } else {
                skipped += chain.raw_counts.iter().sum::<usize>();
            }
            return skipped;
        }
        rotate_closed_chain(&mut chain);
    }

    let chain = merge_collinear_chain(chain);
    let seg_count = chain.in_crop.len();
    if seg_count == 0 || chain.verts.len() != seg_count + 1 {
        return skipped;
    }

    let mut turns = vec![0.0f64; chain.verts.len()];
    for k in 1..seg_count {
        if let (Some(&a), Some(&b), Some(&c), Some(slot)) = (chain.verts.get(k - 1), chain.verts.get(k), chain.verts.get(k + 1), turns.get_mut(k)) {
            *slot = turning_angle(a, b, c);
        }
    }

    let mut i = 0;
    while i < seg_count {
        if let Some((end, arc)) = find_best_polyline_arc(&chain.verts, &turns, i) {
            let any_in_crop = chain.in_crop.get(i..end).is_some_and(|s| s.iter().any(|&b| b));
            if any_in_crop {
                out.push(PdfVectorItem { curve: arc, stroke_width_mm, stroke_rgb });
            } else {
                skipped += chain.raw_counts.get(i..end).map_or(0, |s| s.iter().sum());
            }
            i = end;
            continue;
        }

        let in_crop = chain.in_crop.get(i).copied().unwrap_or(false);
        if in_crop {
            if let (Some(&from), Some(&to)) = (chain.verts.get(i), chain.verts.get(i + 1)) {
                out.push(PdfVectorItem { curve: PdfCurve::Line { from, to }, stroke_width_mm, stroke_rgb });
            }
        } else {
            skipped += chain.raw_counts.get(i).copied().unwrap_or(0);
        }
        i += 1;
    }
    skipped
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

    let (chained, dedup_lines_skipped) = chain_and_recognize_lines(device.items);
    let (merged, merged_skipped) = merge_concentric_arcs_and_dedup_circles(chained);
    let (items, absorbed_skipped) = absorb_chords_into_arcs_and_circles(merged);
    let skipped = device.skipped + dedup_lines_skipped + merged_skipped + absorbed_skipped;

    Ok(PdfVectors { page: options.page, page_count, page_size_pt: [pw, ph], items, raster_images: device.raster_images, skipped })
}

type StyleKey = (i64, Option<[u8; 3]>);

struct ChainEdge {
    orig_idx: usize,
    u: usize,
    v: usize,
}

impl ChainEdge {
    fn other(&self, vid: usize) -> usize {
        if self.u == vid { self.v } else { self.u }
    }
}

fn line_style_key(item: &PdfVectorItem) -> StyleKey {
    (libm::round(item.stroke_width_mm * 100.0) as i64, item.stroke_rgb)
}

fn coord_in_chain_bounds(p: Vec2) -> bool {
    p.x.is_finite() && p.y.is_finite() && libm::fabs(p.x) <= CHAIN_MAX_COORD_MM && libm::fabs(p.y) <= CHAIN_MAX_COORD_MM
}

fn weld_chain_vertex(p: Vec2, verts: &mut Vec<Vec2>, grid: &mut BTreeMap<(i64, i64), Vec<usize>>) -> usize {
    let cx = libm::floor(p.x / CHAIN_WELD_TOL_MM) as i64;
    let cy = libm::floor(p.y / CHAIN_WELD_TOL_MM) as i64;
    let mut best: Option<(f64, usize)> = None;
    for dx in -1..=1 {
        for dy in -1..=1 {
            let Some(bucket) = grid.get(&(cx + dx, cy + dy)) else { continue };
            for &vid in bucket {
                let Some(&vp) = verts.get(vid) else { continue };
                let d = dist(vp, p);
                if d <= CHAIN_WELD_TOL_MM {
                    let is_better = match best {
                        None => true,
                        Some((best_d, best_id)) => d < best_d || (d == best_d && vid < best_id),
                    };
                    if is_better {
                        best = Some((d, vid));
                    }
                }
            }
        }
    }
    if let Some((_, vid)) = best {
        return vid;
    }
    let vid = verts.len();
    verts.push(p);
    grid.entry((cx, cy)).or_default().push(vid);
    vid
}

fn commit_chained_polyline(
    chain_verts: Vec<Vec2>,
    chain_orig: &[usize],
    closed: bool,
    items: &[PdfVectorItem],
    consumed: &mut [bool],
    replacements: &mut BTreeMap<usize, Vec<PdfVectorItem>>,
) {
    let seg_count = chain_orig.len();
    let Some(&anchor) = chain_orig.iter().min() else { return };
    let Some(style_item) = items.get(anchor) else { return };
    for &idx in chain_orig {
        if let Some(flag) = consumed.get_mut(idx) {
            *flag = true;
        }
    }
    let chain = PolyChain { verts: chain_verts, in_crop: vec![true; seg_count], raw_counts: vec![1; seg_count], closed };
    let mut emitted = Vec::new();
    let _ = recognize_polyline_chain(chain, style_item.stroke_width_mm, style_item.stroke_rgb, &mut emitted);
    replacements.entry(anchor).or_default().extend(emitted);
}

/// Post-pass that deduplicates overlapping undirected chords and chains separate 2-point
/// `PdfCurve::Line` items sharing style and endpoints (e.g. round-capped strokes exported by
/// `mcadr-drawing`), then runs circle/arc recognition on each chain.
fn chain_and_recognize_lines(items: Vec<PdfVectorItem>) -> (Vec<PdfVectorItem>, usize) {
    let mut groups: BTreeMap<StyleKey, Vec<usize>> = BTreeMap::new();
    for (idx, item) in items.iter().enumerate() {
        if matches!(item.curve, PdfCurve::Line { .. }) {
            groups.entry(line_style_key(item)).or_default().push(idx);
        }
    }
    if !groups.values().any(|g| g.len() >= 2) {
        return (items, 0);
    }

    let mut consumed = vec![false; items.len()];
    let mut replacements: BTreeMap<usize, Vec<PdfVectorItem>> = BTreeMap::new();
    let mut skipped = 0usize;

    for group_indices in groups.values() {
        if group_indices.len() < 2 {
            continue;
        }

        let mut verts: Vec<Vec2> = Vec::new();
        let mut grid: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
        let mut seen_edges: BTreeSet<(usize, usize)> = BTreeSet::new();
        let mut edges: Vec<ChainEdge> = Vec::new();
        let mut adj: Vec<Vec<usize>> = Vec::new();

        for &orig_idx in group_indices {
            let Some(item) = items.get(orig_idx) else { continue };
            let PdfCurve::Line { from, to } = item.curve else { continue };
            if !coord_in_chain_bounds(from) || !coord_in_chain_bounds(to) {
                continue;
            }
            let u = weld_chain_vertex(from, &mut verts, &mut grid);
            let v = weld_chain_vertex(to, &mut verts, &mut grid);
            if u == v {
                continue;
            }
            let key = (u.min(v), u.max(v));
            if !seen_edges.insert(key) {
                if let Some(flag) = consumed.get_mut(orig_idx) {
                    *flag = true;
                }
                skipped += 1;
                continue;
            }
            if adj.len() < verts.len() {
                adj.resize_with(verts.len(), Vec::new);
            }
            let edge_idx = edges.len();
            edges.push(ChainEdge { orig_idx, u, v });
            if let Some(list) = adj.get_mut(u) {
                list.push(edge_idx);
            }
            if let Some(list) = adj.get_mut(v) {
                list.push(edge_idx);
            }
        }

        if edges.len() < 2 {
            continue;
        }

        let mut used = vec![false; edges.len()];

        // Pass 1: open chains starting and ending at vertices with degree != 2.
        for start_v in 0..adj.len() {
            let deg = adj.get(start_v).map_or(0, Vec::len);
            if deg == 0 || deg == 2 {
                continue;
            }
            for pos in 0..deg {
                let Some(&first_e) = adj.get(start_v).and_then(|l| l.get(pos)) else { continue };
                if used.get(first_e).copied().unwrap_or(true) {
                    continue;
                }
                let (Some(first_edge), Some(&start_pt)) = (edges.get(first_e), verts.get(start_v)) else { continue };
                if let Some(flag) = used.get_mut(first_e) {
                    *flag = true;
                }
                let mut curr_v = first_edge.other(start_v);
                let Some(&second_pt) = verts.get(curr_v) else { continue };
                let mut chain_verts = vec![start_pt, second_pt];
                let mut chain_orig = vec![first_edge.orig_idx];

                while adj.get(curr_v).is_some_and(|l| l.len() == 2) {
                    let next_e = adj.get(curr_v).and_then(|l| l.iter().copied().find(|&e| !used.get(e).copied().unwrap_or(true)));
                    let Some(next_e) = next_e else { break };
                    let Some(edge) = edges.get(next_e) else { break };
                    if let Some(flag) = used.get_mut(next_e) {
                        *flag = true;
                    }
                    curr_v = edge.other(curr_v);
                    let Some(&next_pt) = verts.get(curr_v) else { break };
                    chain_orig.push(edge.orig_idx);
                    chain_verts.push(next_pt);
                }

                if chain_orig.len() >= 2 {
                    commit_chained_polyline(chain_verts, &chain_orig, false, &items, &mut consumed, &mut replacements);
                }
            }
        }

        // Pass 2: remaining unused edges belong to closed degree-2 loops.
        for first_e in 0..edges.len() {
            if used.get(first_e).copied().unwrap_or(true) {
                continue;
            }
            let Some(first_edge) = edges.get(first_e) else { continue };
            let start_v = first_edge.u;
            let Some(&start_pt) = verts.get(start_v) else { continue };
            if let Some(flag) = used.get_mut(first_e) {
                *flag = true;
            }
            let mut curr_v = first_edge.v;
            let mut chain_verts = vec![start_pt];
            let mut chain_orig = vec![first_edge.orig_idx];
            let mut closed = false;

            loop {
                if curr_v == start_v {
                    closed = true;
                    break;
                }
                let Some(&curr_pt) = verts.get(curr_v) else { break };
                chain_verts.push(curr_pt);
                let next_e = adj.get(curr_v).and_then(|l| l.iter().copied().find(|&e| !used.get(e).copied().unwrap_or(true)));
                let Some(next_e) = next_e else { break };
                let Some(edge) = edges.get(next_e) else { break };
                if let Some(flag) = used.get_mut(next_e) {
                    *flag = true;
                }
                chain_orig.push(edge.orig_idx);
                curr_v = edge.other(curr_v);
            }

            if (closed && chain_orig.len() >= 3) || (!closed && chain_orig.len() >= 2) {
                commit_chained_polyline(chain_verts, &chain_orig, closed, &items, &mut consumed, &mut replacements);
            }
        }
    }

    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.into_iter().enumerate() {
        if let Some(emitted) = replacements.remove(&idx) {
            out.extend(emitted);
        } else if !consumed.get(idx).copied().unwrap_or(false) {
            out.push(item);
        }
    }
    (out, skipped)
}

fn normalize_angle_2pi(a: f64) -> f64 {
    let two_pi = 2.0 * PI;
    let mut r = libm::fmod(a, two_pi);
    if r < 0.0 {
        r += two_pi;
    }
    r
}

struct ArcEntry {
    orig_idx: usize,
    center: Vec2,
    radius: f64,
    from: Vec2,
    to: Vec2,
}

/// Post-pass that merges concentric adjacent/overlapping CCW `PdfCurve::Arc` items of the same
/// style (promoting full coverage to `PdfCurve::Circle`) and deduplicates identical `Circle` items.
fn merge_concentric_arcs_and_dedup_circles(items: Vec<PdfVectorItem>) -> (Vec<PdfVectorItem>, usize) {
    let mut arc_groups: BTreeMap<StyleKey, Vec<ArcEntry>> = BTreeMap::new();
    for (idx, item) in items.iter().enumerate() {
        if let PdfCurve::Arc { center, from, to } = item.curve {
            let r_from = dist(from, center);
            let r_to = dist(to, center);
            let radius = 0.5 * (r_from + r_to);
            if center.x.is_finite() && center.y.is_finite() && radius.is_finite() && radius > DEGENERATE_TOL_MM {
                arc_groups.entry(line_style_key(item)).or_default().push(ArcEntry { orig_idx: idx, center, radius, from, to });
            }
        }
    }

    let mut consumed = vec![false; items.len()];
    let mut replacements: BTreeMap<usize, Vec<PdfVectorItem>> = BTreeMap::new();
    let mut skipped = 0usize;

    for entries in arc_groups.values() {
        if entries.len() < 2 {
            continue;
        }
        let mut clusters: Vec<Vec<&ArcEntry>> = Vec::new();
        for entry in entries {
            let target = clusters.iter().position(|cluster| {
                cluster.first().is_some_and(|rep| {
                    let tol = (rep.radius * ARC_CLUSTER_REL_TOL).max(ARC_CLUSTER_ABS_TOL_MM);
                    dist(rep.center, entry.center) <= tol && libm::fabs(rep.radius - entry.radius) <= tol
                })
            });
            if let Some(ci) = target {
                if let Some(cluster) = clusters.get_mut(ci) {
                    cluster.push(entry);
                }
            } else {
                clusters.push(vec![entry]);
            }
        }

        for cluster in clusters {
            if cluster.len() < 2 {
                continue;
            }
            let Some(first) = cluster.first() else { continue };
            let anchor = first.orig_idx;
            let Some(style_item) = items.get(anchor) else { continue };

            let inv_n = 1.0 / (cluster.len() as f64);
            let mut cx = 0.0;
            let mut cy = 0.0;
            let mut r_sum = 0.0;
            for entry in &cluster {
                cx += entry.center.x;
                cy += entry.center.y;
                r_sum += entry.radius;
                if let Some(flag) = consumed.get_mut(entry.orig_idx) {
                    *flag = true;
                }
            }
            let center = Vec2::new(cx * inv_n, cy * inv_n);
            let radius = r_sum * inv_n;

            let two_pi = 2.0 * PI;
            let intervals: Vec<AngleInterval> = cluster.iter().map(|entry| ccw_interval(center, entry.from, entry.to)).collect();
            let merged = merge_ccw_intervals(intervals, ARC_MERGE_ANGLE_TOL_RAD);

            let emitted: Vec<PdfVectorItem> = if merged.iter().any(|iv| iv.1 - iv.0 >= two_pi - FULL_CIRCLE_GAP_TOL_RAD) {
                vec![PdfVectorItem {
                    curve: PdfCurve::Circle { center, radius },
                    stroke_width_mm: style_item.stroke_width_mm,
                    stroke_rgb: style_item.stroke_rgb,
                }]
            } else {
                merged
                    .into_iter()
                    .map(|(_, _, from, to)| PdfVectorItem {
                        curve: PdfCurve::Arc { center, from, to },
                        stroke_width_mm: style_item.stroke_width_mm,
                        stroke_rgb: style_item.stroke_rgb,
                    })
                    .collect()
            };
            skipped += cluster.len().saturating_sub(emitted.len());
            replacements.entry(anchor).or_default().extend(emitted);
        }
    }

    let mut stage1 = Vec::with_capacity(items.len());
    for (idx, item) in items.into_iter().enumerate() {
        if let Some(emitted) = replacements.remove(&idx) {
            stage1.extend(emitted);
        } else if !consumed.get(idx).copied().unwrap_or(false) {
            stage1.push(item);
        }
    }

    let mut seen_circles: BTreeMap<StyleKey, Vec<(Vec2, f64)>> = BTreeMap::new();
    let mut out = Vec::with_capacity(stage1.len());
    for item in stage1 {
        if let PdfCurve::Circle { center, radius } = item.curve {
            let list = seen_circles.entry(line_style_key(&item)).or_default();
            let dup = list.iter().any(|&(c, r)| dist(c, center) <= CIRCLE_DEDUP_TOL_MM && libm::fabs(r - radius) <= CIRCLE_DEDUP_TOL_MM);
            if dup {
                skipped += 1;
                continue;
            }
            list.push((center, radius));
        }
        out.push(item);
    }

    (out, skipped)
}

type AngleInterval = (f64, f64, Vec2, Vec2);

fn ccw_interval(center: Vec2, from: Vec2, to: Vec2) -> AngleInterval {
    let two_pi = 2.0 * PI;
    let a0 = normalize_angle_2pi(angle_from(center, from));
    let a1 = normalize_angle_2pi(angle_from(center, to));
    let mut sweep = a1 - a0;
    if sweep <= 0.0 {
        sweep += two_pi;
    }
    (a0, a0 + sweep, from, to)
}

fn merge_ccw_intervals(mut intervals: Vec<AngleInterval>, angle_tol: f64) -> Vec<AngleInterval> {
    let two_pi = 2.0 * PI;
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));

    let mut merged: Vec<AngleInterval> = Vec::with_capacity(intervals.len());
    for iv in intervals {
        if let Some(last) = merged.last_mut()
            && iv.0 <= last.1 + angle_tol
        {
            if iv.1 > last.1 {
                last.1 = iv.1;
                last.3 = iv.3;
            }
        } else {
            merged.push(iv);
        }
    }

    while merged.len() >= 2 {
        let Some(first_iv) = merged.first().copied() else { break };
        let Some(last_iv) = merged.last().copied() else { break };
        if last_iv.1 >= first_iv.0 + two_pi - angle_tol {
            merged.remove(0);
            if let Some(last_mut) = merged.last_mut()
                && first_iv.1 + two_pi > last_mut.1
            {
                last_mut.1 = first_iv.1 + two_pi;
                last_mut.3 = first_iv.3;
            }
        } else {
            break;
        }
    }

    merged
}

fn chord_lies_on_circle(from: Vec2, to: Vec2, center: Vec2, radius: f64) -> bool {
    let chord_len = dist(from, to);
    if chord_len <= 0.0 || chord_len > radius * CHORD_ABSORB_MAX_RADIUS_RATIO {
        return false;
    }
    let tol = (radius * CHORD_ABSORB_REL_TOL).max(CHORD_ABSORB_ABS_TOL_MM);
    let mid = Vec2::new(0.5 * (from.x + to.x), 0.5 * (from.y + to.y));
    libm::fabs(dist(from, center) - radius) <= tol && libm::fabs(dist(to, center) - radius) <= tol && libm::fabs(dist(mid, center) - radius) <= tol
}

/// Absorbs short residual `PdfCurve::Line` chords that lie on an existing same-style `Circle` or
/// extend/close an adjacent `Arc`, promoting arcs with `>= 2π - 0.05` rad coverage to `Circle`.
fn absorb_chords_into_arcs_and_circles(mut items: Vec<PdfVectorItem>) -> (Vec<PdfVectorItem>, usize) {
    let mut consumed = vec![false; items.len()];
    let mut skipped = 0usize;
    let mut any_arc_changed = false;
    let two_pi = 2.0 * PI;

    loop {
        let mut changed = false;

        for line_idx in 0..items.len() {
            if consumed.get(line_idx).copied().unwrap_or(true) {
                continue;
            }
            let (line_style, lf, lt) = match items.get(line_idx) {
                Some(it) => match it.curve {
                    PdfCurve::Line { from, to } => (line_style_key(it), from, to),
                    _ => continue,
                },
                None => continue,
            };

            let mut absorbed = false;
            for target_idx in 0..items.len() {
                if target_idx == line_idx || consumed.get(target_idx).copied().unwrap_or(true) {
                    continue;
                }
                let Some(target) = items.get(target_idx) else { continue };
                if line_style_key(target) != line_style {
                    continue;
                }
                match target.curve {
                    PdfCurve::Circle { center, radius } => {
                        if chord_lies_on_circle(lf, lt, center, radius) {
                            absorbed = true;
                            break;
                        }
                    }
                    PdfCurve::Arc { center, from, to } => {
                        let radius = 0.5 * (dist(from, center) + dist(to, center));
                        if radius <= DEGENERATE_TOL_MM || !chord_lies_on_circle(lf, lt, center, radius) {
                            continue;
                        }
                        let arc_iv = ccw_interval(center, from, to);
                        let la = normalize_angle_2pi(angle_from(center, lf));
                        let lb = normalize_angle_2pi(angle_from(center, lt));
                        let d_ab = normalize_angle_2pi(lb - la);
                        let chord_iv = if d_ab <= PI { (la, la + d_ab, lf, lt) } else { (lb, lb + (two_pi - d_ab), lt, lf) };
                        if chord_iv.1 - chord_iv.0 <= 1e-6 {
                            continue;
                        }
                        let merged = merge_ccw_intervals(vec![arc_iv, chord_iv], CHORD_ABSORB_ANGLE_TOL_RAD);
                        if merged.len() == 1
                            && let Some(&(ms, me, mfp, mtp)) = merged.first()
                        {
                            if let Some(slot) = items.get_mut(target_idx) {
                                slot.curve = if me - ms >= two_pi - FULL_CIRCLE_GAP_TOL_RAD {
                                    PdfCurve::Circle { center, radius }
                                } else {
                                    PdfCurve::Arc { center, from: mfp, to: mtp }
                                };
                            }
                            any_arc_changed = true;
                            absorbed = true;
                            break;
                        }
                    }
                    _ => {}
                }
            }

            if absorbed {
                if let Some(flag) = consumed.get_mut(line_idx) {
                    *flag = true;
                }
                skipped += 1;
                changed = true;
            }
        }

        if !changed {
            break;
        }
    }

    let out: Vec<PdfVectorItem> =
        items.into_iter().enumerate().filter_map(|(idx, item)| if consumed.get(idx).copied().unwrap_or(false) { None } else { Some(item) }).collect();

    if any_arc_changed {
        let (remerged, extra_skip) = merge_concentric_arcs_and_dedup_circles(out);
        (remerged, skipped + extra_skip)
    } else {
        (out, skipped)
    }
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

struct PolyChain {
    verts: Vec<Vec2>,
    in_crop: Vec<bool>,
    raw_counts: Vec<usize>,
    closed: bool,
}

#[derive(Clone, Copy)]
struct FittedPolyArc {
    center: Vec2,
    radius: f64,
    signed_sweep: f64,
    max_chord: f64,
    sum_chord: f64,
}

fn turning_angle(a: Vec2, b: Vec2, c: Vec2) -> f64 {
    let dx1 = b.x - a.x;
    let dy1 = b.y - a.y;
    let dx2 = c.x - b.x;
    let dy2 = c.y - b.y;
    let cross = dx1 * dy2 - dy1 * dx2;
    let dot = dx1 * dx2 + dy1 * dy2;
    libm::atan2(cross, dot)
}

/// Centroid-shifted Kasa algebraic circle fit. Returns `(center, radius, max_radial_err)`.
fn kasa_circle_fit(pts: &[Vec2]) -> Option<(Vec2, f64, f64)> {
    let n = pts.len();
    if n < 3 {
        return None;
    }
    let inv_n = 1.0 / (n as f64);
    let mut mx = 0.0;
    let mut my = 0.0;
    for p in pts {
        mx += p.x;
        my += p.y;
    }
    mx *= inv_n;
    my *= inv_n;

    let mut suu = 0.0;
    let mut suv = 0.0;
    let mut svv = 0.0;
    let mut suuu = 0.0;
    let mut svvv = 0.0;
    let mut suvv = 0.0;
    let mut svuu = 0.0;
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
    let trace = suu + svv;
    let scale = trace * trace;
    if !det.is_finite() || !scale.is_finite() || scale <= 0.0 || libm::fabs(det) <= 1e-12 * scale {
        return None;
    }

    let rhs_u = 0.5 * (suuu + suvv);
    let rhs_v = 0.5 * (svvv + svuu);
    let a = (rhs_u * svv - rhs_v * suv) / det;
    let b = (suu * rhs_v - suv * rhs_u) / det;
    let cx = mx + a;
    let cy = my + b;
    if !cx.is_finite() || !cy.is_finite() {
        return None;
    }
    let center = Vec2::new(cx, cy);

    let mut r_sum = 0.0;
    for p in pts {
        r_sum += dist(*p, center);
    }
    let radius = r_sum * inv_n;
    if !radius.is_finite() || radius <= 0.0 {
        return None;
    }

    let mut max_err = 0.0f64;
    for p in pts {
        let err = libm::fabs(dist(*p, center) - radius);
        if err > max_err {
            max_err = err;
        }
    }
    if !max_err.is_finite() {
        return None;
    }

    Some((center, radius, max_err))
}

/// Recognizes a closed polyline with `>= 8` segments approximating a full circle.
fn try_fit_polyline_circle(verts: &[Vec2]) -> Option<PdfCurve> {
    let n = verts.len();
    if n < POLY_CIRCLE_MIN_SEGS {
        return None;
    }
    let (center, radius, max_err) = kasa_circle_fit(verts)?;
    if radius < POLY_CIRCLE_MIN_RADIUS_MM || radius >= MAX_ARC_RADIUS_MM {
        return None;
    }
    let tol = (radius * POLY_CIRCLE_REL_TOL).max(POLY_CIRCLE_ABS_TOL_MM);
    if max_err > tol {
        return None;
    }

    let mut quad_mask: u8 = 0;
    let mut chord_sum = 0.0;
    let mut max_chord = 0.0f64;
    let mut signed_sum = 0.0;
    let mut expected_sign = 0.0f64;

    for i in 0..n {
        let a = *verts.get(i)?;
        let b = *verts.get((i + 1) % n)?;
        let dx = a.x - center.x;
        let dy = a.y - center.y;
        let quad = match (dx >= 0.0, dy >= 0.0) {
            (true, true) => 0b0001,
            (false, true) => 0b0010,
            (false, false) => 0b0100,
            (true, false) => 0b1000,
        };
        quad_mask |= quad;

        let chord = dist(a, b);
        if chord <= DEGENERATE_TOL_MM {
            return None;
        }
        chord_sum += chord;
        if chord > max_chord {
            max_chord = chord;
        }

        let d_ang = wrap_signed_angle(angle_from(center, b) - angle_from(center, a));
        if d_ang == 0.0 || libm::fabs(d_ang) >= PI {
            return None;
        }
        if expected_sign == 0.0 {
            expected_sign = if d_ang > 0.0 { 1.0 } else { -1.0 };
        } else if d_ang * expected_sign <= 0.0 {
            return None;
        }
        signed_sum += d_ang;
    }

    if quad_mask != 0b1111 {
        return None;
    }
    let avg_chord = chord_sum / (n as f64);
    if max_chord > avg_chord * POLY_CIRCLE_MAX_CHORD_RATIO || max_chord > radius * POLY_CIRCLE_MAX_CHORD_RADIUS_RATIO {
        return None;
    }
    if libm::fabs(libm::fabs(signed_sum) - 2.0 * PI) > 0.1 {
        return None;
    }

    Some(PdfCurve::Circle { center, radius })
}

/// Validates and fits a circular arc to an open vertex run `verts`.
fn try_fit_polyline_arc(verts: &[Vec2]) -> Option<FittedPolyArc> {
    let seg_count = verts.len().checked_sub(1)?;
    if seg_count < POLY_ARC_MIN_SEGS {
        return None;
    }

    let mut turn_sign = 0.0f64;
    for k in 1..seg_count {
        let a = *verts.get(k - 1)?;
        let b = *verts.get(k)?;
        let c = *verts.get(k + 1)?;
        let t = turning_angle(a, b, c);
        if !t.is_finite() || libm::fabs(t) <= COLLINEAR_TOL_RAD || libm::fabs(t) >= POLY_ARC_MAX_TURN_RAD {
            return None;
        }
        if turn_sign == 0.0 {
            turn_sign = if t > 0.0 { 1.0 } else { -1.0 };
        } else if t * turn_sign <= 0.0 {
            return None;
        }
    }

    let (center, radius, max_err) = kasa_circle_fit(verts)?;
    if radius < POLY_CIRCLE_MIN_RADIUS_MM || radius >= MAX_ARC_RADIUS_MM {
        return None;
    }
    let tol = (radius * POLY_ARC_REL_TOL).max(POLY_ARC_ABS_TOL_MM);
    if max_err > tol {
        return None;
    }

    let mut signed_sweep = 0.0;
    let mut sum_chord = 0.0;
    let mut max_chord = 0.0f64;
    for k in 0..seg_count {
        let a = *verts.get(k)?;
        let b = *verts.get(k + 1)?;
        let seg_len = dist(a, b);
        if seg_len <= DEGENERATE_TOL_MM {
            return None;
        }
        sum_chord += seg_len;
        if seg_len > max_chord {
            max_chord = seg_len;
        }
        let d_ang = wrap_signed_angle(angle_from(center, b) - angle_from(center, a));
        if d_ang * turn_sign <= 0.0 || libm::fabs(d_ang) >= PI {
            return None;
        }
        signed_sweep += d_ang;
    }

    let abs_sweep = libm::fabs(signed_sweep);
    if !(POLY_ARC_MIN_SWEEP_RAD..POLY_ARC_MAX_SWEEP_RAD).contains(&abs_sweep) {
        return None;
    }
    let sagitta = radius * (1.0 - libm::cos(0.5 * abs_sweep));
    if sagitta <= POLY_ARC_MIN_SAGITTA_MM {
        return None;
    }
    let p_start = *verts.first()?;
    let p_end = *verts.get(seg_count)?;
    let chord = dist(p_start, p_end);
    if chord <= DEGENERATE_TOL_MM || radius > chord * POLY_ARC_MAX_RADIUS_CHORD_RATIO {
        return None;
    }
    let avg_chord = sum_chord / (seg_count as f64);
    if max_chord > avg_chord * POLY_ARC_MAX_CHORD_RATIO {
        return None;
    }

    Some(FittedPolyArc { center, radius, signed_sweep, max_chord, sum_chord })
}

/// Opens a closed chain at its sharpest corner so arcs and collinear sides are not split across the seam.
fn rotate_closed_chain(chain: &mut PolyChain) {
    let n = chain.verts.len();
    if n < 3 {
        if let Some(&first) = chain.verts.first() {
            chain.verts.push(first);
        }
        chain.closed = false;
        return;
    }
    let mut best_idx = 0usize;
    let mut best_turn = -1.0f64;
    for i in 0..n {
        let prev = (i + n - 1) % n;
        let next = (i + 1) % n;
        if let (Some(&a), Some(&b), Some(&c)) = (chain.verts.get(prev), chain.verts.get(i), chain.verts.get(next)) {
            let abs_t = libm::fabs(turning_angle(a, b, c));
            if abs_t > best_turn {
                best_turn = abs_t;
                best_idx = i;
            }
        }
    }
    if best_idx > 0 {
        chain.verts.rotate_left(best_idx);
        chain.in_crop.rotate_left(best_idx);
        chain.raw_counts.rotate_left(best_idx);
    }
    if let Some(&first) = chain.verts.first() {
        chain.verts.push(first);
    }
    chain.closed = false;
}

/// Merges consecutive collinear segments (same direction within `COLLINEAR_TOL_RAD`) of an open chain.
fn merge_collinear_chain(chain: PolyChain) -> PolyChain {
    let seg_count = chain.in_crop.len();
    if seg_count < 2 || chain.verts.len() != seg_count + 1 {
        return chain;
    }
    let Some(&first) = chain.verts.first() else { return chain };
    let mut verts = Vec::with_capacity(chain.verts.len());
    let mut in_crop = Vec::with_capacity(seg_count);
    let mut raw_counts = Vec::with_capacity(seg_count);
    verts.push(first);

    for i in 0..seg_count {
        let (Some(&to), Some(&seg_crop), Some(&raw_cnt)) = (chain.verts.get(i + 1), chain.in_crop.get(i), chain.raw_counts.get(i)) else {
            break;
        };
        let should_merge = if verts.len() >= 2 {
            match (verts.get(verts.len() - 2), verts.last()) {
                (Some(&prev_a), Some(&prev_b)) => libm::fabs(turning_angle(prev_a, prev_b, to)) <= COLLINEAR_TOL_RAD,
                _ => false,
            }
        } else {
            false
        };
        if should_merge {
            if let Some(last) = verts.last_mut() {
                *last = to;
            }
            if let Some(last_crop) = in_crop.last_mut() {
                *last_crop |= seg_crop;
            }
            if let Some(last_cnt) = raw_counts.last_mut() {
                *last_cnt += raw_cnt;
            }
        } else {
            verts.push(to);
            in_crop.push(seg_crop);
            raw_counts.push(raw_cnt);
        }
    }

    PolyChain { verts, in_crop, raw_counts, closed: false }
}

/// Finds the longest valid circular arc run starting at vertex index `start`.
fn find_best_polyline_arc(verts: &[Vec2], turns: &[f64], start: usize) -> Option<(usize, PdfCurve)> {
    let seg_count = verts.len().checked_sub(1)?;
    if start + POLY_ARC_MIN_SEGS > seg_count {
        return None;
    }
    let t0 = *turns.get(start + 1)?;
    if !t0.is_finite() || libm::fabs(t0) <= COLLINEAR_TOL_RAD || libm::fabs(t0) >= POLY_ARC_MAX_TURN_RAD {
        return None;
    }
    let sign = if t0 > 0.0 { 1.0 } else { -1.0 };

    let mut last_interior = start;
    let mut cum_turn = 0.0;
    let mut min_end: Option<usize> = None;
    for k in (start + 1)..seg_count {
        let t = *turns.get(k)?;
        if !t.is_finite() || t * sign <= 0.0 || libm::fabs(t) <= COLLINEAR_TOL_RAD || libm::fabs(t) >= POLY_ARC_MAX_TURN_RAD {
            break;
        }
        last_interior = k;
        cum_turn += libm::fabs(t);
        if min_end.is_none() && k + 1 >= start + POLY_ARC_MIN_SEGS && cum_turn >= POLY_ARC_MIN_CUM_TURN_RAD {
            min_end = Some(k + 1);
        }
    }
    let max_end = last_interior + 1;
    let min_end = min_end?;

    let (mut best_end, mut best_fit) = match verts.get(start..=min_end).and_then(try_fit_polyline_arc) {
        Some(fit) => (min_end, fit),
        None => {
            let fit = verts.get(start..=max_end).and_then(try_fit_polyline_arc)?;
            let p_start = *verts.get(start)?;
            let p_end = *verts.get(max_end)?;
            let (from, to) = if fit.signed_sweep > 0.0 { (p_start, p_end) } else { (p_end, p_start) };
            return Some((max_end, PdfCurve::Arc { center: fit.center, from, to }));
        }
    };
    let mut last_refit_end = best_end;
    let mut running_sweep = best_fit.signed_sweep;
    let mut running_max_chord = best_fit.max_chord;
    let mut running_sum_chord = best_fit.sum_chord;
    let p_start = *verts.get(start)?;

    for cand_end in (min_end + 1)..=max_end {
        let prev = *verts.get(cand_end - 1)?;
        let curr = *verts.get(cand_end)?;
        let seg_len = dist(prev, curr);
        let next_max_chord = running_max_chord.max(seg_len);
        let next_sum_chord = running_sum_chord + seg_len;
        let segs = (cand_end - start) as f64;
        if next_max_chord > (next_sum_chord / segs) * POLY_ARC_MAX_CHORD_RATIO {
            break;
        }

        let tol = (best_fit.radius * POLY_ARC_REL_TOL).max(POLY_ARC_ABS_TOL_MM);
        let d_ang = wrap_signed_angle(angle_from(best_fit.center, curr) - angle_from(best_fit.center, prev));
        let next_sweep = running_sweep + d_ang;
        let next_abs_sweep = libm::fabs(next_sweep);
        let chord = dist(p_start, curr);
        let sagitta = best_fit.radius * (1.0 - libm::cos(0.5 * next_abs_sweep));

        let fast_ok = libm::fabs(dist(curr, best_fit.center) - best_fit.radius) <= tol
            && d_ang * sign > 0.0
            && libm::fabs(d_ang) < PI
            && next_abs_sweep < POLY_ARC_MAX_SWEEP_RAD
            && sagitta > POLY_ARC_MIN_SAGITTA_MM
            && chord > DEGENERATE_TOL_MM
            && best_fit.radius <= chord * POLY_ARC_MAX_RADIUS_CHORD_RATIO;

        if fast_ok {
            best_end = cand_end;
            running_sweep = next_sweep;
            running_max_chord = next_max_chord;
            running_sum_chord = next_sum_chord;
        } else if let Some(refit) = verts.get(start..=cand_end).and_then(try_fit_polyline_arc) {
            best_fit = refit;
            best_end = cand_end;
            last_refit_end = cand_end;
            running_sweep = refit.signed_sweep;
            running_max_chord = refit.max_chord;
            running_sum_chord = refit.sum_chord;
        } else {
            break;
        }
    }

    let (final_end, final_fit) = if best_end == last_refit_end {
        (best_end, best_fit)
    } else if let Some(verified) = verts.get(start..=best_end).and_then(try_fit_polyline_arc) {
        (best_end, verified)
    } else {
        (last_refit_end, best_fit)
    };

    let p_end = *verts.get(final_end)?;
    let (from, to) = if final_fit.signed_sweep > 0.0 { (p_start, p_end) } else { (p_end, p_start) };
    Some((final_end, PdfCurve::Arc { center: final_fit.center, from, to }))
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

    fn polyline_pdf_cmd(pts_mm: &[(f64, f64)], close: bool) -> String {
        let mut s = String::new();
        for (i, &(x, y)) in pts_mm.iter().enumerate() {
            let op = if i == 0 { 'm' } else { 'l' };
            s.push_str(&format!("{:.4} {:.4} {op}\n", x / PT_TO_MM, y / PT_TO_MM));
        }
        if close {
            s.push_str("h\n");
        }
        s.push('S');
        s
    }

    #[test]
    fn recognizes_closed_polyline_circle_32gon() {
        let (cx, cy, r) = (40.0, 50.0, 12.0);
        let n = 32usize;
        let pts: Vec<(f64, f64)> = (0..n)
            .map(|i| {
                let ang = 2.0 * PI * (i as f64) / (n as f64);
                (cx + r * libm::cos(ang), cy + r * libm::sin(ang))
            })
            .collect();
        let content = format!("0.5 w\n{}", polyline_pdf_cmd(&pts, true));
        let pdf = build_pdf(283.4646, 283.4646, &content, None);
        let v = extract_pdf_vectors(&pdf, &PdfImportOptions::default()).unwrap();
        assert_eq!(v.items.len(), 1, "{:?}", v.items);
        let PdfCurve::Circle { center, radius } = v.items[0].curve else { panic!("expected circle: {:?}", v.items[0].curve) };
        assert!((center.x - cx).abs() < 0.02 && (center.y - cy).abs() < 0.02, "{center:?}");
        assert!((radius - r).abs() < 0.02, "{radius}");
    }

    #[test]
    fn recognizes_rounded_corner_rectangle_with_fillet_arc() {
        // Rectangle [10, 10]..[50, 30] with R=5 fillet at top-right corner (center (45, 25)), 12 segments.
        let (fcx, fcy, fr) = (45.0, 25.0, 5.0);
        let n_arc = 12usize;
        let mut pts = vec![(10.0, 10.0), (50.0, 10.0)];
        for i in 0..=n_arc {
            let ang = (PI * 0.5) * (i as f64) / (n_arc as f64);
            pts.push((fcx + fr * libm::cos(ang), fcy + fr * libm::sin(ang)));
        }
        pts.push((10.0, 30.0));

        let content = format!("0.5 w\n{}", polyline_pdf_cmd(&pts, true));
        let pdf = build_pdf(283.4646, 283.4646, &content, None);
        let v = extract_pdf_vectors(&pdf, &PdfImportOptions::default()).unwrap();

        let lines = v.items.iter().filter(|it| matches!(it.curve, PdfCurve::Line { .. })).count();
        let arcs: Vec<_> = v
            .items
            .iter()
            .filter_map(|it| match it.curve {
                PdfCurve::Arc { center, from, to } => Some((center, from, to)),
                _ => None,
            })
            .collect();
        assert_eq!(lines, 4, "expected 4 lines: {:?}", v.items);
        assert_eq!(arcs.len(), 1, "expected 1 arc: {:?}", v.items);
        assert_eq!(v.items.len(), 5, "{:?}", v.items);

        let (center, from, to) = arcs[0];
        assert!((center.x - fcx).abs() < 0.02 && (center.y - fcy).abs() < 0.02, "{center:?}");
        assert!((dist(from, center) - fr).abs() < 0.02 && (dist(to, center) - fr).abs() < 0.02);
        let cross = (from.x - center.x) * (to.y - center.y) - (from.y - center.y) * (to.x - center.x);
        assert!(cross > 0.0, "arc must be CCW, cross={cross}");

        // Same contour reversed (CW) and rotated to start in the middle of the fillet arc.
        let mut cw_pts = pts;
        cw_pts.reverse();
        cw_pts.rotate_left(8);
        let content_cw = format!("0.5 w\n{}", polyline_pdf_cmd(&cw_pts, true));
        let pdf_cw = build_pdf(283.4646, 283.4646, &content_cw, None);
        let v_cw = extract_pdf_vectors(&pdf_cw, &PdfImportOptions::default()).unwrap();
        let lines_cw = v_cw.items.iter().filter(|it| matches!(it.curve, PdfCurve::Line { .. })).count();
        let arcs_cw: Vec<_> = v_cw
            .items
            .iter()
            .filter_map(|it| match it.curve {
                PdfCurve::Arc { center, from, to } => Some((center, from, to)),
                _ => None,
            })
            .collect();
        assert_eq!(lines_cw, 4, "CW rotated expected 4 lines: {:?}", v_cw.items);
        assert_eq!(arcs_cw.len(), 1, "CW rotated expected 1 arc: {:?}", v_cw.items);
        let (c_cw, f_cw, t_cw) = arcs_cw[0];
        let cross_cw = (f_cw.x - c_cw.x) * (t_cw.y - c_cw.y) - (f_cw.y - c_cw.y) * (t_cw.x - c_cw.x);
        assert!(cross_cw > 0.0, "CW fillet arc must be emitted CCW, cross={cross_cw}");
    }

    #[test]
    fn keeps_rectangle_and_sharp_polygons_as_lines() {
        // Rectangle (4 sides, 90 deg corners)
        let rect = vec![(10.0, 10.0), (60.0, 10.0), (60.0, 40.0), (10.0, 40.0)];
        let content = format!("0.5 w\n{}", polyline_pdf_cmd(&rect, true));
        let pdf = build_pdf(283.4646, 283.4646, &content, None);
        let v = extract_pdf_vectors(&pdf, &PdfImportOptions::default()).unwrap();
        assert_eq!(v.items.len(), 4, "{:?}", v.items);
        assert!(v.items.iter().all(|it| matches!(it.curve, PdfCurve::Line { .. })));

        // Open regular hexagon (5 segments, 60 deg turn) and open octagon (7 segments, 45 deg turn)
        for sides in [6usize, 8usize] {
            let pts: Vec<(f64, f64)> = (0..sides)
                .map(|i| {
                    let ang = 2.0 * PI * (i as f64) / (sides as f64);
                    (50.0 + 10.0 * libm::cos(ang), 50.0 + 10.0 * libm::sin(ang))
                })
                .collect();
            let c = format!("0.5 w\n{}", polyline_pdf_cmd(&pts, false));
            let p = build_pdf(283.4646, 283.4646, &c, None);
            let res = extract_pdf_vectors(&p, &PdfImportOptions::default()).unwrap();
            assert_eq!(res.items.len(), sides - 1, "sides={sides}: {:?}", res.items);
            assert!(res.items.iter().all(|it| matches!(it.curve, PdfCurve::Line { .. })));
        }
    }

    #[test]
    fn recognizes_finely_tessellated_open_arc_and_merges_collinear_lines() {
        // 64-segment 90 deg arc (4 segments = 5.625 deg < 10 deg)
        let (cx, cy, r) = (20.0, 20.0, 15.0);
        let n = 64usize;
        let arc_pts: Vec<(f64, f64)> = (0..=n)
            .map(|i| {
                let ang = (PI * 0.5) * (i as f64) / (n as f64);
                (cx + r * libm::cos(ang), cy + r * libm::sin(ang))
            })
            .collect();
        let content_arc = format!("0.5 w\n{}", polyline_pdf_cmd(&arc_pts, false));
        let pdf_arc = build_pdf(283.4646, 283.4646, &content_arc, None);
        let v_arc = extract_pdf_vectors(&pdf_arc, &PdfImportOptions::default()).unwrap();
        assert_eq!(v_arc.items.len(), 1, "{:?}", v_arc.items);
        let PdfCurve::Arc { center, from, to } = v_arc.items[0].curve else { panic!("expected arc: {:?}", v_arc.items[0].curve) };
        assert!((center.x - cx).abs() < 0.02 && (center.y - cy).abs() < 0.02, "{center:?}");
        assert!((dist(from, center) - r).abs() < 0.02 && (dist(to, center) - r).abs() < 0.02);

        // Collinear subdivided segment -> merged into 1 line
        let line_pts = vec![(10.0, 10.0), (20.0, 10.0), (35.0, 10.0), (60.0, 10.0)];
        let content_line = format!("0.5 w\n{}", polyline_pdf_cmd(&line_pts, false));
        let pdf_line = build_pdf(283.4646, 283.4646, &content_line, None);
        let v_line = extract_pdf_vectors(&pdf_line, &PdfImportOptions::default()).unwrap();
        assert_eq!(v_line.items.len(), 1, "{:?}", v_line.items);
        let PdfCurve::Line { from, to } = v_line.items[0].curve else { panic!("expected line") };
        assert!((from.x - 10.0).abs() < 0.01 && (to.x - 60.0).abs() < 0.01);
    }

    fn separate_strokes_pdf_cmd(segs_mm: &[(f64, f64, f64, f64)]) -> String {
        let mut s = String::new();
        for &(x0, y0, x1, y1) in segs_mm {
            s.push_str(&format!("{:.4} {:.4} m {:.4} {:.4} l S\n", x0 / PT_TO_MM, y0 / PT_TO_MM, x1 / PT_TO_MM, y1 / PT_TO_MM));
        }
        s
    }

    #[test]
    fn chains_separate_round_cap_strokes_into_circle_and_arc() {
        // 32-segment closed circle emitted as 32 separate `m l S` strokes, shuffled and with alternating direction.
        let (cx, cy, r) = (35.0, 45.0, 10.0);
        let n_circle = 32usize;
        let mut circle_segs: Vec<(f64, f64, f64, f64)> = (0..n_circle)
            .map(|i| {
                let a0 = 2.0 * PI * (i as f64) / (n_circle as f64);
                let a1 = 2.0 * PI * ((i + 1) as f64) / (n_circle as f64);
                let (x0, y0) = (cx + r * libm::cos(a0), cy + r * libm::sin(a0));
                let (x1, y1) = (cx + r * libm::cos(a1), cy + r * libm::sin(a1));
                if i % 2 == 0 { (x0, y0, x1, y1) } else { (x1, y1, x0, y0) }
            })
            .collect();
        circle_segs.rotate_left(7);

        // 12-segment open 90-degree fillet arc emitted as 12 separate `m l S` strokes (reversed order).
        let (acx, acy, ar) = (70.0, 30.0, 6.0);
        let n_arc = 12usize;
        let mut arc_segs: Vec<(f64, f64, f64, f64)> = (0..n_arc)
            .map(|i| {
                let a0 = (PI * 0.5) * (i as f64) / (n_arc as f64);
                let a1 = (PI * 0.5) * ((i + 1) as f64) / (n_arc as f64);
                let (x0, y0) = (acx + ar * libm::cos(a0), acy + ar * libm::sin(a0));
                let (x1, y1) = (acx + ar * libm::cos(a1), acy + ar * libm::sin(a1));
                if i % 3 == 0 { (x1, y1, x0, y0) } else { (x0, y0, x1, y1) }
            })
            .collect();
        arc_segs.reverse();

        // Separate style: non-circular Bezier must remain intact.
        let content = format!(
            "0.5 w 0 0 0 RG\n{}\
             0.5 w 0 0 0 RG\n{}\
             0.25 w 1 0 0 RG\n10 10 m 20 80 80 -30 120 20 c S\n",
            separate_strokes_pdf_cmd(&circle_segs),
            separate_strokes_pdf_cmd(&arc_segs),
        );
        let pdf = build_pdf(283.4646, 283.4646, &content, None);
        let v = extract_pdf_vectors(&pdf, &PdfImportOptions::default()).unwrap();

        assert_eq!(v.items.len(), 3, "{:?}", v.items);

        let PdfCurve::Circle { center, radius } = v.items[0].curve else { panic!("expected circle: {:?}", v.items[0].curve) };
        assert!((center.x - cx).abs() < 0.02 && (center.y - cy).abs() < 0.02, "{center:?}");
        assert!((radius - r).abs() < 0.02, "{radius}");

        let PdfCurve::Arc { center, from, to } = v.items[1].curve else { panic!("expected arc: {:?}", v.items[1].curve) };
        assert!((center.x - acx).abs() < 0.02 && (center.y - acy).abs() < 0.02, "{center:?}");
        assert!((dist(from, center) - ar).abs() < 0.02 && (dist(to, center) - ar).abs() < 0.02);
        let cross = (from.x - center.x) * (to.y - center.y) - (from.y - center.y) * (to.x - center.x);
        assert!(cross > 0.0, "arc must be CCW, cross={cross}");

        assert!(matches!(v.items[2].curve, PdfCurve::Bezier { .. }));
        assert_eq!(v.items[2].stroke_rgb, Some([255, 0, 0]));
    }

    #[test]
    fn dedups_overlapping_circle_chords_and_merges_concentric_arcs() {
        // 32-segment circle emitted twice as separate `m l S` strokes (top + bottom projected rims),
        // with the duplicate pass reversed.
        let (cx, cy, r) = (35.0, 45.0, 10.0);
        let n_circle = 32usize;
        let mut rim_segs: Vec<(f64, f64, f64, f64)> = (0..n_circle)
            .map(|i| {
                let a0 = 2.0 * PI * (i as f64) / (n_circle as f64);
                let a1 = 2.0 * PI * ((i + 1) as f64) / (n_circle as f64);
                (cx + r * libm::cos(a0), cy + r * libm::sin(a0), cx + r * libm::cos(a1), cy + r * libm::sin(a1))
            })
            .collect();
        let dup_rim: Vec<(f64, f64, f64, f64)> = rim_segs.iter().map(|&(x0, y0, x1, y1)| (x1, y1, x0, y0)).collect();
        rim_segs.extend(dup_rim);

        let pdf_rims = build_pdf(283.4646, 283.4646, &format!("0.5 w 0 0 0 RG\n{}", separate_strokes_pdf_cmd(&rim_segs)), None);
        let v_rims = extract_pdf_vectors(&pdf_rims, &PdfImportOptions::default()).unwrap();
        assert_eq!(v_rims.items.len(), 1, "{:?}", v_rims.items);
        assert_eq!(v_rims.skipped, n_circle, "expected duplicate chords counted in skipped");
        let PdfCurve::Circle { center, radius } = v_rims.items[0].curve else { panic!("expected circle: {:?}", v_rims.items[0].curve) };
        assert!((center.x - cx).abs() < 0.02 && (center.y - cy).abs() < 0.02, "{center:?}");
        assert!((radius - r).abs() < 0.02, "{radius}");

        // Three adjacent 120-degree CCW arcs centered at (70, 50), R=12 mm -> 1 Circle.
        // Start shifted by 20 deg so one arc wraps across 0/360 deg.
        let (acx, acy, ar) = (70.0, 50.0, 12.0);
        let center = Vec2::new(acx, acy);
        let span = 2.0 * PI / 3.0;
        let three_arcs: Vec<PdfVectorItem> = (0..3)
            .map(|i| {
                let a0 = 20.0 * PI / 180.0 + (i as f64) * span;
                let a1 = a0 + span;
                PdfVectorItem {
                    curve: PdfCurve::Arc {
                        center,
                        from: Vec2::new(acx + ar * libm::cos(a0), acy + ar * libm::sin(a0)),
                        to: Vec2::new(acx + ar * libm::cos(a1), acy + ar * libm::sin(a1)),
                    },
                    stroke_width_mm: 0.5,
                    stroke_rgb: Some([0, 0, 0]),
                }
            })
            .collect();
        let (merged_arcs, arc_skip) = merge_concentric_arcs_and_dedup_circles(three_arcs);
        assert_eq!(merged_arcs.len(), 1, "{merged_arcs:?}");
        assert_eq!(arc_skip, 2);
        let PdfCurve::Circle { center, radius } = merged_arcs[0].curve else { panic!("expected circle: {:?}", merged_arcs[0].curve) };
        assert!((center.x - acx).abs() < 0.02 && (center.y - acy).abs() < 0.02, "{center:?}");
        assert!((radius - ar).abs() < 0.02, "{radius}");

        // End-to-end PDF test: 4 separate 90-degree cubic Bezier arcs (shifted by 20 deg) -> 1 Circle.
        let qspan = PI * 0.5;
        let k = (4.0 / 3.0) * libm::tan(qspan * 0.25) * ar;
        let mut arc_content = String::from("0.5 w 0 0 0 RG\n");
        for i in 0..4 {
            let a0 = 20.0 * PI / 180.0 + (i as f64) * qspan;
            let a1 = a0 + qspan;
            let p0 = (acx + ar * libm::cos(a0), acy + ar * libm::sin(a0));
            let p3 = (acx + ar * libm::cos(a1), acy + ar * libm::sin(a1));
            let c1 = (p0.0 - k * libm::sin(a0), p0.1 + k * libm::cos(a0));
            let c2 = (p3.0 + k * libm::sin(a1), p3.1 - k * libm::cos(a1));
            arc_content.push_str(&format!(
                "{:.4} {:.4} m {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} c S\n",
                p0.0 / PT_TO_MM,
                p0.1 / PT_TO_MM,
                c1.0 / PT_TO_MM,
                c1.1 / PT_TO_MM,
                c2.0 / PT_TO_MM,
                c2.1 / PT_TO_MM,
                p3.0 / PT_TO_MM,
                p3.1 / PT_TO_MM,
            ));
        }
        let pdf_arcs = build_pdf(283.4646, 283.4646, &arc_content, None);
        let v_arcs = extract_pdf_vectors(&pdf_arcs, &PdfImportOptions::default()).unwrap();
        assert_eq!(v_arcs.items.len(), 1, "{:?}", v_arcs.items);
        let PdfCurve::Circle { center, radius } = v_arcs.items[0].curve else { panic!("expected circle: {:?}", v_arcs.items[0].curve) };
        assert!((center.x - acx).abs() < 0.02 && (center.y - acy).abs() < 0.02, "{center:?}");
        assert!((radius - ar).abs() < 0.02, "{radius}");

        // Identical duplicate circles collapse into 1 Circle.
        let mut two_circles = vec![
            PdfVectorItem {
                curve: PdfCurve::Circle { center: Vec2::new(10.0, 20.0), radius: 5.0 },
                stroke_width_mm: 0.5,
                stroke_rgb: Some([0, 0, 0]),
            },
            PdfVectorItem {
                curve: PdfCurve::Circle { center: Vec2::new(10.01, 20.0), radius: 5.005 },
                stroke_width_mm: 0.5,
                stroke_rgb: Some([0, 0, 0]),
            },
        ];
        let (deduped, skip_cnt) = merge_concentric_arcs_and_dedup_circles(std::mem::take(&mut two_circles));
        assert_eq!(deduped.len(), 1);
        assert_eq!(skip_cnt, 1);
    }

    #[test]
    fn recognizes_fine_large_fillet_and_absorbs_gap_chords_into_circle() {
        // Large-radius finely tessellated 90 deg fillet arc (R=15 mm, 45 segments -> 2 deg per step)
        let (fcx, fcy, fr) = (30.0, 30.0, 15.0);
        let n_seg = 45usize;
        let fillet_pts: Vec<(f64, f64)> = (0..=n_seg)
            .map(|i| {
                let ang = (PI * 0.5) * (i as f64) / (n_seg as f64);
                (fcx + fr * libm::cos(ang), fcy + fr * libm::sin(ang))
            })
            .collect();
        let content = format!("0.5 w 0 0 0 RG\n{}", polyline_pdf_cmd(&fillet_pts, false));
        let pdf = build_pdf(283.4646, 283.4646, &content, None);
        let v = extract_pdf_vectors(&pdf, &PdfImportOptions::default()).unwrap();
        assert_eq!(v.items.len(), 1, "{:?}", v.items);
        let PdfCurve::Arc { center, from, to } = v.items[0].curve else { panic!("expected arc: {:?}", v.items[0].curve) };
        assert!((center.x - fcx).abs() < 0.02 && (center.y - fcy).abs() < 0.02, "{center:?}");
        assert!((dist(from, center) - fr).abs() < 0.02 && (dist(to, center) - fr).abs() < 0.02);

        // 310 deg CCW arc + 3 short chords closing the remaining 50 deg gap -> promoted to 1 Circle.
        let (cx, cy, r) = (50.0, 50.0, 10.0);
        let c = Vec2::new(cx, cy);
        let pt = |deg: f64| {
            let a = deg * PI / 180.0;
            Vec2::new(cx + r * libm::cos(a), cy + r * libm::sin(a))
        };
        let mut items = vec![
            PdfVectorItem { curve: PdfCurve::Arc { center: c, from: pt(0.0), to: pt(310.0) }, stroke_width_mm: 0.5, stroke_rgb: Some([0, 0, 0]) },
            PdfVectorItem { curve: PdfCurve::Line { from: pt(310.0), to: pt(327.0) }, stroke_width_mm: 0.5, stroke_rgb: Some([0, 0, 0]) },
            PdfVectorItem { curve: PdfCurve::Line { from: pt(327.0), to: pt(344.0) }, stroke_width_mm: 0.5, stroke_rgb: Some([0, 0, 0]) },
            PdfVectorItem { curve: PdfCurve::Line { from: pt(344.0), to: pt(360.0) }, stroke_width_mm: 0.5, stroke_rgb: Some([0, 0, 0]) },
            // Long tangent line must NOT be absorbed.
            PdfVectorItem {
                curve: PdfCurve::Line { from: pt(0.0), to: Vec2::new(cx + r, cy + 20.0) },
                stroke_width_mm: 0.5,
                stroke_rgb: Some([0, 0, 0]),
            },
        ];
        let (absorbed, skip_cnt) = absorb_chords_into_arcs_and_circles(std::mem::take(&mut items));
        assert_eq!(absorbed.len(), 2, "{absorbed:?}");
        assert_eq!(skip_cnt, 3);
        let PdfCurve::Circle { center, radius } = absorbed[0].curve else { panic!("expected circle: {:?}", absorbed[0].curve) };
        assert!((center.x - cx).abs() < 0.02 && (center.y - cy).abs() < 0.02, "{center:?}");
        assert!((radius - r).abs() < 0.02, "{radius}");
        assert!(matches!(absorbed[1].curve, PdfCurve::Line { .. }));
    }
}
