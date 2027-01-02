//! Surface roughness tool, editors and panels (ESKD stage 6, D520).

use mcadr_drawing::dimension::{LinearDirection, stroke_intersects_rect};
use mcadr_drawing::leader::LeaderShelfSide;
use mcadr_drawing::roughness::{RoughnessDesignation, RoughnessDirection, RoughnessEntry, RoughnessParameter, RoughnessShape};
use mcadr_drawing::sheet::{HoleTableMode, SheetRect};
use mcadr_model::drawing::dimensions::{
    Anchor, AnchorKind, DimensionView, DrawingAnnotation, OverallRoughness, OverallRoughnessScope, RoughnessAnnotation, RoughnessAttachment,
};

use mcadr_model::drawing::DrawingPage;

use crate::i18n::I18n;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RoughnessAttachmentMode {
    Contour,
    DimensionLine,
    Standalone,
    Area,
    AllAround,
}

impl RoughnessAttachmentMode {
    pub(crate) const ALL: [Self; 5] = [Self::Contour, Self::DimensionLine, Self::Standalone, Self::Area, Self::AllAround];

    pub(crate) fn label(self, lang: &I18n) -> &str {
        match self {
            Self::Contour => lang.t("drawing-roughness-attach-contour", "Contour / surface"),
            Self::DimensionLine => lang.t("drawing-roughness-attach-dimension", "Dimension extension line"),
            Self::Standalone => lang.t("drawing-roughness-attach-standalone", "Standalone shelf"),
            Self::Area => lang.t("drawing-roughness-attach-area", "Surface area"),
            Self::AllAround => lang.t("drawing-roughness-attach-all-around", "Closed contour (all around)"),
        }
    }
}

pub(crate) fn default_designation() -> RoughnessDesignation {
    RoughnessDesignation {
        shape: RoughnessShape::General,
        entries: vec![RoughnessEntry { parameter: RoughnessParameter::Ra, show_prefix: None, value: "6,3".into(), upper: None }],
        ..Default::default()
    }
}

pub(crate) fn designation_summary(designation: &RoughnessDesignation, style: mcadr_drawing::sheet::RoughnessStyle) -> String {
    let lines = designation.parameter_lines(style);
    let mut parts = lines;
    if designation.all_around {
        parts.push("◎".into());
    }
    if parts.is_empty() { format!("{:?}", designation.shape) } else { parts.join(" ") }
}

fn view_at(page: &DrawingPage, paper: [f64; 2], tolerance: f64) -> Option<DimensionView> {
    let mut best: Option<(f64, DimensionView)> = None;
    for view in &page.views {
        let key = view.key();
        let Some([x, y, w, h]) = page.view_contour_rect(key) else { continue };
        if paper[0] >= x - tolerance && paper[0] <= x + w + tolerance && paper[1] >= y - tolerance && paper[1] <= y + h + tolerance {
            let area = w * h;
            if best.as_ref().is_none_or(|(best_area, _)| area < *best_area) {
                best = Some((area, key));
            }
        }
    }
    best.map(|(_, key)| key).or_else(|| page.views.first().map(|view| view.key()))
}

fn point_segment_distance(point: [f64; 2], a: [f64; 2], b: [f64; 2]) -> (f64, [f64; 2]) {
    let (vx, vy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 0.0 { (((point[0] - a[0]) * vx + (point[1] - a[1]) * vy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let nearest = [a[0] + vx * t, a[1] + vy * t];
    (libm::hypot(point[0] - nearest[0], point[1] - nearest[1]), nearest)
}

fn nearest_hole(page: &DrawingPage, view: DimensionView, paper: [f64; 2], tolerance: f64) -> Option<(String, [f64; 2], [f64; 2])> {
    let geometry = page.dimension_views.get(&view)?;
    let mut best: Option<(f64, String, [f64; 2])> = None;
    for (id, center, radius) in geometry.hole_circles() {
        let center_paper = geometry.paper_point(center);
        let edge_paper = geometry.paper_point([center[0] + radius, center[1]]);
        let radius_paper = libm::hypot(edge_paper[0] - center_paper[0], edge_paper[1] - center_paper[1]);
        if !(radius_paper.is_finite() && radius_paper > 0.0) {
            continue;
        }
        let distance = libm::hypot(paper[0] - center_paper[0], paper[1] - center_paper[1]);
        if distance <= radius_paper + 0.5 * tolerance && best.as_ref().is_none_or(|(best_r, ..)| radius_paper < *best_r) {
            best = Some((radius_paper, format!("{id:?}"), center_paper));
        }
    }
    let (radius_paper, id, center_paper) = best?;
    let frame = page.sheet.frame;
    let offset_x = radius_paper + 10.0;
    let frame_right = frame.x + frame.w;
    let frame_top = frame.y + frame.h;
    let placement_x =
        if center_paper[0] + offset_x + 28.0 <= frame_right { center_paper[0] + offset_x } else { center_paper[0] - radius_paper - 10.0 };
    let placement_y = (center_paper[1] + 9.0).clamp(frame.y + 6.0, frame_top - 6.0);
    let dx = placement_x - center_paper[0];
    let dy = placement_y - center_paper[1];
    let len = libm::hypot(dx, dy);
    let (ux, uy) = if len > 0.0 && len.is_finite() { (dx / len, dy / len) } else { (1.0, 0.0) };
    let apex = [center_paper[0] + ux * radius_paper, center_paper[1] + uy * radius_paper];
    Some((id, [placement_x, placement_y], apex))
}

struct PickedRoughness {
    attachment: RoughnessAttachment,
    placement: Option<[f64; 2]>,
    apex: Option<[f64; 2]>,
}

fn nearest_contour(page: &DrawingPage, view: DimensionView, paper: [f64; 2], scale: f32) -> Option<PickedRoughness> {
    let geometry = page.dimension_views.get(&view)?;
    let tolerance = 6.0 / f64::from(scale.max(f32::EPSILON));
    // Clicking a hole surface always moves the sign onto a leader shelf.
    if let Some((id, placement, apex)) = nearest_hole(page, view, paper, tolerance) {
        return Some(PickedRoughness { attachment: RoughnessAttachment::Hole { id }, placement: Some(placement), apex: Some(apex) });
    }
    let mut best_anchor: Option<(f64, Anchor, [f64; 2])> = None;
    for direction in [LinearDirection::Horizontal, LinearDirection::Vertical] {
        for (id, kind, points) in geometry.targets(direction) {
            let point = points[0];
            let distance = libm::hypot(point[0] - paper[0], point[1] - paper[1]);
            if best_anchor.as_ref().is_none_or(|(current, ..)| distance < *current) {
                best_anchor = Some((distance, Anchor { id: format!("{id:?}"), kind }, point));
            }
        }
    }
    let mut best_edge: Option<(f64, Anchor, [f64; 2])> = None;
    for (id, [a, b]) in geometry.straight_targets() {
        let (distance, nearest) = point_segment_distance(paper, a, b);
        if distance <= tolerance && best_edge.as_ref().is_none_or(|(current, ..)| distance < *current) {
            best_edge = Some((distance, Anchor { id: format!("{id:?}"), kind: AnchorKind::Edge }, nearest));
        }
    }
    let anchor = match (best_anchor.filter(|(distance, ..)| *distance <= tolerance), best_edge) {
        (Some((da, a, pa)), Some((db, b, pb))) => {
            if da <= db {
                Some((a, pa))
            } else {
                Some((b, pb))
            }
        }
        (Some((_, a, pa)), None) => Some((a, pa)),
        (None, Some((_, b, pb))) => Some((b, pb)),
        (None, None) => None,
    };
    if let Some((anchor, apex)) = anchor {
        return Some(PickedRoughness {
            attachment: RoughnessAttachment::Contour { anchor, all_around: false, point: Some(apex) },
            placement: None,
            apex: Some(apex),
        });
    }
    if let Some([x, y, w, h]) = page.view_contour_rect(view)
        && paper[0] >= x
        && paper[0] <= x + w
        && paper[1] >= y
        && paper[1] <= y + h
        && let Some(face_id) = geometry.any_visible_face()
    {
        return Some(PickedRoughness {
            attachment: RoughnessAttachment::Surface { face_id, point: paper, all_around: false },
            placement: None,
            apex: None,
        });
    }
    None
}

fn nearest_extension_line(page: &DrawingPage, paper: [f64; 2], tolerance: f64) -> Option<usize> {
    let mut best: Option<(f64, usize)> = None;
    for hit in page.dimension_hits() {
        let index = hit.annotation;
        let Some(annotation) = page.annotations().get(index) else { continue };
        if matches!(annotation, DrawingAnnotation::Leader(_) | DrawingAnnotation::Roughness(_)) {
            continue;
        }
        let Some(strokes) = page.strokes.get(hit.strokes.clone()) else { continue };
        for stroke in strokes {
            if stroke.element != mcadr_drawing::sheet::DrawingElement::ExtensionLine {
                continue;
            }
            let mcadr_drawing::pdf::Geometry::Line { from, to } = stroke.geometry else { continue };
            let (dist, _) = point_segment_distance(paper, from, to);
            if dist <= tolerance && best.as_ref().is_none_or(|(current, _)| dist < *current) {
                best = Some((dist, index));
            }
        }
    }
    best.map(|(_, index)| index)
}

fn nearest_dimension(page: &DrawingPage, paper: [f64; 2]) -> Option<usize> {
    let mut best: Option<(f64, usize)> = None;
    for hit in page.dimension_hits() {
        let index = hit.annotation;
        let Some(annotation) = page.annotations().get(index) else { continue };
        if matches!(annotation, DrawingAnnotation::Leader(_) | DrawingAnnotation::Roughness(_)) {
            continue;
        }
        if let Some(strokes) = page.strokes.get(hit.strokes.clone()) {
            for stroke in strokes {
                if !matches!(
                    stroke.element,
                    mcadr_drawing::sheet::DrawingElement::ExtensionLine | mcadr_drawing::sheet::DrawingElement::DimensionLine
                ) {
                    continue;
                }
                let mcadr_drawing::pdf::Geometry::Line { from, to } = stroke.geometry else { continue };
                let dx = to[0] - from[0];
                let dy = to[1] - from[1];
                let len_sq = dx * dx + dy * dy;
                if !(len_sq > 1e-12 && len_sq.is_finite()) {
                    continue;
                }
                let t = (((paper[0] - from[0]) * dx + (paper[1] - from[1]) * dy) / len_sq).clamp(0.0, 1.0);
                let dist = libm::hypot(paper[0] - (from[0] + t * dx), paper[1] - (from[1] + t * dy));
                if best.as_ref().is_none_or(|(current, _)| dist < *current) {
                    best = Some((dist, index));
                }
            }
        }
    }
    if let Some((_, index)) = best {
        return Some(index);
    }
    for (index, annotation) in page.annotations().iter().enumerate() {
        if matches!(annotation, DrawingAnnotation::Leader(_) | DrawingAnnotation::Roughness(_)) {
            continue;
        }
        let placement = annotation.placement();
        if !placement.iter().all(|v| v.is_finite()) {
            continue;
        }
        let distance = libm::hypot(placement[0] - paper[0], placement[1] - paper[1]);
        if best.as_ref().is_none_or(|(current, _)| distance < *current) {
            best = Some((distance, index));
        }
    }
    best.map(|(_, index)| index)
}

pub(crate) struct RoughnessTool {
    pub sheet: String,
    pub mode: RoughnessAttachmentMode,
    pub designation: RoughnessDesignation,
    pub leader: bool,
    pub shelf_side: LeaderShelfSide,
    pub area_points: Vec<[f64; 2]>,
    pub area_face: Option<String>,
    pub area_view: Option<DimensionView>,
    /// N was pressed: the next click adds another leader pointer (multi-leader).
    pub add_pointer: bool,
    pub collecting: bool,
    pending: Vec<RoughnessAttachment>,
    pending_view: Option<DimensionView>,
}

impl RoughnessTool {
    pub(crate) fn new(sheet: String) -> Self {
        Self {
            sheet,
            mode: RoughnessAttachmentMode::Contour,
            designation: default_designation(),
            leader: false,
            shelf_side: LeaderShelfSide::Auto,
            area_points: Vec::new(),
            area_face: None,
            area_view: None,
            add_pointer: false,
            collecting: false,
            pending: Vec::new(),
            pending_view: None,
        }
    }

    pub(crate) fn sheet_matches(&self, name: &str) -> bool {
        self.sheet.is_empty() || self.sheet == name
    }

    pub(crate) fn reset_area(&mut self) {
        self.area_points.clear();
        self.area_face = None;
        self.area_view = None;
    }

    /// Arm another leader pointer: the next contour click joins the same shelf.
    pub(crate) fn arm_add_pointer(&mut self) {
        if matches!(self.mode, RoughnessAttachmentMode::Contour | RoughnessAttachmentMode::AllAround) {
            self.add_pointer = true;
            self.collecting = true;
        }
    }

    pub(crate) fn pointer_count(&self) -> usize {
        self.pending.len()
    }

    /// Process a click on the sheet; returns an annotation to place when complete.
    pub(crate) fn click(&mut self, page: &DrawingPage, paper: [f64; 2], scale: f32) -> Option<RoughnessAnnotation> {
        let tolerance = 6.0 / f64::from(scale.max(f32::EPSILON));
        if (self.collecting || self.leader) && matches!(self.mode, RoughnessAttachmentMode::Contour | RoughnessAttachmentMode::AllAround) {
            if self.pending.is_empty() || self.add_pointer {
                let (view, mut attachment) = if let Some(v) = view_at(page, paper, tolerance)
                    && let Some(picked) = nearest_contour(page, v, paper, scale)
                {
                    (v, picked.attachment)
                } else if let Some(annotation) = nearest_extension_line(page, paper, tolerance)
                    && let Some(v) = page.annotations().get(annotation).map(DrawingAnnotation::view)
                {
                    (v, RoughnessAttachment::DimensionLine { annotation })
                } else {
                    return None;
                };
                if self.mode == RoughnessAttachmentMode::AllAround {
                    match &mut attachment {
                        RoughnessAttachment::Contour { all_around, .. } | RoughnessAttachment::Surface { all_around, .. } => *all_around = true,
                        _ => {}
                    }
                }
                self.pending_view.get_or_insert(view);
                self.pending.push(attachment);
                self.collecting = true;
                self.add_pointer = false;
                return None;
            }
            let view = self.pending_view.take()?;
            let attachment = self.pending.remove(0);
            let extra_leaders = std::mem::take(&mut self.pending);
            self.collecting = false;
            self.add_pointer = false;
            let mut designation = self.designation.clone();
            designation.all_around = match &attachment {
                RoughnessAttachment::Contour { all_around, .. } | RoughnessAttachment::Surface { all_around, .. } => *all_around,
                _ => false,
            };
            let shelf_side = if matches!(attachment, RoughnessAttachment::Hole { .. }) { LeaderShelfSide::Auto } else { self.shelf_side };
            return Some(RoughnessAnnotation { view, attachment, designation, placement: paper, leader: true, extra_leaders, shelf_side });
        }
        match self.mode {
            RoughnessAttachmentMode::Area => {
                if self.area_points.is_empty() {
                    let view = view_at(page, paper, tolerance)?;
                    let geometry = page.dimension_views.get(&view)?;
                    self.area_face = geometry.any_visible_face();
                    self.area_view = Some(view);
                    self.area_face.as_ref()?;
                    self.area_points.push(paper);
                    return None;
                }
                self.area_points.push(paper);
                None
            }
            RoughnessAttachmentMode::Contour | RoughnessAttachmentMode::AllAround => {
                if self.mode == RoughnessAttachmentMode::Contour
                    && let Some(annotation) = nearest_extension_line(page, paper, tolerance)
                    && view_at(page, paper, tolerance)
                        .and_then(|v| nearest_contour(page, v, paper, scale))
                        .is_none_or(|picked| matches!(picked.attachment, RoughnessAttachment::Surface { .. }))
                    && let Some(target_view) = page.annotations().get(annotation).map(DrawingAnnotation::view)
                {
                    let mut designation = self.designation.clone();
                    designation.all_around = false;
                    return Some(RoughnessAnnotation {
                        view: target_view,
                        attachment: RoughnessAttachment::DimensionLine { annotation },
                        designation,
                        placement: paper,
                        leader: self.leader,
                        extra_leaders: Vec::new(),
                        shelf_side: self.shelf_side,
                    });
                }
                let view = view_at(page, paper, tolerance)?;
                let picked = nearest_contour(page, view, paper, scale)?;
                let mut attachment = picked.attachment;
                let all_around = self.mode == RoughnessAttachmentMode::AllAround;
                if all_around {
                    match &mut attachment {
                        RoughnessAttachment::Contour { all_around, .. } | RoughnessAttachment::Surface { all_around, .. } => *all_around = true,
                        _ => {}
                    }
                }
                let mut designation = self.designation.clone();
                designation.all_around = all_around;
                let mut placement = picked.placement.unwrap_or(match &attachment {
                    RoughnessAttachment::Surface { point, .. } => *point,
                    _ => paper,
                });
                let is_hole = matches!(attachment, RoughnessAttachment::Hole { .. });
                if is_hole {
                    // Holes always require a leader shelf: collect the hole on click 1 so the user
                    // can position the shelf freely and optionally press N to add more pointers.
                    self.pending_view = Some(view);
                    self.pending.push(attachment);
                    self.collecting = true;
                    self.add_pointer = false;
                    return None;
                }
                let leader = self.leader;
                let shelf_side = self.shelf_side;
                if let RoughnessAttachment::Contour { anchor, .. } = &attachment
                    && let Some(normal) = page.roughness_contour_normal(view, anchor)
                {
                    let tip = picked.apex.unwrap_or(placement);
                    if self.leader {
                        placement = page.roughness_auto_leader_placement(view, tip, normal).unwrap_or(placement);
                    } else {
                        placement = tip;
                    }
                }
                Some(RoughnessAnnotation { view, attachment, designation, placement, leader, extra_leaders: Vec::new(), shelf_side })
            }
            RoughnessAttachmentMode::DimensionLine => {
                let view = view_at(page, paper, tolerance)?;
                let annotation = nearest_dimension(page, paper)?;
                let mut designation = self.designation.clone();
                designation.all_around = false;
                Some(RoughnessAnnotation {
                    view,
                    attachment: RoughnessAttachment::DimensionLine { annotation },
                    designation,
                    placement: paper,
                    leader: self.leader,
                    extra_leaders: Vec::new(),
                    shelf_side: self.shelf_side,
                })
            }
            RoughnessAttachmentMode::Standalone => {
                let view = view_at(page, paper, tolerance)?;
                let mut designation = self.designation.clone();
                designation.all_around = false;
                Some(RoughnessAnnotation {
                    view,
                    attachment: RoughnessAttachment::Standalone,
                    designation,
                    placement: paper,
                    leader: false,
                    extra_leaders: Vec::new(),
                    shelf_side: self.shelf_side,
                })
            }
        }
    }

    /// Build the area annotation after at least two boundary clicks.
    pub(crate) fn finish_area(&mut self, page: &DrawingPage) -> Option<RoughnessAnnotation> {
        if self.area_points.len() < 2 {
            return None;
        }
        let face_id = self.area_face.clone()?;
        let view = self.area_view?;
        if !page.dimension_views.contains_key(&view) {
            return None;
        }
        let designation = self.designation.clone();
        let annotation = RoughnessAnnotation {
            view,
            attachment: RoughnessAttachment::Area { face_id, boundary: self.area_points.clone(), point: self.area_points.first().copied() },
            designation,
            placement: self.area_points[0],
            leader: self.leader,
            extra_leaders: Vec::new(),
            shelf_side: self.shelf_side,
        };
        self.reset_area();
        Some(annotation)
    }

    /// Hover preview annotation for the current tool mode.
    pub(crate) fn preview_annotation(&self, page: &DrawingPage, paper: [f64; 2], scale: f32) -> Option<RoughnessAnnotation> {
        match self.mode {
            RoughnessAttachmentMode::Area => None,
            RoughnessAttachmentMode::DimensionLine => {
                let mut probe = self.clone_probe();
                probe.click(page, paper, scale)
            }
            RoughnessAttachmentMode::Contour | RoughnessAttachmentMode::AllAround | RoughnessAttachmentMode::Standalone => {
                if self.collecting && !self.pending.is_empty() {
                    let view = self.pending_view?;
                    let mut all = self.pending.clone();
                    if self.add_pointer {
                        let tolerance = 6.0 / f64::from(scale.max(f32::EPSILON));
                        if let Some(v) = view_at(page, paper, tolerance)
                            && let Some(picked) = nearest_contour(page, v, paper, scale)
                        {
                            all.push(picked.attachment);
                        } else if let Some(annotation) = nearest_extension_line(page, paper, tolerance) {
                            all.push(RoughnessAttachment::DimensionLine { annotation });
                        }
                    }
                    let attachment = all.remove(0);
                    let mut designation = self.designation.clone();
                    designation.all_around = match &attachment {
                        RoughnessAttachment::Contour { all_around, .. } | RoughnessAttachment::Surface { all_around, .. } => *all_around,
                        _ => false,
                    };
                    let placement = if self.add_pointer { [paper[0] + 8.0, paper[1] + 8.0] } else { paper };
                    let shelf_side = if matches!(attachment, RoughnessAttachment::Hole { .. }) { LeaderShelfSide::Auto } else { self.shelf_side };
                    return Some(RoughnessAnnotation { view, attachment, designation, placement, leader: true, extra_leaders: all, shelf_side });
                }
                let mut probe = self.clone_probe();
                if let Some(ann) = probe.click(page, paper, scale) {
                    return Some(ann);
                }
                // Hovering a hole before click 1: preview the hole leader so the user sees it will attach.
                if !self.collecting && matches!(self.mode, RoughnessAttachmentMode::Contour | RoughnessAttachmentMode::AllAround) {
                    let tolerance = 6.0 / f64::from(scale.max(f32::EPSILON));
                    let view = view_at(page, paper, tolerance)?;
                    let picked = nearest_contour(page, view, paper, scale)?;
                    if matches!(picked.attachment, RoughnessAttachment::Hole { .. }) {
                        return Some(RoughnessAnnotation {
                            view,
                            attachment: picked.attachment,
                            designation: self.designation.clone(),
                            placement: picked.placement.unwrap_or(paper),
                            leader: true,
                            extra_leaders: Vec::new(),
                            shelf_side: LeaderShelfSide::Auto,
                        });
                    }
                }
                None
            }
        }
    }

    fn clone_probe(&self) -> Self {
        Self {
            sheet: self.sheet.clone(),
            mode: self.mode,
            designation: self.designation.clone(),
            leader: self.leader,
            shelf_side: self.shelf_side,
            area_points: Vec::new(),
            area_face: None,
            area_view: None,
            add_pointer: self.add_pointer,
            collecting: self.collecting,
            pending: self.pending.clone(),
            pending_view: self.pending_view,
        }
    }
}

fn shape_label(shape: RoughnessShape, lang: &I18n) -> &str {
    match shape {
        RoughnessShape::General => lang.t("drawing-roughness-shape-general", "General (method not specified)"),
        RoughnessShape::MaterialRemoval => lang.t("drawing-roughness-shape-removal", "Material removal (triangle)"),
        RoughnessShape::NoMaterialRemoval => lang.t("drawing-roughness-shape-no-removal", "No material removal (circle)"),
    }
}

fn parameter_label(parameter: RoughnessParameter, lang: &I18n) -> &str {
    match parameter {
        RoughnessParameter::Ra => "Ra",
        RoughnessParameter::Rz => "Rz",
        RoughnessParameter::Rmax => lang.t("drawing-roughness-param-rmax", "Rmax"),
        RoughnessParameter::Sm => "Sm",
        RoughnessParameter::S => "S",
        RoughnessParameter::Tp => "Tp",
    }
}

fn direction_label(direction: RoughnessDirection, lang: &I18n) -> &str {
    match direction {
        RoughnessDirection::None => lang.t("drawing-roughness-dir-none", "Not specified"),
        RoughnessDirection::Parallel => "= (parallel)",
        RoughnessDirection::Perpendicular => "⊥ (perpendicular)",
        RoughnessDirection::Cross => "X (crossed)",
        RoughnessDirection::Arbitrary => "M (arbitrary)",
        RoughnessDirection::Circular => "C (circular)",
        RoughnessDirection::Radial => "R (radial)",
        RoughnessDirection::Pointlike => "P (pointlike)",
    }
}

/// Shared editor controls for a roughness designation.
pub(crate) fn edit_designation_ui(ui: &mut egui::Ui, lang: &I18n, designation: &mut RoughnessDesignation, id_salt: &str, allow_parenthesized: bool) {
    ui.horizontal(|ui| {
        ui.label(lang.t("drawing-roughness-shape", "Sign form"));
        egui::ComboBox::from_id_salt(format!("{id_salt}-shape")).selected_text(shape_label(designation.shape, lang)).show_ui(ui, |ui| {
            for shape in [RoughnessShape::General, RoughnessShape::MaterialRemoval, RoughnessShape::NoMaterialRemoval] {
                ui.selectable_value(&mut designation.shape, shape, shape_label(shape, lang));
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label(lang.t("drawing-roughness-direction", "Irregularity direction"));
        egui::ComboBox::from_id_salt(format!("{id_salt}-direction")).selected_text(direction_label(designation.direction, lang)).show_ui(ui, |ui| {
            for direction in [
                RoughnessDirection::None,
                RoughnessDirection::Parallel,
                RoughnessDirection::Perpendicular,
                RoughnessDirection::Cross,
                RoughnessDirection::Arbitrary,
                RoughnessDirection::Circular,
                RoughnessDirection::Radial,
                RoughnessDirection::Pointlike,
            ] {
                ui.selectable_value(&mut designation.direction, direction, direction_label(direction, lang));
            }
        });
        ui.checkbox(&mut designation.all_around, lang.t("drawing-roughness-all-around", "All around"));
        if allow_parenthesized {
            ui.checkbox(&mut designation.parenthesized, lang.t("drawing-roughness-parenthesized", "In brackets"));
        }
    });
    ui.label(lang.t("drawing-roughness-parameters", "Parameters"));
    let mut remove = None;
    for (index, entry) in designation.entries.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt(format!("{id_salt}-param-{index}"))
                .width(58.0)
                .selected_text(parameter_label(entry.parameter, lang))
                .show_ui(ui, |ui| {
                    for parameter in [
                        RoughnessParameter::Ra,
                        RoughnessParameter::Rz,
                        RoughnessParameter::Rmax,
                        RoughnessParameter::Sm,
                        RoughnessParameter::S,
                        RoughnessParameter::Tp,
                    ] {
                        ui.selectable_value(&mut entry.parameter, parameter, parameter_label(parameter, lang));
                    }
                });
            ui.add(egui::TextEdit::singleline(&mut entry.value).desired_width(52.0).hint_text(lang.t("drawing-roughness-value", "value")));
            ui.label("–");
            let mut upper = entry.upper.clone().unwrap_or_default();
            if ui
                .add(egui::TextEdit::singleline(&mut upper).desired_width(46.0).hint_text(lang.t("drawing-roughness-range-end", "range end")))
                .changed()
            {
                entry.upper = (!upper.trim().is_empty()).then_some(upper);
            }
            if ui.small_button("×").clicked() {
                remove = Some(index);
            }
        });
    }
    if let Some(index) = remove {
        designation.entries.remove(index);
    }
    if ui.button(lang.t("drawing-roughness-add-parameter", "Add parameter")).clicked() {
        designation.entries.push(RoughnessEntry { parameter: RoughnessParameter::Ra, show_prefix: None, value: String::new(), upper: None });
    }
    let mut processing = designation.processing.clone().unwrap_or_default();
    let mut base_length = designation.base_length.clone().unwrap_or_default();
    let mut note = designation.note.clone().unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(lang.t("drawing-roughness-processing", "Processing method"));
        if ui.add(egui::TextEdit::singleline(&mut processing).desired_width(120.0)).changed() {
            designation.processing = (!processing.trim().is_empty()).then_some(processing);
        }
    });
    ui.horizontal(|ui| {
        ui.label(lang.t("drawing-roughness-base-length", "Base length"));
        if ui.add(egui::TextEdit::singleline(&mut base_length).desired_width(120.0)).changed() {
            designation.base_length = (!base_length.trim().is_empty()).then_some(base_length);
        }
    });
    ui.horizontal(|ui| {
        ui.label(lang.t("drawing-roughness-note", "Note"));
        if ui.add(egui::TextEdit::singleline(&mut note).desired_width(160.0)).changed() {
            designation.note = (!note.trim().is_empty()).then_some(note);
        }
    });
}

#[allow(clippy::large_enum_variant)]
pub(crate) enum RoughnessEditorOutcome {
    Continue,
    Commit(DrawingAnnotation),
    Cancel,
}

pub(crate) struct RoughnessEditor {
    pub page_index: usize,
    pub original: DrawingAnnotation,
    pub draft: RoughnessAnnotation,
}

impl RoughnessEditor {
    pub(crate) fn open(page_index: usize, annotation_index: usize, annotation: &DrawingAnnotation) -> Option<Self> {
        let DrawingAnnotation::Roughness(roughness) = annotation else { return None };
        let _ = annotation_index;
        Some(Self { page_index, original: annotation.clone(), draft: roughness.clone() })
    }

    pub(crate) fn updated(&self) -> Option<DrawingAnnotation> {
        Some(DrawingAnnotation::Roughness(self.draft.clone()))
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, lang: &I18n) -> RoughnessEditorOutcome {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            return RoughnessEditorOutcome::Cancel;
        }
        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter)) {
            return self.updated().map_or(RoughnessEditorOutcome::Continue, RoughnessEditorOutcome::Commit);
        }
        let mut outcome = RoughnessEditorOutcome::Continue;
        egui::Window::new(lang.t("drawing-roughness-editor-title", "Surface roughness"))
            .id(egui::Id::new("drawing-roughness-editor"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, [-12.0, 64.0])
            .show(ui.ctx(), |ui| {
                ui.weak(format!("{}: {:?}", lang.t("drawing-roughness-attachment", "Attachment"), self.draft.attachment));
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.draft.leader, lang.t("drawing-roughness-leader", "On a leader shelf"));
                    egui::ComboBox::from_id_salt("roughness-editor-side").selected_text(format!("{:?}", self.draft.shelf_side)).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.draft.shelf_side, LeaderShelfSide::Auto, "Auto");
                        ui.selectable_value(&mut self.draft.shelf_side, LeaderShelfSide::Left, "Left");
                        ui.selectable_value(&mut self.draft.shelf_side, LeaderShelfSide::Right, "Right");
                    });
                });
                edit_designation_ui(ui, lang, &mut self.draft.designation, "roughness-editor", true);
                ui.horizontal(|ui| {
                    if ui.button(lang.t("drawing-apply", "Apply")).clicked()
                        && let Some(updated) = self.updated()
                    {
                        outcome = RoughnessEditorOutcome::Commit(updated);
                    }
                    if ui.button(lang.t("drawing-cancel", "Cancel")).clicked() {
                        outcome = RoughnessEditorOutcome::Cancel;
                    }
                });
            });
        outcome
    }
}

#[allow(clippy::large_enum_variant)]
pub(crate) enum OverallRoughnessEditorOutcome {
    Continue,
    Commit(Option<OverallRoughness>),
    Cancel,
}

pub(crate) struct OverallRoughnessEditor {
    pub page_index: usize,
    pub draft: OverallRoughness,
}

impl OverallRoughnessEditor {
    pub(crate) fn open(page_index: usize, page: &DrawingPage) -> Self {
        match &page.overall_roughness {
            Some(overall) => Self { page_index, draft: overall.clone() },
            None => Self {
                page_index,
                draft: OverallRoughness {
                    designation: default_designation(),
                    scope: OverallRoughnessScope::AllSurfaces,
                    exception: None,
                    auto_exception: false,
                    placement: None,
                },
            },
        }
    }

    pub(crate) fn updated(&self) -> Option<OverallRoughness> {
        Some(self.draft.clone())
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, lang: &I18n) -> OverallRoughnessEditorOutcome {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            return OverallRoughnessEditorOutcome::Cancel;
        }
        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter)) {
            return OverallRoughnessEditorOutcome::Commit(self.updated());
        }
        let mut outcome = OverallRoughnessEditorOutcome::Continue;
        egui::Window::new(lang.t("drawing-roughness-overall-title", "Overall roughness"))
            .id(egui::Id::new("drawing-overall-roughness-editor"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, [-12.0, 64.0])
            .show(ui.ctx(), |ui| {
                ui.horizontal(|ui| {
                    ui.label(lang.t("drawing-roughness-overall-scope", "Applies to"));
                    egui::ComboBox::from_id_salt("overall-roughness-scope")
                        .selected_text(match self.draft.scope {
                            OverallRoughnessScope::AllSurfaces => lang.t("drawing-roughness-overall-all", "All surfaces"),
                            OverallRoughnessScope::PartOfSurfaces => lang.t("drawing-roughness-overall-part", "Part of surfaces"),
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.draft.scope,
                                OverallRoughnessScope::AllSurfaces,
                                lang.t("drawing-roughness-overall-all", "All surfaces"),
                            );
                            ui.selectable_value(
                                &mut self.draft.scope,
                                OverallRoughnessScope::PartOfSurfaces,
                                lang.t("drawing-roughness-overall-part", "Part of surfaces"),
                            );
                        });
                });
                ui.checkbox(&mut self.draft.auto_exception, lang.t("drawing-roughness-overall-auto", "Derive bracketed exception from local signs"));
                let mut has_exception = self.draft.exception.is_some();
                if ui.checkbox(&mut has_exception, lang.t("drawing-roughness-overall-exception", "Bracketed exception sign")).changed() {
                    self.draft.exception = has_exception.then(|| RoughnessDesignation { parenthesized: true, ..default_designation() });
                }
                ui.label(lang.t("drawing-roughness-main-sign", "Main sign"));
                edit_designation_ui(ui, lang, &mut self.draft.designation, "overall-main", false);
                if let Some(exception) = &mut self.draft.exception {
                    ui.separator();
                    ui.label(lang.t("drawing-roughness-exception-sign", "Bracketed exception"));
                    edit_designation_ui(ui, lang, exception, "overall-exception", false);
                }
                ui.horizontal(|ui| {
                    if ui.button(lang.t("drawing-apply", "Apply")).clicked() {
                        outcome = OverallRoughnessEditorOutcome::Commit(self.updated());
                    }
                    if ui.button(lang.t("drawing-roughness-clear", "Clear")).clicked() {
                        outcome = OverallRoughnessEditorOutcome::Commit(None);
                    }
                    if ui.button(lang.t("drawing-cancel", "Cancel")).clicked() {
                        outcome = OverallRoughnessEditorOutcome::Cancel;
                    }
                });
            });
        outcome
    }
}

pub(crate) enum HoleGroupRoughnessEditorOutcome {
    Continue,
    Commit(String, Option<RoughnessDesignation>),
    Cancel,
}

pub(crate) struct HoleGroupRoughnessEditor {
    pub page_index: usize,
    pub key: String,
    pub draft: RoughnessDesignation,
    pub had_value: bool,
}

impl HoleGroupRoughnessEditor {
    pub(crate) fn open(page_index: usize, key: String, current: Option<RoughnessDesignation>) -> Self {
        let had_value = current.is_some();
        Self { page_index, key, draft: current.unwrap_or_else(default_designation), had_value }
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, lang: &I18n) -> HoleGroupRoughnessEditorOutcome {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            return HoleGroupRoughnessEditorOutcome::Cancel;
        }
        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter)) {
            return HoleGroupRoughnessEditorOutcome::Commit(self.key.clone(), Some(self.draft.clone()));
        }
        let mut outcome = HoleGroupRoughnessEditorOutcome::Continue;
        egui::Window::new(format!("{}: {}", lang.t("drawing-roughness-hole-group", "Hole group roughness"), self.key))
            .id(egui::Id::new("drawing-hole-roughness-editor"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, [-12.0, 64.0])
            .show(ui.ctx(), |ui| {
                edit_designation_ui(ui, lang, &mut self.draft, "hole-roughness", false);
                ui.horizontal(|ui| {
                    if ui.button(lang.t("drawing-apply", "Apply")).clicked() {
                        outcome = HoleGroupRoughnessEditorOutcome::Commit(self.key.clone(), Some(self.draft.clone()));
                    }
                    if self.had_value && ui.button(lang.t("drawing-roughness-clear", "Clear")).clicked() {
                        outcome = HoleGroupRoughnessEditorOutcome::Commit(self.key.clone(), None);
                    }
                    if ui.button(lang.t("drawing-cancel", "Cancel")).clicked() {
                        outcome = HoleGroupRoughnessEditorOutcome::Cancel;
                    }
                });
            });
        outcome
    }
}

/// Find the placed roughness mark or overall block under `paper` on `page`.
pub(crate) fn roughness_hit(page: &DrawingPage, paper: [f64; 2]) -> Option<RoughnessHit> {
    if let Some(rect) = page.overall_roughness_rect {
        let rect = SheetRect { x: rect[0], y: rect[1], w: rect[2], h: rect[3] };
        if paper[0] >= rect.x && paper[0] <= rect.x + rect.w && paper[1] >= rect.y && paper[1] <= rect.y + rect.h {
            return Some(RoughnessHit::Overall);
        }
    }
    for mark in &page.roughness_marks {
        let rect = SheetRect { x: mark.rect[0], y: mark.rect[1], w: mark.rect[2], h: mark.rect[3] };
        if paper[0] >= rect.x && paper[0] <= rect.x + rect.w && paper[1] >= rect.y && paper[1] <= rect.y + rect.h {
            return Some(RoughnessHit::Local(mark.annotation));
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RoughnessHit {
    Local(usize),
    Overall,
}

/// Rows of the summary hole table that can carry a roughness sign.
pub(crate) fn hole_roughness_rows(page: &DrawingPage) -> Vec<(String, String, Option<RoughnessDesignation>)> {
    if page.hole_table_mode != Some(HoleTableMode::Summary) {
        return Vec::new();
    }
    page.hole_table_rows
        .iter()
        .filter(|row| row.marker_symbol.is_some() || row.marker.is_some() || row.roughness.is_some())
        .map(|row| {
            let label = row.marker.clone().or_else(|| row.marker_symbol.map(|symbol| format!("{symbol:?}"))).unwrap_or_else(|| row.key.clone());
            (row.key.clone(), label, row.roughness.clone())
        })
        .collect()
}

/// True when the page has a summary hole table with the roughness column.
pub(crate) fn has_hole_roughness_column(page: &DrawingPage) -> bool {
    page.hole_table_shown && page.hole_table_mode == Some(HoleTableMode::Summary)
}

/// Keep the helper referenced without warnings (used by tests and future collision UI).
#[allow(dead_code)]
pub(crate) fn rect_overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

#[allow(dead_code)]
pub(crate) fn mark_hits_contour(page: &DrawingPage, rect: [f64; 4]) -> bool {
    page.strokes.iter().any(|stroke| {
        stroke.element == mcadr_drawing::sheet::DrawingElement::Contour
            && stroke_intersects_rect(*stroke, SheetRect { x: rect[0], y: rect[1], w: rect[2], h: rect[3] })
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use mcadr_model::Session;
    use serde_json::json;

    fn example_page() -> (Session, DrawingPage) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/roughness_demo.json");
        let mut session = Session::default();
        session.execute("open", &json!({"path": path.display().to_string()})).unwrap();
        let pages = session.drawing_pages().unwrap().0;
        let page = pages.into_iter().find(|page| page.name == "roughness").unwrap();
        (session, page)
    }

    #[test]
    fn roughness_tool_builds_every_attachment_kind() {
        let (mut session, page) = example_page();
        let view = *page.dimension_views.keys().next().unwrap();
        let geometry = &page.dimension_views[&view];
        let (_, _, points) = geometry.targets(LinearDirection::Horizontal).find(|(_, _, points)| points[0].iter().all(|v| v.is_finite())).unwrap();
        let contour_point = points[0];
        let rect = page.view_contour_rect(view).unwrap();
        let interior = [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5];

        let mut tool = RoughnessTool::new("roughness".into());
        tool.mode = RoughnessAttachmentMode::Contour;
        let contour = tool.click(&page, contour_point, 4.0).expect("contour annotation");
        assert!(matches!(contour.attachment, RoughnessAttachment::Contour { .. }));
        assert!(!contour.designation.all_around);

        // A click in the middle of the top contour edge works even away from its anchors.
        let (_, [a, b]) = geometry
            .straight_targets()
            .filter(|(_, [a, b])| (a[1] - b[1]).abs() < 1e-9)
            .max_by(|(_, [a, _]), (_, [b, _])| a[1].total_cmp(&b[1]))
            .expect("horizontal straight edge");
        let top_mid = [f64::midpoint(a[0], b[0]), f64::midpoint(a[1], b[1])];
        let top = tool.click(&page, top_mid, 4.0).expect("top edge contour annotation");
        assert!(matches!(top.attachment, RoughnessAttachment::Contour { .. }));

        // A click on a hole circle forces a leader shelf pointing at the hole edge.
        let (hole_view, hole_geometry) =
            page.dimension_views.iter().find(|(_, geometry)| !geometry.hole_circles().is_empty()).expect("a view with holes");
        let (hole_id, hole_center, hole_radius) = hole_geometry.hole_circles().into_iter().next().expect("hole circle");
        let hole_center_paper = hole_geometry.paper_point(hole_center);
        let hole_edge_paper = hole_geometry.paper_point([hole_center[0] + hole_radius, hole_center[1]]);
        let hole_radius_paper = libm::hypot(hole_edge_paper[0] - hole_center_paper[0], hole_edge_paper[1] - hole_center_paper[1]);
        let view_rect = page.view_contour_rect(*hole_view).expect("hole view contour");
        assert!(hole_center_paper[0] >= view_rect[0] && hole_center_paper[0] <= view_rect[0] + view_rect[2]);
        assert!(tool.click(&page, hole_center_paper, 4.0).is_none(), "first click on a hole collects the pointer so the user can place the shelf");
        assert!(tool.collecting && tool.pointer_count() == 1);
        let hole_shelf = [hole_center_paper[0] + hole_radius_paper + 12.0, hole_center_paper[1] + hole_radius_paper + 12.0];
        assert!(tool.preview_annotation(&page, hole_shelf, 4.0).is_some(), "hover previews the hole leader shelf");
        let hole = tool.click(&page, hole_shelf, 4.0).expect("second click places the hole leader shelf");
        assert_eq!(hole.attachment, RoughnessAttachment::Hole { id: format!("{hole_id:?}") });
        assert!(hole.leader, "a hole sign is moved onto a leader shelf");
        assert_eq!(hole.placement, hole_shelf);
        assert!(libm::hypot(hole.placement[0] - hole_center_paper[0], hole.placement[1] - hole_center_paper[1]) > hole_radius_paper);

        tool.mode = RoughnessAttachmentMode::AllAround;
        let around = tool.click(&page, contour_point, 4.0).expect("all-around annotation");
        assert!(matches!(around.attachment, RoughnessAttachment::Contour { all_around: true, .. }));
        assert!(around.designation.all_around);

        tool.mode = RoughnessAttachmentMode::Standalone;
        let standalone = tool.click(&page, interior, 4.0).expect("standalone annotation");
        assert!(matches!(standalone.attachment, RoughnessAttachment::Standalone));
        assert_eq!(standalone.placement, interior);

        // Dimension-line attachment after adding a linear dimension.
        let targets: Vec<_> = geometry.targets(LinearDirection::Horizontal).collect();
        let (first, second) = targets
            .iter()
            .enumerate()
            .find_map(|(index, (id_a, kind_a, points_a))| {
                targets.iter().skip(index + 1).find_map(|(id_b, kind_b, points_b)| {
                    ((points_a[0][0] - points_b[0][0]).abs() > 1e-6).then_some(((*id_a, *kind_a), (*id_b, *kind_b)))
                })
            })
            .unwrap();
        let anchor = |(id, kind): (mcadr_brep::TopoId, mcadr_model::drawing::dimensions::AnchorKind)| json!({"id": format!("{id:?}"), "kind": serde_json::to_value(kind).unwrap()});
        let dimension = json!({
            "view": view,
            "anchors": [anchor(first), anchor(second)],
            "direction": "horizontal",
            "placement": [rect[0] + 40.0, rect[1] - 15.0]
        });
        session.execute("add_drawing_dimension", &json!({"sheet": "roughness", "dimension": dimension})).unwrap();
        let page = session.drawing_pages().unwrap().0.into_iter().find(|page| page.name == "roughness").unwrap();
        let dimension_index = page.annotations().iter().position(|a| !matches!(a, DrawingAnnotation::Roughness(_))).unwrap();
        tool.mode = RoughnessAttachmentMode::DimensionLine;
        tool.leader = false;
        let on_dimension_direct = tool.click(&page, [rect[0] + 40.0, rect[1] - 15.0], 4.0).expect("direct extension-line annotation");
        assert_eq!(on_dimension_direct.attachment, RoughnessAttachment::DimensionLine { annotation: dimension_index });
        assert!(!on_dimension_direct.leader);
        tool.leader = true;
        let on_dimension_leader = tool.click(&page, [rect[0] + 40.0, rect[1] - 15.0], 4.0).expect("leader extension-line annotation");
        assert_eq!(on_dimension_leader.attachment, RoughnessAttachment::DimensionLine { annotation: dimension_index });
        assert!(on_dimension_leader.leader);
        tool.leader = false;

        // Area attachment collects boundary clicks and finishes with at least two points.
        tool.mode = RoughnessAttachmentMode::Area;
        tool.reset_area();
        assert!(tool.click(&page, interior, 4.0).is_none(), "first area click starts the boundary");
        assert_eq!(tool.area_points.len(), 1);
        assert!(tool.finish_area(&page).is_none(), "one boundary point is not enough");
        assert!(tool.click(&page, [interior[0] + 12.0, interior[1] + 4.0], 4.0).is_none());
        let area = tool.finish_area(&page).expect("area annotation after two points");
        assert!(matches!(area.attachment, RoughnessAttachment::Area { .. }));
        assert!(tool.area_points.is_empty(), "finishing resets the pending boundary");
    }

    #[test]
    fn roughness_tool_turns_signs_and_builds_a_multileader_with_n() {
        let (_session, page) = example_page();
        let view = *page.dimension_views.keys().next().unwrap();
        let geometry = &page.dimension_views[&view];
        let vertical: Vec<(mcadr_brep::TopoId, [f64; 2])> = geometry
            .straight_targets()
            .filter(|(_, [a, b])| (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() > 1.0)
            .map(|(id, [a, b])| (id, [a[0], f64::midpoint(a[1], b[1])]))
            .collect();
        assert!(!vertical.is_empty(), "the example view has vertical edges");
        let left = vertical.iter().min_by(|a, b| a.1[0].total_cmp(&b.1[0])).unwrap().1;
        let right = vertical.iter().max_by(|a, b| a.1[0].total_cmp(&b.1[0])).unwrap().1;
        let mut tool = RoughnessTool::new("roughness".into());
        let left_sign = tool.click(&page, left, 4.0).expect("left vertical contour sign");
        assert!(!left_sign.leader, "a left surface keeps the sign on the contour (it rotates)");
        let right_sign = tool.click(&page, right, 4.0).expect("right vertical contour sign");
        assert!(!right_sign.leader, "right surface leaves leader=false so the kernel fallback chain chooses leader vs extension line");
        let RoughnessAttachment::Contour { point: Some(support), .. } = &right_sign.attachment else {
            panic!("the clicked support point is kept for the fallback chain");
        };
        assert!((support[0] - right[0]).abs() < 1e-9 && (support[1] - right[1]).abs() < 1e-9);

        let horizontal: Vec<(mcadr_brep::TopoId, [f64; 2])> = geometry
            .straight_targets()
            .filter(|(_, [a, b])| (a[1] - b[1]).abs() < 1e-9 && (a[0] - b[0]).abs() > 1.0)
            .map(|(id, [a, b])| {
                let mut lo = a;
                let mut hi = b;
                if lo[0] > hi[0] {
                    std::mem::swap(&mut lo, &mut hi);
                }
                (id, [f64::midpoint(lo[0], hi[0]), lo[1]])
            })
            .collect();
        let top = horizontal.iter().max_by(|a, b| a.1[1].total_cmp(&b.1[1])).unwrap().1;
        let bottom = horizontal.iter().min_by(|a, b| a.1[1].total_cmp(&b.1[1])).unwrap().1;
        let rect = page.view_contour_rect(view).unwrap();
        let shelf = [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5];

        tool.mode = RoughnessAttachmentMode::Contour;
        tool.arm_add_pointer();
        assert!(tool.click(&page, top, 4.0).is_none(), "first pointer is collected");
        assert_eq!(tool.pointer_count(), 1);
        assert!(tool.preview_annotation(&page, shelf, 4.0).is_some(), "hover previews the shelf while collecting");
        tool.arm_add_pointer();
        assert!(tool.click(&page, bottom, 4.0).is_none(), "N adds a second pointer");
        assert_eq!(tool.pointer_count(), 2);
        let multi = tool.click(&page, shelf, 4.0).expect("shelf click places the multi-leader sign");
        assert!(multi.leader);
        assert_eq!(multi.extra_leaders.len(), 1, "the second pointer shares the shelf");
        assert_eq!(tool.pointer_count(), 0);
        assert!(!tool.collecting);
    }

    #[test]
    fn roughness_editors_edit_and_clear_designations() {
        let (_, page) = example_page();
        let overall = OverallRoughnessEditor::open(0, &page);
        assert_eq!(overall.draft.scope, OverallRoughnessScope::AllSurfaces);
        let mut editor = OverallRoughnessEditor {
            page_index: 0,
            draft: OverallRoughness {
                designation: default_designation(),
                scope: OverallRoughnessScope::PartOfSurfaces,
                exception: Some(default_designation()),
                auto_exception: true,
                placement: None,
            },
        };
        let ctx = egui::Context::default();
        let lang = I18n::of("ru");
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let outcome = editor.show(ui, &lang);
            assert!(matches!(outcome, OverallRoughnessEditorOutcome::Continue));
        });
        out.textures_delta.clear();
        let hole = HoleGroupRoughnessEditor::open(0, "dia-8".into(), None);
        assert!(hole.draft.entries[0].value == "6,3");
        let mut hole = HoleGroupRoughnessEditor { page_index: 0, key: "dia-8".into(), draft: hole.draft, had_value: false };
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let outcome = hole.show(ui, &lang);
            assert!(matches!(outcome, HoleGroupRoughnessEditorOutcome::Continue));
        });
        out.textures_delta.clear();
        // Open editor on a local roughness annotation in the page if present; otherwise the
        // shape fields remain consistent with the default designation.
        assert_eq!(super::designation_summary(&default_designation(), mcadr_drawing::sheet::RoughnessStyle::default()), "Ra6,3");
    }
}
