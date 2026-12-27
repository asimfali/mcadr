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
    pub fn show(&mut self, ui: &mut egui::Ui, flat: &Flat, selected: impl Fn(TopoId) -> bool) -> Option<TopoId> {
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
        let pick = paint(&painter, flat, screen, (palette.flat_ink, palette.flat_bend, palette.selected), pointer, selected);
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

/// Draws a blank and resolves a click against the same paths that are displayed.
fn paint(
    painter: &egui::Painter,
    flat: &Flat,
    screen: impl Fn([f64; 2]) -> egui::Pos2,
    (ink, bend, selected_color): (egui::Color32, egui::Color32, egui::Color32),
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
    let mut pick = None;
    let mut distance = 36.0;
    let mut path = |points: Vec<_>, source, guide| {
        if let (Some(at), Some(id)) = (pointer, source) {
            let near = crate::drawing::path_distance_sq(at, &points);
            if near < distance {
                pick = Some(id);
                distance = near;
            }
        }
        let colour = if source.is_some_and(&selected) {
            selected_color
        } else if guide {
            bend
        } else {
            ink
        };
        if guide {
            crate::draw::dashed(painter, &points, egui::Stroke::new(1.0, colour), 7.0, 4.0);
        } else {
            painter.add(egui::Shape::line(points, egui::Stroke::new(1.2, colour)));
        }
    };
    for (index, &[a, b]) in flat.bends.iter().enumerate() {
        path(vec![point(a), point(b)], flat.bend_ids.get(index).copied(), true);
    }
    for center in &flat.bend_centers {
        path(vec![point(center.ends[0]), point(center.ends[1])], Some(center.face), true);
    }
    for (index, curve) in flat.bend_curves.iter().enumerate() {
        path(piece(curve), flat.bend_curve_id(index), true);
    }
    for (index, curve) in flat.pieces.iter().enumerate() {
        path(piece(curve), flat.ids.get(index).copied(), false);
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
    paint(painter, flat, screen, (palette.flat_ink.gamma_multiply(0.35), palette.flat_bend.gamma_multiply(0.6), palette.selected), None, |_| false);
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
                    view.show(ui, &flat, |_| false);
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
}
