//! Shared leader-line and shelf geometry for callouts and annotations (GOST 2.316, D502).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
}

/// Rendered geometry of one leader callout.
#[derive(Clone)]
pub struct LeaderLayout {
    pub strokes: Vec<Stroke<'static>>,
    pub texts: Vec<PlacedText>,
    pub bbox: SheetRect,
    /// Shelf endpoints `[left, right]`.
    pub shelf: [[f64; 2]; 2],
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
                    shelf_left = shelf_left.min(knee_x);
                    shelf_right = shelf_right.max(knee_x);
                }
            }
            knees.push([knee_x, py]);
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
        }
        strokes.push(crate::dimension::line_stroke([shelf_left, py], [shelf_right, py], width_mm));

        let bbox = layout_bbox(&strokes, &texts, self.placement);
        LeaderLayout { strokes, texts, bbox, shelf: [[shelf_left, py], [shelf_right, py]] }
    }
}

fn empty_layout(placement: [f64; 2]) -> LeaderLayout {
    LeaderLayout {
        strokes: Vec::new(),
        texts: Vec::new(),
        bbox: SheetRect { x: placement[0], y: placement[1], w: 0.0, h: 0.0 },
        shelf: [placement, placement],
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
}
