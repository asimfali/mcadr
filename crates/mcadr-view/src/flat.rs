//! The flat pattern pane (D161): a blank drawn flat, as the turret press cuts it, moved and zoomed
//! by the mouse as a sketch is.

use mcadr_brep::TopoId;
use mcadr_ops::{Flat, FlatOrientation, FlatPiece};

use crate::canvas::Canvas;

/// What the pane looks at: the blank's point in the middle, pixels per millimetre, and the blank
/// it was fitted to (fitted again when another is shown).
pub struct FlatView {
    canvas: Canvas,
    fitted: Option<[u8; 32]>,
    /// The flat shown, by its feature, when there are several.
    pub chosen: Option<String>,
    /// Whether the orientation editor bar is expanded.
    pub orientation_open: bool,
    /// When true, clicking a straight edge or bend line on the blank captures it as `align_edge`.
    pub picking_align_edge: bool,
    /// Draw kernel-detected mirror symmetry axes on the blank preview.
    pub show_symmetry_axes: bool,
    /// Whether the bend order editor panel is expanded.
    pub order_open: bool,
    /// Draw numbered bend order badges on the blank preview.
    pub show_bend_numbers: bool,
    /// Draft orientation being edited in the UI bar.
    pub draft_name: String,
    pub draft: FlatOrientation,
    /// `(feature, active_orientation)` for which `draft` was last synced.
    pub draft_synced: Option<(String, Option<String>)>,
}

impl Default for FlatView {
    fn default() -> Self {
        Self {
            canvas: Canvas::default(),
            fitted: None,
            chosen: None,
            orientation_open: false,
            picking_align_edge: false,
            show_symmetry_axes: true,
            order_open: false,
            show_bend_numbers: true,
            draft_name: String::new(),
            draft: FlatOrientation::default(),
            draft_synced: None,
        }
    }
}

const OVERLAP_LIGHT: egui::Color32 = egui::Color32::from_rgba_premultiplied(200, 40, 40, 110);
const OVERLAP_DARK: egui::Color32 = egui::Color32::from_rgba_premultiplied(240, 75, 65, 110);
pub(crate) const PAPER: egui::Color32 = egui::Color32::from_rgb(250, 250, 248);

impl FlatView {
    /// Draws `flat` filling `ui`, and takes the mouse: a right or middle drag moves it, the wheel
    /// zooms about the cursor, a double click fits it.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        flat: &Flat,
        bend_styles: crate::settings::FlatDisplaySettings,
        selected: impl Fn(TopoId) -> bool,
    ) -> Option<TopoId> {
        let (rect, r) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        if self.fitted != Some(flat.hash) || r.double_clicked() {
            self.canvas.fit(flat.size.into(), rect);
            self.fitted = Some(flat.hash);
        }
        self.canvas.navigate(ui, &r, f64::MIN_POSITIVE..=f64::MAX);
        let palette = crate::palette::Palette::current(ui.ctx());
        let overlap = if palette.dark { OVERLAP_DARK } else { OVERLAP_LIGHT };
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, palette.flat_paper);
        let screen = |q| self.canvas.screen(rect, q);
        // Where the blank lies on itself: under the lines, so they stay read.
        for [a, b] in &flat.overlaps {
            let rect = egui::Rect::from_two_pos(screen([a.x, a.y]), screen([b.x, b.y])).expand(3.0);
            painter.rect_filled(rect, 0.0, overlap);
        }
        if self.show_symmetry_axes {
            paint_symmetry_axes(&painter, flat, &screen, palette.flat_bend.gamma_multiply(0.45));
        }
        if self.picking_align_edge {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        let pointer = r.clicked().then(|| r.interact_pointer_pos()).flatten();
        let pick = paint(&painter, flat, screen, (palette.flat_ink, palette.flat_bend, palette.selected), bend_styles, pointer, &selected);
        if self.show_bend_numbers && !flat.bend_centers.is_empty() {
            paint_bend_numbers(&painter, flat, &screen, &palette, &selected);
        }
        painter.text(
            rect.left_bottom() + egui::vec2(8.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            format!("{:.1} × {:.1}", flat.size.x, flat.size.y),
            egui::FontId::proportional(13.0),
            palette.flat_ink,
        );
        pick
    }
}

/// Draws kernel-detected mirror symmetry axes clipped to the blank bounding box.
fn paint_symmetry_axes(painter: &egui::Painter, flat: &Flat, screen: &impl Fn([f64; 2]) -> egui::Pos2, color: egui::Color32) {
    let axes = flat.symmetry_axes();
    if axes.is_empty() {
        return;
    }
    let margin = flat.size.x.max(flat.size.y) * 0.08 + 2.0;
    let half_diag = libm::hypot(flat.size.x, flat.size.y) * 0.5 + margin;
    let stroke = egui::Stroke::new(0.8, color);
    for axis in axes {
        let a = [axis.origin.x - axis.dir.x * half_diag, axis.origin.y - axis.dir.y * half_diag];
        let b = [axis.origin.x + axis.dir.x * half_diag, axis.origin.y + axis.dir.y * half_diag];
        crate::draw::dashed(painter, &[screen(a), screen(b)], stroke, 10.0, 5.0);
    }
}

/// Maps each bend order number belonging to a detected step-bend sequence to its sequence index.
pub(crate) fn step_bend_order_map(sequences: &[mcadr_bends::StepBendSequence]) -> std::collections::BTreeMap<u32, usize> {
    let mut map = std::collections::BTreeMap::new();
    for (si, seq) in sequences.iter().enumerate() {
        for &ord in &seq.orders {
            map.insert(ord, si);
        }
    }
    map
}

/// Draws compact numbered bend order badges next to each bend group's representative line.
/// Step-bend sequences collapse into a single range badge on the first bend of the sequence.
fn paint_bend_numbers(
    painter: &egui::Painter,
    flat: &Flat,
    screen: &impl Fn([f64; 2]) -> egui::Pos2,
    palette: &crate::palette::Palette,
    selected: &impl Fn(TopoId) -> bool,
) {
    let groups = flat.bend_groups();
    if groups.is_empty() {
        return;
    }
    let sequences = mcadr_bends::detect_step_bend_sequences(&groups);
    let seq_by_order = step_bend_order_map(&sequences);
    let mut seq_painted = vec![false; sequences.len()];
    let font = egui::FontId::proportional(11.0);
    let mut placed: Vec<egui::Rect> = Vec::with_capacity(groups.len());
    for group in &groups {
        let (label, is_selected) = if let Some(&si) = seq_by_order.get(&group.order) {
            if seq_painted[si] {
                continue;
            }
            seq_painted[si] = true;
            let seq = &sequences[si];
            let any_selected = groups.iter().filter(|g| seq_by_order.get(&g.order) == Some(&si)).any(|g| g.faces.iter().any(|&id| selected(id)));
            (mcadr_bends::format_order_range(&seq.orders), any_selected)
        } else {
            (group.order.to_string(), group.faces.iter().any(|&id| selected(id)))
        };
        let a = screen([group.representative_ends[0].x, group.representative_ends[0].y]);
        let b = screen([group.representative_ends[1].x, group.representative_ends[1].y]);
        let mid = a.lerp(b, 0.5);
        let dir = b - a;
        let len = dir.length();
        let perp = if len > 1e-3 { egui::vec2(-dir.y / len, dir.x / len) } else { egui::vec2(0.0, -1.0) };
        let galley = painter.layout_no_wrap(label.clone(), font.clone(), egui::Color32::WHITE);
        let pad = egui::vec2(4.0, 2.0);
        let size = (galley.size() + pad * 2.0).max(egui::vec2(16.0, 16.0));
        let mut center = mid + perp * 12.0;
        let mut badge = egui::Rect::from_center_size(center, size);
        // Deterministically nudge along the perpendicular direction if overlapping an existing badge.
        for _ in 0..8 {
            if !placed.iter().any(|r| r.intersects(badge)) {
                break;
            }
            center += perp * (size.y + 3.0);
            badge = egui::Rect::from_center_size(center, size);
        }
        placed.push(badge);
        let accent = if is_selected { palette.selected } else { palette.flat_bend };
        let text_color = if is_selected { palette.selected } else { palette.flat_ink };
        painter.rect(badge, 4.0, palette.flat_paper, egui::Stroke::new(1.2, accent), egui::StrokeKind::Inside);
        painter.text(badge.center(), egui::Align2::CENTER_CENTER, label, font.clone(), text_color);
    }
}

/// Draws a blank and resolves a click against the same paths that are displayed.
fn paint(
    painter: &egui::Painter,
    flat: &Flat,
    screen: impl Fn([f64; 2]) -> egui::Pos2,
    (ink, bend, selected_color): (egui::Color32, egui::Color32, egui::Color32),
    bend_styles: crate::settings::FlatDisplaySettings,
    pointer: Option<egui::Pos2>,
    selected: impl Fn(TopoId) -> bool,
) -> Option<TopoId> {
    use std::f64::consts::TAU;

    let point = |p: mcadr_math::Vec2| screen([p.x, p.y]);
    let piece = |piece: &FlatPiece| match *piece {
        FlatPiece::Line(a, b) => vec![point(a), point(b)],
        FlatPiece::Arc { center, radius, start, end } => {
            let sweep = (end - start).rem_euclid(TAU);
            crate::drawing::arc_points([center.x, center.y], radius, start, if sweep == 0.0 { TAU } else { sweep }, &screen)
        }
        FlatPiece::Circle { center, radius } => crate::drawing::arc_points([center.x, center.y], radius, 0.0, TAU, &screen),
        FlatPiece::Polyline(ref pts) => pts.iter().copied().map(point).collect(),
        FlatPiece::Spline { degree, ref control_points, .. } => FlatPiece::sample_spline(degree, control_points, 12).into_iter().map(point).collect(),
    };
    enum LineStyle {
        Outline,
        TangentGuide,
        BendUp,
        BendDown,
    }
    let mut pick = None;
    let mut distance = 36.0;
    let mut path = |points: Vec<_>, source, style: LineStyle| {
        if let (Some(at), Some(id)) = (pointer, source) {
            let near = crate::drawing::path_distance_sq(at, &points);
            if near < distance {
                pick = Some(id);
                distance = near;
            }
        }
        let is_selected = source.is_some_and(&selected);
        match style {
            LineStyle::Outline => {
                let colour = if is_selected { selected_color } else { ink };
                painter.add(egui::Shape::line(points, egui::Stroke::new(1.2, colour)));
            }
            LineStyle::TangentGuide => {
                let colour = if is_selected { selected_color } else { bend.gamma_multiply(0.45) };
                crate::draw::dashed(painter, &points, egui::Stroke::new(0.8, colour), 6.0, 4.0);
            }
            LineStyle::BendUp | LineStyle::BendDown => {
                let colour = if is_selected { selected_color } else { bend };
                let stroke = egui::Stroke::new(1.2, colour);
                let line_style = match style {
                    LineStyle::BendUp => bend_styles.bend_up,
                    LineStyle::BendDown => bend_styles.bend_down,
                    _ => unreachable!(),
                };
                match line_style {
                    crate::settings::FlatBendLineStyle::DashDoubleDot => {
                        crate::draw::dashed_pattern(painter, &points, stroke, &[12.0, 3.0, 1.5, 2.5, 1.5, 3.0]);
                    }
                    crate::settings::FlatBendLineStyle::Dashed => {
                        crate::draw::dashed(painter, &points, stroke, 7.0, 4.0);
                    }
                    crate::settings::FlatBendLineStyle::DashDot => {
                        crate::draw::dashed_pattern(painter, &points, stroke, &[12.0, 3.0, 1.5, 3.0]);
                    }
                    crate::settings::FlatBendLineStyle::Solid => {
                        painter.add(egui::Shape::line(points, stroke));
                    }
                }
            }
        }
    };
    let bend_style = |dir: mcadr_ops::BendDirection| match dir {
        mcadr_ops::BendDirection::Up => LineStyle::BendUp,
        mcadr_ops::BendDirection::Down => LineStyle::BendDown,
    };
    for (index, &[a, b]) in flat.bends.iter().enumerate() {
        path(vec![point(a), point(b)], flat.bend_ids.get(index).copied(), LineStyle::TangentGuide);
    }
    for center in &flat.bend_centers {
        path(vec![point(center.ends[0]), point(center.ends[1])], Some(center.face), bend_style(center.direction));
    }
    for (index, curve) in flat.bend_curves.iter().enumerate() {
        let style = flat.bend_curve_directions.get(index).copied().map_or(LineStyle::BendDown, bend_style);
        path(piece(curve), flat.bend_curve_id(index), style);
    }
    for (index, curve) in flat.pieces.iter().enumerate() {
        path(piece(curve), flat.ids.get(index).copied(), LineStyle::Outline);
    }
    pick
}

/// The canvas and the blank faint beneath a sketch drawn on it, seen as the sketch's camera does,
/// in the window theme's palette.
pub fn paint_under(painter: &egui::Painter, rect: egui::Rect, flat: &Flat, camera: &crate::camera::SketchCamera) {
    let palette = crate::palette::Palette::current(painter.ctx());
    painter.rect_filled(rect, 0.0, palette.flat_paper);
    let h = f64::from(rect.height());
    let screen = |q: [f64; 2]| {
        let (x, y) = camera.offset(q, h);
        rect.center() + egui::vec2(x as f32, y as f32)
    };
    paint(
        painter,
        flat,
        screen,
        (palette.flat_ink.gamma_multiply(0.35), palette.flat_bend.gamma_multiply(0.6), palette.selected),
        crate::settings::FlatDisplaySettings::default(),
        None,
        |_| false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_flat() -> std::sync::Arc<Flat> {
        let mut session = mcadr_model::Session::default();
        let model = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_line_cut.json");
        session.execute("open", &serde_json::json!({"path": model.display().to_string()})).unwrap();
        session
            .flats()
            .into_iter()
            .find_map(|(_, flat)| flat.ok().filter(|f| !f.bends.is_empty() || !f.bend_curves.is_empty()))
            .expect("bent sheet flat")
    }

    #[test]
    fn flat_view_follows_light_and_dark_theme_palette() {
        let flat = sample_flat();
        assert!(!flat.pieces.is_empty() && (!flat.bends.is_empty() || !flat.bend_curves.is_empty()));
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let expected = crate::palette::Palette::for_dark(theme == egui::Theme::Dark);
            let ctx = egui::Context::default();
            ctx.set_theme(theme);
            let mut view = FlatView::default();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    view.show(ui, &flat, crate::settings::FlatDisplaySettings::default(), |_| false);
                });
            });
            output.textures_delta.clear();
            let mut saw_paper = false;
            let mut saw_ink = false;
            let mut saw_bend = false;
            for clipped in &output.shapes {
                match &clipped.shape {
                    egui::Shape::Rect(r) if r.fill == expected.flat_paper => saw_paper = true,
                    egui::Shape::Path(p) if p.stroke.color == egui::epaint::ColorMode::Solid(expected.flat_ink) => saw_ink = true,
                    egui::Shape::LineSegment { stroke, .. } if stroke.color == expected.flat_bend => saw_bend = true,
                    egui::Shape::Path(p) if p.stroke.color == egui::epaint::ColorMode::Solid(expected.flat_bend) => saw_bend = true,
                    _ => {}
                }
            }
            assert!(saw_paper, "{theme:?}: expected flat paper background");
            assert!(saw_ink, "{theme:?}: expected flat outline ink");
            assert!(saw_bend, "{theme:?}: expected flat bend guide colour");
        }
    }

    #[test]
    fn flat_view_toggles_bend_order_badges() {
        let flat = sample_flat();
        assert!(!flat.bend_centers.is_empty(), "expected sample flat to have bend centers");
        let expected_orders: Vec<String> = flat.bend_groups().into_iter().map(|g| g.order.to_string()).collect();
        assert!(!expected_orders.is_empty());

        let render_texts = |show_bend_numbers: bool| -> Vec<String> {
            let ctx = egui::Context::default();
            let mut view = FlatView { show_bend_numbers, ..Default::default() };
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    view.show(ui, &flat, crate::settings::FlatDisplaySettings::default(), |_| false);
                });
            });
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|clipped| match clipped.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };

        let shown = render_texts(true);
        for ord in &expected_orders {
            assert!(shown.iter().any(|t| t == ord), "expected bend order badge {ord:?} in {shown:?}");
        }
        let hidden = render_texts(false);
        for ord in &expected_orders {
            assert!(!hidden.iter().any(|t| t == ord), "did not expect bend order badge {ord:?} in {hidden:?}");
        }
    }
}
