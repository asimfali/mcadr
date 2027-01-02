//! Shared leader-line and shelf geometry for callouts and annotations (GOST 2.316, D502).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use std::cmp::Ordering;

use mcadr_math::{Vec2, orient2d_det};

use crate::dimension::draw_leader_ending;
use crate::font::{FontFace, TextStyle};
use crate::pdf::{Geometry, Stroke};
use crate::sheet::{Align, DimensionStyle, DrawingElement, LeaderEnding, LeaderStyle, PlacedText, SheetRect};

/// Meaning of a leader callout: a plain note or a position designation (GOST 2.109).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LeaderKind {
    #[default]
    Note,
    Position,
}

/// Side of the shelf relative to its placement point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LeaderShelfSide {
    #[default]
    Auto,
    Left,
    Right,
}

/// One resolved pointer of a leader callout in sheet millimetres.
#[derive(Clone, Debug, PartialEq)]
pub struct LeaderTip {
    pub point: [f64; 2],
    pub ending: LeaderEnding,
    /// Optional intermediate bend point in sheet millimetres.
    pub bend: Option<[f64; 2]>,
}

/// Resolved leader/note callout laid out in sheet millimetres.
#[derive(Clone, Debug, PartialEq)]
pub struct LeaderCallout {
    pub tips: Vec<LeaderTip>,
    pub placement: [f64; 2],
    pub shelf_side: LeaderShelfSide,
    pub kind: LeaderKind,
    pub text_above: Vec<String>,
    pub text_below: Vec<String>,
    /// Draw GOST 2.309 "no material removal" signs on both sides at 1/3 of the inclined leader from the shelf.
    pub thickness_no_removal: bool,
}

/// Rendered geometry of one leader callout.
#[derive(Clone)]
pub struct LeaderLayout {
    pub strokes: Vec<Stroke<'static>>,
    pub texts: Vec<PlacedText>,
    pub bbox: SheetRect,
    /// Shelf endpoints `[left, right]`.
    pub shelf: [[f64; 2]; 2],
    /// Computed shelf placement point (may differ from the annotation's manual placement).
    pub placement: [f64; 2],
}

/// Sheet constraints and already occupied geometry for automatic leader placement.
#[derive(Clone, Debug)]
pub struct LeaderObstacles {
    pub frame: SheetRect,
    pub forbidden_rects: Vec<SheetRect>,
    pub existing_lines: Vec<[[f64; 2]; 2]>,
}

impl Default for LeaderObstacles {
    fn default() -> Self {
        Self { frame: SheetRect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }, forbidden_rects: Vec::new(), existing_lines: Vec::new() }
    }
}

struct TextLine {
    text: String,
    style: TextStyle,
    width_mm: f64,
}

impl LeaderCallout {
    /// Deterministically lay out the leader lines, shelf and multiline text.
    pub fn layout(&self, style: DimensionStyle, leaders: LeaderStyle, width_mm: f64, text_style: &TextStyle, face: &FontFace) -> LeaderLayout {
        if !self.placement.iter().all(|v| v.is_finite()) {
            return empty_layout(self.placement);
        }
        let base_style = TextStyle { angle_deg: 0.0, ..text_style.clone() };
        let line_height = |line: &str, height: f64| face.measure_width_mm(line, height, base_style.width_factor);
        let scaled_first = self.kind == LeaderKind::Position && !self.text_above.is_empty();
        let position_scale =
            if leaders.position_text_scale.is_finite() && leaders.position_text_scale >= 1.0 { leaders.position_text_scale } else { 1.0 };
        let make_line = |text: &str, height: f64| TextLine {
            text: text.to_owned(),
            style: TextStyle { height_mm: height, ..base_style.clone() },
            width_mm: line_height(text, height),
        };
        let above: Vec<TextLine> = self
            .text_above
            .iter()
            .filter(|line| !line.trim().is_empty())
            .enumerate()
            .map(|(index, line)| {
                let scale = if scaled_first && index == 0 { position_scale } else { 1.0 };
                make_line(line, text_style.height_mm * scale)
            })
            .collect();
        let below: Vec<TextLine> =
            self.text_below.iter().filter(|line| !line.trim().is_empty()).map(|line| make_line(line, text_style.height_mm)).collect();

        let base_height = text_style.height_mm;
        let gap = leaders.text_gap(base_height);
        let below_gap = leaders.below_text_gap(base_height);
        let left_over = leaders.shelf_overrun_left(base_height);
        let right_over = leaders.shelf_overrun_right(base_height);
        let max_width = above.iter().chain(&below).map(|line| line.width_mm).fold(0.0, f64::max);
        let text_shelf = (left_over + max_width + right_over).max(leaders.min_shelf_length_mm);

        let [px, py] = self.placement;
        let finite_tips: Vec<[f64; 2]> = self.tips.iter().filter(|tip| tip.point.iter().all(|v| v.is_finite())).map(|tip| tip.point).collect();
        let mean_x = if finite_tips.is_empty() { px } else { finite_tips.iter().map(|tip| tip[0]).sum::<f64>() / finite_tips.len() as f64 };
        let dir = match self.shelf_side {
            LeaderShelfSide::Left => -1.0,
            LeaderShelfSide::Right => 1.0,
            LeaderShelfSide::Auto => {
                if mean_x <= px {
                    1.0
                } else {
                    -1.0
                }
            }
        };
        let [mut shelf_left, mut shelf_right] = if dir > 0.0 { [px, px + text_shelf] } else { [px - text_shelf, px] };

        // A leader line to the shelf must stay steeper than 30° to it (D410);
        // the preferred target is the configured leader angle (45° by default).
        let target_deg = if style.leader_angle_deg > 30.0 && style.leader_angle_deg < 90.0 { style.leader_angle_deg } else { 45.0 };
        let max_run_factor = 1.0 / libm::tan(30.0_f64.to_radians()) * (1.0 - 1e-6);
        let target_run_factor = 1.0 / libm::tan(target_deg.to_radians());
        let mut knees = Vec::with_capacity(self.tips.len());
        for tip in &self.tips {
            if !tip.point.iter().all(|v| v.is_finite()) {
                knees.push([px, py]);
                continue;
            }
            // An explicit side places the shelf from its placement point; Auto joins
            // the shelf edge nearest to this pointer.
            let edge = match self.shelf_side {
                LeaderShelfSide::Left | LeaderShelfSide::Right => px,
                LeaderShelfSide::Auto => {
                    if (tip.point[0] - shelf_left).abs() <= (tip.point[0] - shelf_right).abs() {
                        shelf_left
                    } else {
                        shelf_right
                    }
                }
            };
            let from = tip.bend.filter(|bend| bend.iter().all(|v| v.is_finite())).unwrap_or(tip.point);
            let dy = py - from[1];
            let mut knee_x = edge;
            if dy.abs() > 0.0 {
                let dx = edge - from[0];
                let max_run = dy.abs() * max_run_factor;
                if dx.abs() >= max_run {
                    let sign = if dx != 0.0 { dx.signum() } else { dir };
                    let target_run = dy.abs() * target_run_factor;
                    knee_x = from[0] + sign * target_run;
                }
            }
            knees.push([knee_x, py]);
        }
        if !knees.is_empty() {
            let min_knee_x = knees.iter().map(|knee| knee[0]).fold(f64::INFINITY, f64::min);
            let max_knee_x = knees.iter().map(|knee| knee[0]).fold(f64::NEG_INFINITY, f64::max);
            if dir > 0.0 {
                shelf_left = min_knee_x;
                shelf_right = max_knee_x.max(shelf_left + text_shelf);
            } else {
                shelf_right = max_knee_x;
                shelf_left = min_knee_x.min(shelf_right - text_shelf);
            }
        }

        let mut strokes = Vec::new();
        let mut texts = Vec::new();
        let text_left = shelf_left + left_over;
        let spacing = if leaders.line_spacing_factor.is_finite() && leaders.line_spacing_factor > 1.0 { leaders.line_spacing_factor } else { 1.35 };
        let mut above_baseline = py + gap;
        let mut above_anchors = vec![[text_left, above_baseline]; above.len()];
        for (index, line) in above.iter().enumerate().rev() {
            above_anchors[index] = [text_left, above_baseline];
            above_baseline += spacing * line.style.height_mm;
        }
        for (line, anchor) in above.iter().zip(above_anchors) {
            texts.push(PlacedText {
                element: DrawingElement::DimensionText,
                text: line.text.clone(),
                anchor,
                width_mm: line.width_mm,
                style: line.style.clone(),
                align: Align::Left,
                compressed: false,
            });
        }
        let mut below_baseline = py - below_gap - below.first().map_or(0.0, |line| line.style.height_mm);
        for line in &below {
            texts.push(PlacedText {
                element: DrawingElement::DimensionText,
                text: line.text.clone(),
                anchor: [text_left, below_baseline],
                width_mm: line.width_mm,
                style: line.style.clone(),
                align: Align::Left,
                compressed: false,
            });
            below_baseline -= spacing * line.style.height_mm;
        }

        let dot_diameter = leaders.dot_diameter(style.arrow_width_mm);
        for (tip, knee) in self.tips.iter().zip(&knees) {
            let next = tip.bend.filter(|bend| bend.iter().all(|v| v.is_finite())).unwrap_or(*knee);
            let dx = next[0] - tip.point[0];
            let dy = next[1] - tip.point[1];
            let len = libm::hypot(dx, dy);
            if len > 0.0 {
                let ray = [dx / len, dy / len];
                let drawn = draw_leader_ending(&mut strokes, tip.point, ray, tip.ending, style, dot_diameter, width_mm);
                if drawn.line_start != next {
                    strokes.push(crate::dimension::line_stroke(drawn.line_start, next, width_mm));
                }
            }
            if next != *knee && next.iter().all(|v| v.is_finite()) {
                strokes.push(crate::dimension::line_stroke(next, *knee, width_mm));
            }
            if self.thickness_no_removal {
                // Draw GOST 2.309 "no material removal" signs on both sides at 1/3 of the inclined
                // segment length from the shelf corner (`knee`), dynamically tracking any drag.
                let from_pt = tip.bend.filter(|bend| bend.iter().all(|v| v.is_finite())).unwrap_or(tip.point);
                let sx = from_pt[0] - knee[0];
                let sy = from_pt[1] - knee[1];
                let seg_len = libm::hypot(sx, sy);
                if seg_len >= 1.5 {
                    let apex = [knee[0] + sx / 3.0, knee[1] + sy / 3.0];
                    let along = [sx / seg_len, sy / seg_len];
                    let h = base_height;
                    const COS30: f64 = 0.866_025_403_784_438_6;
                    const SIN30: f64 = 0.5;
                    let l1 = 1.4 * h;
                    let l2 = 3.0 * h;
                    let r = 0.35 * h;
                    for u_up in [[-along[1], along[0]], [along[1], -along[0]]] {
                        let u_right = [u_up[1], -u_up[0]];
                        let short_end =
                            [apex[0] + l1 * (COS30 * u_up[0] - SIN30 * u_right[0]), apex[1] + l1 * (COS30 * u_up[1] - SIN30 * u_right[1])];
                        let long_end = [apex[0] + l2 * (COS30 * u_up[0] + SIN30 * u_right[0]), apex[1] + l2 * (COS30 * u_up[1] + SIN30 * u_right[1])];
                        strokes.push(Stroke { element: DrawingElement::Thin, ..crate::dimension::line_stroke(apex, short_end, width_mm) });
                        strokes.push(Stroke { element: DrawingElement::Thin, ..crate::dimension::line_stroke(apex, long_end, width_mm) });
                        let center = [apex[0] + 2.0 * r * u_up[0], apex[1] + 2.0 * r * u_up[1]];
                        strokes.push(Stroke {
                            element: DrawingElement::Thin,
                            geometry: Geometry::Arc { center, radius_mm: r, start_rad: 0.0, sweep_rad: std::f64::consts::TAU },
                            width_mm,
                            dash_mm: &[],
                            dash_phase_mm: 0.0,
                            round_caps: false,
                        });
                    }
                }
            }
        }
        strokes.push(crate::dimension::line_stroke([shelf_left, py], [shelf_right, py], width_mm));

        let bbox = layout_bbox(&strokes, &texts, self.placement);
        LeaderLayout { strokes, texts, bbox, shelf: [[shelf_left, py], [shelf_right, py]], placement: self.placement }
    }

    /// Deterministically picks a shelf placement avoiding obstacles when the manual one collides.
    ///
    /// The annotation's own placement/side fields are not modified; only the returned layout moves.
    #[allow(clippy::too_many_arguments)]
    pub fn layout_avoiding_obstacles(
        &self,
        style: DimensionStyle,
        leaders: LeaderStyle,
        width_mm: f64,
        text_style: &TextStyle,
        face: &FontFace,
        obstacles: &LeaderObstacles,
        avoid_obstacles: bool,
    ) -> LeaderLayout {
        let initial = self.layout(style, leaders, width_mm, text_style, face);
        if !avoid_obstacles {
            return initial;
        }
        let initial_score = score_leader_layout(&initial, obstacles, self.placement, width_mm);
        if !initial_score.outside && initial_score.forbidden == 0 && initial_score.line_crossings == 0 {
            return initial;
        }
        let effective_side = match self.shelf_side {
            LeaderShelfSide::Left => LeaderShelfSide::Left,
            LeaderShelfSide::Right => LeaderShelfSide::Right,
            LeaderShelfSide::Auto => {
                let finite: Vec<[f64; 2]> = self.tips.iter().filter(|tip| tip.point.iter().all(|v| v.is_finite())).map(|tip| tip.point).collect();
                let mean_x = if finite.is_empty() { self.placement[0] } else { finite.iter().map(|tip| tip[0]).sum::<f64>() / finite.len() as f64 };
                if mean_x <= self.placement[0] { LeaderShelfSide::Right } else { LeaderShelfSide::Left }
            }
        };
        let opposite = match effective_side {
            LeaderShelfSide::Left => LeaderShelfSide::Right,
            _ => LeaderShelfSide::Left,
        };

        let mut best_score = initial_score;
        let mut best_layout = initial;
        let mut consider = |placement: [f64; 2], side: LeaderShelfSide| {
            let mut candidate = self.clone();
            candidate.placement = placement;
            candidate.shelf_side = side;
            let laid = candidate.layout(style, leaders, width_mm, text_style, face);
            let score = score_leader_layout(&laid, obstacles, self.placement, width_mm);
            if score.better_than(best_score) {
                best_score = score;
                best_layout = laid;
            }
        };

        // 1) Opposite shelf side at the same placement point.
        consider(self.placement, opposite);
        // 2) Stepped translations in a deterministic order, both sides.
        let step = text_style.height_mm * 1.5;
        let sides = [effective_side, opposite];
        for k in 1..=4 {
            let d = step * k as f64;
            let offsets = [[0.0, d], [0.0, -d], [-d, 0.0], [d, 0.0], [-d, d], [d, d], [-d, -d], [d, -d]];
            for offset in offsets {
                let placement = [self.placement[0] + offset[0], self.placement[1] + offset[1]];
                for side in sides {
                    consider(placement, side);
                }
            }
        }
        best_layout
    }
}

/// Exact segment intersection using `orient2d_det`; shared endpoints are not intersections.
pub fn segments_intersect_exact(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let a = Vec2::new(a[0], a[1]);
    let b = Vec2::new(b[0], b[1]);
    let c = Vec2::new(c[0], c[1]);
    let d = Vec2::new(d[0], d[1]);
    let o1 = orient2d_det(a, b, c);
    let o2 = orient2d_det(a, b, d);
    let o3 = orient2d_det(c, d, a);
    let o4 = orient2d_det(c, d, b);
    let sign = |value: f64| {
        if value > 0.0 {
            1
        } else if value < 0.0 {
            -1
        } else {
            0
        }
    };
    if sign(o1) * sign(o2) < 0 && sign(o3) * sign(o4) < 0 {
        return true;
    }
    let on_segment = |p: Vec2, u: Vec2, v: Vec2| p.x >= u.x.min(v.x) && p.x <= u.x.max(v.x) && p.y >= u.y.min(v.y) && p.y <= u.y.max(v.y);
    if o1 == 0.0 && o2 == 0.0 && o3 == 0.0 && o4 == 0.0 {
        let use_x = (b.x - a.x).abs() >= (b.y - a.y).abs();
        let (a0, a1, b0, b1) =
            if use_x { (a.x.min(b.x), a.x.max(b.x), c.x.min(d.x), c.x.max(d.x)) } else { (a.y.min(b.y), a.y.max(b.y), c.y.min(d.y), c.y.max(d.y)) };
        return a0.max(b0) < a1.min(b1);
    }
    (o1 == 0.0 && c != a && c != b && on_segment(c, a, b))
        || (o2 == 0.0 && d != a && d != b && on_segment(d, a, b))
        || (o3 == 0.0 && a != c && a != d && on_segment(a, c, d))
        || (o4 == 0.0 && b != c && b != d && on_segment(b, c, d))
}

#[derive(Clone, Copy)]
struct LeaderCandidateScore {
    outside: bool,
    forbidden: usize,
    line_crossings: usize,
    shift: f64,
    clearance: f64,
}

impl LeaderCandidateScore {
    fn better_than(self, other: Self) -> bool {
        if self.outside != other.outside {
            return !self.outside;
        }
        if self.forbidden != other.forbidden {
            return self.forbidden < other.forbidden;
        }
        if self.line_crossings != other.line_crossings {
            return self.line_crossings < other.line_crossings;
        }
        match self.shift.total_cmp(&other.shift) {
            Ordering::Less => true,
            Ordering::Greater => false,
            Ordering::Equal => self.clearance.total_cmp(&other.clearance) == Ordering::Greater,
        }
    }
}

fn rects_overlap_exact(a: SheetRect, b: SheetRect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

fn owned_rects(layout: &LeaderLayout, width_mm: f64) -> Vec<SheetRect> {
    let mut rects: Vec<SheetRect> =
        layout.texts.iter().map(|text| SheetRect { x: text.anchor[0], y: text.anchor[1], w: text.width_mm, h: text.style.height_mm }).collect();
    let left = layout.shelf[0][0].min(layout.shelf[1][0]);
    let right = layout.shelf[0][0].max(layout.shelf[1][0]);
    let y = layout.shelf[0][1];
    rects.push(SheetRect { x: left, y: y - width_mm * 0.5, w: right - left, h: width_mm });
    rects
}

fn slanted_leader_segments(layout: &LeaderLayout) -> Vec<[[f64; 2]; 2]> {
    layout
        .strokes
        .iter()
        .filter_map(|stroke| {
            if stroke.element != DrawingElement::DimensionLine {
                return None;
            }
            let Geometry::Line { from, to } = stroke.geometry else { return None };
            (from != to && from[1] != to[1]).then_some([from, to])
        })
        .collect()
}

fn clearance_to_obstacles(layout: &LeaderLayout, obstacles: &LeaderObstacles, width_mm: f64) -> f64 {
    let frame = obstacles.frame;
    let bbox = layout.bbox;
    let mut best = f64::INFINITY;
    for margin in [bbox.x - frame.x, bbox.y - frame.y, frame.x + frame.w - (bbox.x + bbox.w), frame.y + frame.h - (bbox.y + bbox.h)] {
        best = best.min(margin);
    }
    for rect in owned_rects(layout, width_mm) {
        for forbidden in &obstacles.forbidden_rects {
            let dx = if rect.x + rect.w < forbidden.x {
                forbidden.x - (rect.x + rect.w)
            } else if forbidden.x + forbidden.w < rect.x {
                rect.x - (forbidden.x + forbidden.w)
            } else {
                0.0
            };
            let dy = if rect.y + rect.h < forbidden.y {
                forbidden.y - (rect.y + rect.h)
            } else if forbidden.y + forbidden.h < rect.y {
                rect.y - (forbidden.y + forbidden.h)
            } else {
                0.0
            };
            best = best.min(libm::hypot(dx, dy));
        }
    }
    if best.is_finite() { best } else { 0.0 }
}

fn score_leader_layout(layout: &LeaderLayout, obstacles: &LeaderObstacles, original: [f64; 2], width_mm: f64) -> LeaderCandidateScore {
    let frame = obstacles.frame;
    let bbox = layout.bbox;
    let outside = bbox.x < frame.x || bbox.y < frame.y || bbox.x + bbox.w > frame.x + frame.w || bbox.y + bbox.h > frame.y + frame.h;
    let rects = owned_rects(layout, width_mm);
    let mut forbidden = 0usize;
    for rect in &rects {
        for obstacle in &obstacles.forbidden_rects {
            if rects_overlap_exact(*rect, *obstacle) {
                forbidden += 1;
            }
        }
    }
    let segments = slanted_leader_segments(layout);
    let mut line_crossings = 0usize;
    for [a, b] in &segments {
        for [c, d] in &obstacles.existing_lines {
            if segments_intersect_exact(*a, *b, *c, *d) {
                line_crossings += 1;
            }
        }
    }
    let shift = libm::hypot(layout.placement[0] - original[0], layout.placement[1] - original[1]);
    let clearance = clearance_to_obstacles(layout, obstacles, width_mm);
    LeaderCandidateScore { outside, forbidden, line_crossings, shift, clearance }
}

fn empty_layout(placement: [f64; 2]) -> LeaderLayout {
    LeaderLayout {
        strokes: Vec::new(),
        texts: Vec::new(),
        bbox: SheetRect { x: placement[0], y: placement[1], w: 0.0, h: 0.0 },
        shelf: [placement, placement],
        placement,
    }
}

fn layout_bbox(strokes: &[Stroke<'_>], texts: &[PlacedText], fallback: [f64; 2]) -> SheetRect {
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    let mut include = |point: [f64; 2]| {
        if point.iter().all(|value| value.is_finite()) {
            for axis in 0..2 {
                lo[axis] = lo[axis].min(point[axis]);
                hi[axis] = hi[axis].max(point[axis]);
            }
        }
    };
    for stroke in strokes {
        match stroke.geometry {
            Geometry::Line { from, to } => {
                include(from);
                include(to);
            }
            Geometry::Arc { center, radius_mm, .. } => {
                include([center[0] - radius_mm, center[1] - radius_mm]);
                include([center[0] + radius_mm, center[1] + radius_mm]);
            }
            Geometry::Triangle { points } => {
                for point in points {
                    include(point);
                }
            }
        }
    }
    for text in texts {
        include(text.anchor);
        include([text.anchor[0] + text.width_mm, text.anchor[1] + text.style.height_mm]);
    }
    if lo[0].is_finite() && hi[0].is_finite() && lo[1].is_finite() && hi[1].is_finite() {
        SheetRect { x: lo[0], y: lo[1], w: hi[0] - lo[0], h: hi[1] - lo[1] }
    } else {
        SheetRect { x: fallback[0], y: fallback[1], w: 0.0, h: 0.0 }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::Path;

    use crate::font::FontStore;

    use super::*;

    fn font() -> (FontStore, TextStyle) {
        let fonts = FontStore::load_dirs(&[Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        (fonts, TextStyle::gost_regular(3.5))
    }

    fn callout(ending: LeaderEnding) -> LeaderCallout {
        LeaderCallout {
            tips: vec![LeaderTip { point: [0.0, 0.0], ending, bend: None }],
            placement: [12.0, 12.0],
            shelf_side: LeaderShelfSide::Right,
            kind: LeaderKind::Note,
            text_above: vec!["Метка".into()],
            text_below: Vec::new(),
            thickness_no_removal: false,
        }
    }

    #[test]
    fn leader_endings_draw_arrow_dot_or_nothing_at_the_pointer() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle { dot_diameter_mm: Some(1.6), ..LeaderStyle::default() };

        let arrow = callout(LeaderEnding::Arrow).layout(style, leaders, 0.25, &text_style, face);
        let triangle = arrow.strokes.iter().find_map(|s| match s.geometry {
            Geometry::Triangle { points } if s.element == DrawingElement::DimensionArrow => Some(points),
            _ => None,
        });
        assert_eq!(triangle.unwrap()[0], [0.0, 0.0]);
        assert_eq!(arrow.texts.len(), 1);

        let dot = callout(LeaderEnding::Dot).layout(style, leaders, 0.25, &text_style, face);
        assert!(dot.strokes.iter().any(|s| {
            s.element == DrawingElement::DimensionArrow
                && s.round_caps
                && s.width_mm == 1.6
                && matches!(s.geometry, Geometry::Line { from, to } if from == [0.0, 0.0] && to == [0.0, 0.0])
        }));
        assert!(!dot.strokes.iter().any(|s| matches!(s.geometry, Geometry::Triangle { .. })));

        let none = callout(LeaderEnding::None).layout(style, leaders, 0.25, &text_style, face);
        assert!(!none.strokes.iter().any(|s| s.element == DrawingElement::DimensionArrow));
        assert!(none.strokes.iter().any(|s| matches!(s.geometry, Geometry::Line { from, to } if from == [0.0, 0.0] && to[1] == 12.0)));
    }

    #[test]
    fn several_pointers_meet_the_shelf_and_expand_its_bbox() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle::default();
        let mut callout = callout(LeaderEnding::None);
        callout.tips = vec![
            LeaderTip { point: [-20.0, 2.0], ending: LeaderEnding::None, bend: None },
            LeaderTip { point: [-8.0, 4.0], ending: LeaderEnding::Arrow, bend: None },
        ];
        callout.placement = [10.0, 12.0];
        callout.shelf_side = LeaderShelfSide::Auto;
        let laid = callout.layout(style, leaders, 0.25, &text_style, face);
        let tips_started = laid
            .strokes
            .iter()
            .filter(|s| matches!(s.geometry, Geometry::Line { from, to } if from != to && (from[1] < 12.0 || to[1] < 12.0)))
            .count();
        assert_eq!(tips_started, 2);
        assert!(laid.shelf[0][0] <= laid.shelf[1][0]);
        assert!(laid.strokes.iter().any(|s| { matches!(s.geometry, Geometry::Line { from, to } if from == laid.shelf[0] && to == laid.shelf[1]) }));
        assert!(laid.bbox.x <= -20.0);
        assert!(laid.bbox.y <= 2.0);
        assert!(laid.bbox.y + laid.bbox.h >= 12.0 + text_style.height_mm);
    }

    #[test]
    fn multiline_text_uses_above_and_below_gaps_and_line_spacing() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle { text_gap_mm: Some(1.0), below_text_gap_mm: Some(2.0), line_spacing_factor: 1.5, ..LeaderStyle::default() };
        let mut callout = callout(LeaderEnding::None);
        callout.placement = [10.0, 20.0];
        callout.text_above = vec!["Верх 1".into(), "Верх 2".into()];
        callout.text_below = vec!["Низ 1".into(), "Низ 2".into()];
        let laid = callout.layout(style, leaders, 0.25, &text_style, face);
        assert_eq!(laid.texts.len(), 4);
        let above: Vec<_> = laid.texts.iter().filter(|t| t.text.starts_with("Верх")).collect();
        let below: Vec<_> = laid.texts.iter().filter(|t| t.text.starts_with("Низ")).collect();
        assert_eq!((above[0].text.as_str(), above[1].text.as_str()), ("Верх 1", "Верх 2"));
        assert_eq!((below[0].text.as_str(), below[1].text.as_str()), ("Низ 1", "Низ 2"));
        let spacing = 1.5 * text_style.height_mm;
        assert!((above[1].anchor[1] - (20.0 + 1.0)).abs() < 1e-9);
        assert!((above[0].anchor[1] - above[1].anchor[1] - spacing).abs() < 1e-9);
        let top_of_below = below[0].anchor[1] + below[0].style.height_mm;
        assert!((top_of_below - (20.0 - 2.0)).abs() < 1e-9);
        assert!((below[0].anchor[1] - below[1].anchor[1] - spacing).abs() < 1e-9);
        assert!(laid.bbox.y < below[1].anchor[1]);
        assert!(laid.bbox.y + laid.bbox.h >= above[0].anchor[1] + text_style.height_mm - 1e-9);
    }

    #[test]
    fn position_number_stays_large_with_text_below() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle { position_text_scale: 1.5, ..LeaderStyle::default() };
        let position =
            LeaderCallout { kind: LeaderKind::Position, text_above: vec!["1".into(), "вторая".into()], ..callout(LeaderEnding::None) };
        let laid = position.layout(style, leaders, 0.25, &text_style, face);
        let first = laid.texts.iter().find(|text| text.text == "1").unwrap();
        let second = laid.texts.iter().find(|text| text.text == "вторая").unwrap();
        assert!((first.style.height_mm - text_style.height_mm * 1.5).abs() < 1e-9);
        assert!((second.style.height_mm - text_style.height_mm).abs() < 1e-9);
        let note = LeaderCallout { kind: LeaderKind::Note, ..position.clone() };
        let noted = note.layout(style, leaders, 0.25, &text_style, face);
        assert!(noted.texts.iter().all(|text| (text.style.height_mm - text_style.height_mm).abs() < 1e-9));
        let with_below = LeaderCallout { text_below: vec!["Прим.".into()], ..position };
        let mixed = with_below.layout(style, leaders, 0.25, &text_style, face);
        let first = mixed.texts.iter().find(|text| text.text == "1").unwrap();
        let second = mixed.texts.iter().find(|text| text.text == "вторая").unwrap();
        let below = mixed.texts.iter().find(|text| text.text == "Прим.").unwrap();
        assert!((first.style.height_mm - text_style.height_mm * 1.5).abs() < 1e-9);
        assert!((second.style.height_mm - text_style.height_mm).abs() < 1e-9);
        assert!((below.style.height_mm - text_style.height_mm).abs() < 1e-9);
    }

    #[test]
    fn steep_rule_adjusts_a_shallow_knee_and_supports_an_explicit_bend() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle::default();
        let callout = LeaderCallout {
            tips: vec![LeaderTip { point: [0.0, 0.0], ending: LeaderEnding::None, bend: None }],
            placement: [100.0, 10.0],
            shelf_side: LeaderShelfSide::Right,
            kind: LeaderKind::Note,
            text_above: vec!["A".into()],
            text_below: Vec::new(),
            thickness_no_removal: false,
        };
        let laid = callout.layout(style, leaders, 0.25, &text_style, face);
        let slanted = laid
            .strokes
            .iter()
            .find_map(|s| match s.geometry {
                Geometry::Line { from, to } if from == [0.0, 0.0] && to[1] == 10.0 => Some(to),
                _ => None,
            })
            .unwrap();
        let angle = libm::atan2((slanted[1] - 0.0).abs(), (slanted[0] - 0.0).abs()).to_degrees();
        assert!(angle > 30.0, "angle {angle}");
        assert!((angle - 45.0).abs() < 1e-6, "target 45° expected, got {angle}");
        assert!(laid.shelf[0][0] <= slanted[0]);

        let bent = LeaderCallout { tips: vec![LeaderTip { point: [0.0, 0.0], ending: LeaderEnding::None, bend: Some([5.0, 5.0]) }], ..callout };
        let laid = bent.layout(style, leaders, 0.25, &text_style, face);
        assert!(laid.strokes.iter().any(|s| matches!(s.geometry, Geometry::Line { from, to } if from == [0.0, 0.0] && to == [5.0, 5.0])));
        let knee = laid
            .strokes
            .iter()
            .find_map(|s| match s.geometry {
                Geometry::Line { from, to } if from == [5.0, 5.0] && to[1] == 10.0 => Some(to),
                _ => None,
            })
            .unwrap();
        let angle = libm::atan2((knee[1] - 5.0).abs(), (knee[0] - 5.0).abs()).to_degrees();
        assert!(angle > 30.0, "bend angle {angle}");
        assert!((angle - 45.0).abs() < 1e-6);
    }

    fn obstacle_callout() -> LeaderCallout {
        LeaderCallout {
            tips: vec![LeaderTip { point: [80.0, 80.0], ending: LeaderEnding::Arrow, bend: None }],
            placement: [100.0, 100.0],
            shelf_side: LeaderShelfSide::Right,
            kind: LeaderKind::Note,
            text_above: vec!["Метка".into()],
            text_below: Vec::new(),
            thickness_no_removal: false,
        }
    }

    fn overlaps_any(layout: &LeaderLayout, obstacles: &LeaderObstacles, width_mm: f64) -> bool {
        owned_rects(layout, width_mm).iter().any(|rect| obstacles.forbidden_rects.iter().any(|o| rects_overlap_exact(*rect, *o)))
    }

    #[test]
    fn avoiding_obstacles_keeps_a_free_manual_position_and_side() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle::default();
        let obstacles = LeaderObstacles { frame: SheetRect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, ..LeaderObstacles::default() };
        let laid = obstacle_callout().layout_avoiding_obstacles(style, leaders, 0.25, &text_style, face, &obstacles, true);
        assert_eq!(laid.placement, [100.0, 100.0]);
        assert_eq!(laid.shelf[0][0], 100.0);
        assert!(laid.shelf[1][0] > 100.0, "manual right shelf must stay on the right");
    }

    #[test]
    fn avoiding_obstacles_flips_the_shelf_or_moves_inside_the_frame() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle::default();
        let mut obstacles = LeaderObstacles { frame: SheetRect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, ..LeaderObstacles::default() };
        obstacles.forbidden_rects.push(SheetRect { x: 100.0, y: 92.0, w: 60.0, h: 18.0 });
        let laid = obstacle_callout().layout_avoiding_obstacles(style, leaders, 0.25, &text_style, face, &obstacles, true);
        assert_eq!(laid.placement, [100.0, 100.0], "opposite shelf side needs no shift");
        assert!(laid.shelf[1][0] <= 100.0 && laid.shelf[0][0] < laid.shelf[1][0], "shelf must flip left: {:?}", laid.shelf);
        assert!(!overlaps_any(&laid, &obstacles, 0.25));

        // Blocking both sides forces a translated placement that still fits the frame.
        let mut both = LeaderObstacles { frame: SheetRect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, ..LeaderObstacles::default() };
        both.forbidden_rects.push(SheetRect { x: 40.0, y: 92.0, w: 120.0, h: 18.0 });
        let laid = obstacle_callout().layout_avoiding_obstacles(style, leaders, 0.25, &text_style, face, &both, true);
        assert_ne!(laid.placement, [100.0, 100.0]);
        assert!(!overlaps_any(&laid, &both, 0.25));
        assert!(laid.bbox.x >= 0.0 && laid.bbox.y >= 0.0 && laid.bbox.x + laid.bbox.w <= 200.0 && laid.bbox.y + laid.bbox.h <= 200.0);
    }

    #[test]
    fn avoiding_obstacles_chooses_a_position_without_line_intersections() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle::default();
        let obstacles = LeaderObstacles {
            frame: SheetRect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 },
            forbidden_rects: Vec::new(),
            existing_lines: vec![[[90.0, 70.0], [90.0, 90.0]]],
        };
        let laid = obstacle_callout().layout_avoiding_obstacles(style, leaders, 0.25, &text_style, face, &obstacles, true);
        assert_ne!(laid.placement, [100.0, 100.0]);
        let segments = slanted_leader_segments(&laid);
        assert!(segments.iter().all(|[a, b]| !segments_intersect_exact(*a, *b, [90.0, 70.0], [90.0, 90.0])));
        assert!(laid.bbox.x >= 0.0 && laid.bbox.y >= 0.0 && laid.bbox.x + laid.bbox.w <= 200.0 && laid.bbox.y + laid.bbox.h <= 200.0);
    }

    #[test]
    fn avoiding_obstacles_disabled_keeps_the_original_placement() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle::default();
        let mut obstacles = LeaderObstacles { frame: SheetRect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, ..LeaderObstacles::default() };
        obstacles.forbidden_rects.push(SheetRect { x: 99.0, y: 92.0, w: 60.0, h: 18.0 });
        let laid = obstacle_callout().layout_avoiding_obstacles(style, leaders, 0.25, &text_style, face, &obstacles, false);
        assert_eq!(laid.placement, [100.0, 100.0]);
        assert_eq!(laid.shelf[0][0], 100.0);
        assert!(laid.shelf[1][0] > 100.0);
        assert!(overlaps_any(&laid, &obstacles, 0.25));
    }

    #[test]
    fn far_placement_keeps_the_shelf_compact_at_text_width() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle::default();
        let expected = (leaders.shelf_overrun_left(text_style.height_mm)
            + face.measure_width_mm("A", text_style.height_mm, text_style.width_factor)
            + leaders.shelf_overrun_right(text_style.height_mm))
        .max(leaders.min_shelf_length_mm);
        let right = LeaderCallout {
            tips: vec![LeaderTip { point: [0.0, 0.0], ending: LeaderEnding::None, bend: None }],
            placement: [100.0, 10.0],
            shelf_side: LeaderShelfSide::Right,
            kind: LeaderKind::Note,
            text_above: vec!["A".into()],
            text_below: Vec::new(),
            thickness_no_removal: false,
        };
        let laid = right.layout(style, leaders, 0.25, &text_style, face);
        let shelf_width = laid.shelf[1][0] - laid.shelf[0][0];
        assert!((shelf_width - expected).abs() < 1e-9, "shelf width {shelf_width} should equal text shelf {expected}");
        assert!((laid.shelf[0][0] - 10.0).abs() < 1e-9, "right shelf starts at the adjusted knee: {:?}", laid.shelf);

        let left = LeaderCallout { shelf_side: LeaderShelfSide::Left, ..right.clone() };
        let laid_left = left.layout(style, leaders, 0.25, &text_style, face);
        let left_width = laid_left.shelf[1][0] - laid_left.shelf[0][0];
        assert!((left_width - expected).abs() < 1e-9, "left shelf width {left_width} should equal text shelf {expected}");
        assert!((laid_left.shelf[1][0] - 10.0).abs() < 1e-9, "left shelf ends at the adjusted knee: {:?}", laid_left.shelf);
    }

    #[test]
    fn thickness_no_removal_draws_two_signs_at_one_third_from_shelf_and_tracks_drag() {
        let (fonts, text_style) = font();
        let face = fonts.resolve_style(&text_style).unwrap();
        let style = DimensionStyle::default();
        let leaders = LeaderStyle::default();

        let first = LeaderCallout {
            tips: vec![LeaderTip { point: [0.0, 0.0], ending: LeaderEnding::Dot, bend: None }],
            placement: [15.0, 15.0],
            shelf_side: LeaderShelfSide::Right,
            kind: LeaderKind::Note,
            text_above: vec!["s2".into()],
            text_below: Vec::new(),
            thickness_no_removal: true,
        };
        let laid1 = first.layout(style, leaders, 0.25, &text_style, face);
        let circles1: Vec<[f64; 2]> = laid1
            .strokes
            .iter()
            .filter_map(|s| match s.geometry {
                Geometry::Arc { center, .. } if s.element == DrawingElement::Thin => Some(center),
                _ => None,
            })
            .collect();
        assert_eq!(circles1.len(), 2, "two no-removal circles on both sides of the inclined leader");
        let mid1 = [(circles1[0][0] + circles1[1][0]) * 0.5, (circles1[0][1] + circles1[1][1]) * 0.5];
        assert!((mid1[0] - 10.0).abs() < 1e-6 && (mid1[1] - 10.0).abs() < 1e-6, "signs must sit at 1/3 from shelf: {mid1:?}");

        let dragged = LeaderCallout { placement: [30.0, 30.0], ..first };
        let laid2 = dragged.layout(style, leaders, 0.25, &text_style, face);
        let circles2: Vec<[f64; 2]> = laid2
            .strokes
            .iter()
            .filter_map(|s| match s.geometry {
                Geometry::Arc { center, .. } if s.element == DrawingElement::Thin => Some(center),
                _ => None,
            })
            .collect();
        assert_eq!(circles2.len(), 2);
        let mid2 = [(circles2[0][0] + circles2[1][0]) * 0.5, (circles2[0][1] + circles2[1][1]) * 0.5];
        assert!((mid2[0] - 20.0).abs() < 1e-6 && (mid2[1] - 20.0).abs() < 1e-6, "signs must dynamically track 1/3 after drag: {mid2:?}");
    }
}
