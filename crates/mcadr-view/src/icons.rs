//! Icons drawn in lines (D119): the window's font has few symbols, and what it lacks shows as a
//! box on Windows (↶ ↷ ✎ ⇄). One tile for every icon button and the constraint glyphs.

use egui::{Color32, Context, Painter, Pos2, Response, Sense, Stroke, Ui, Vec2, vec2};

const SCALE_ID: &str = "mcadr.icon_scale";

/// Sets the interface icons' scale in `ctx` (1.0 = the drawn size).
pub fn set_scale(ctx: &Context, scale: f32) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(SCALE_ID), scale));
}

/// The interface icons' scale in `ctx`, 1.0 when none was set.
pub fn scale(ctx: &Context) -> f32 {
    ctx.data(|d| d.get_temp::<f32>(egui::Id::new(SCALE_ID))).unwrap_or(1.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Undo,
    Redo,
    /// A pencil: edit.
    Edit,
    /// Move up in a list.
    Up,
    /// Take away.
    Remove,
    /// A house: the home view.
    Home,
    /// Two arrows opposite: the other way.
    Flip,
    /// Sketch tools: the cursor, a line, an arc, a circle, a point, a projection, a dimension.
    Select,
    Line,
    Arc,
    Bezier,
    Circle,
    Point,
    /// An edge above, an arrow down to its line on the plane: project.
    Project,
    /// Two lines crossing, the piece past the crossing dashed: trim or extend.
    Trim,
    /// A corner rounded: fillet or chamfer.
    Fillet,
    /// A shape and its mirror across a dashed axis.
    Mirror,
    Pattern,
    Group,
    /// A corner and the same corner a step inside it: offset.
    Offset,
    /// A hexagon: a regular polygon on a circle or arc.
    Polygon,
    Dimension,
    /// The top bar's commands: a plane with a pencil, a plane offset (an arrow off it), an eye,
    /// a ruler.
    NewSketch,
    WorkPlane,
    WorkAxis,
    LookAt,
    Measure,
    /// A profile with an arrow up: extrude.
    Extrude,
    /// A blank with its bend lines dashed: the flat pattern.
    Flat,
    /// Books on a shelf: the library pane.
    Library,
    /// An axis dashed, a turn around it with an arrow: revolve.
    Revolve,
    /// A transition between two profiles of different widths.
    Loft,
    /// A check mark: built, done.
    Done,
    /// A cross: failed.
    Failed,
    /// A triangle with an exclamation mark: something to know.
    Warning,
    /// A sheet with a plus, a sheet with a minus, and a circular arrow: drawing sheet commands.
    SheetAdd,
    SheetRemove,
    Refresh,
    /// A sheet with a marked table corner: the sheet standard.
    Standard,
    /// A cube with an arrow: the base view's orientation.
    Orientation,
    /// A freeform outline: a local fragment of a drawing.
    Fragment,
    /// An outline placed on a sheet: place the selected local fragment.
    PlaceFragment,
    /// A sheet outline beside a model block: a sketch linked to a model.
    ModelSketch,
    /// A folder: choose a model file.
    Folder,
    /// A folder with a link arrow: locate a moved source file.
    LocateFile,
    /// Two panes side by side, a divider between: the part beside the drawing.
    SplitPane,
    /// Two panes one above the other, a divider between: the part above the drawing.
    SplitRows,
    /// A body seen from a corner: the part's model.
    Part,
    /// A sheet with a projected body view inside: the part's drawing.
    PartDrawing,
    /// Three dots: a menu of more choices.
    More,
    /// A terminal frame with a prompt chevron and cursor: diagnostics and agent recording.
    Diagnostics,
    /// Stacked planes: sketch layers.
    Layers,
    /// Open eye: layer visible.
    Eye,
    /// Slashed eye: layer hidden.
    EyeOff,
    /// Closed padlock: layer locked.
    Lock,
    /// Open padlock: layer unlocked.
    Unlock,
}

/// A square button with `paint` drawing its face in the given colour: `name` for screen
/// readers and tests, `hint` on hover, highlighted when `on`.
pub fn tile(ui: &mut Ui, name: &str, hint: &str, on: bool, enabled: bool, paint: impl FnOnce(&Painter, Pos2, Color32)) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    // As high as a button with text, so a row of both lines up.
    let s = scale(ui.ctx());
    let side = ui.spacing().interact_size.y.max(20.0) * s;
    let (rect, r) = ui.allocate_exact_size(vec2(side, side), sense);
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, on, name));
    let visuals = ui.visuals();
    let fill = if on {
        visuals.selection.bg_fill
    } else if enabled && r.hovered() {
        visuals.widgets.hovered.weak_bg_fill
    } else {
        visuals.widgets.inactive.weak_bg_fill
    };
    ui.painter().rect_filled(rect, 3.0 * s, fill);
    let colour = if enabled { visuals.strong_text_color() } else { visuals.weak_text_color() };
    paint(ui.painter(), rect.center(), colour);
    r.on_hover_text(hint)
}

/// An icon tile that opens a menu on click, with `paint` drawing its face: `name` for screen
/// readers and tests, `hint` on hover. The menu's result is returned.
pub fn menu_tile<R>(
    ui: &mut Ui,
    name: &str,
    hint: &str,
    on: bool,
    enabled: bool,
    paint: impl FnOnce(&Painter, Pos2, Color32),
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let response = tile(ui, name, hint, on, enabled, paint);
    if !enabled {
        return None;
    }
    egui::Popup::menu(&response).show(add_contents).map(|r| r.inner)
}

/// An icon button.
pub fn button(ui: &mut Ui, icon: Icon, name: &str, hint: &str, enabled: bool) -> Response {
    tile(ui, name, hint, false, enabled, |p, c, colour| paint(p, c, icon, colour))
}

/// A small non-interactive square of the row's height with `icon` painted in `colour`.
pub fn mark(ui: &mut Ui, icon: Icon, colour: Color32) {
    let side = ui.spacing().interact_size.y.max(20.0) * scale(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
    paint(ui.painter(), rect.center(), icon, colour);
}

/// A mark and coloured text beside it, wrapped when long.
pub fn marked(ui: &mut Ui, icon: Icon, colour: Color32, text: &str) {
    ui.horizontal_top(|ui| {
        mark(ui, icon, colour);
        ui.add(egui::Label::new(egui::RichText::new(text).color(colour)).wrap());
    });
}

/// Draws `icon` around `c`, about 12 pixels across.
pub fn paint(painter: &Painter, c: Pos2, icon: Icon, colour: Color32) {
    let s = scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, colour);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    // A hook: an arc over the top from the right to the left, its point down at the left end;
    // mirrored for redo.
    let turn = |mirror: f32| {
        let r = 5.0;
        let pts: Vec<Pos2> = (0..=20)
            .map(|k| {
                let a = (-35.0 + 215.0 * k as f32 / 20.0).to_radians();
                at(mirror * r * a.cos(), 1.5 - r * a.sin())
            })
            .collect();
        let end = pts[pts.len() - 1];
        painter.add(egui::Shape::line(pts, stroke));
        painter.add(egui::Shape::line(vec![end + Vec2::new(-3.0 * s, -3.0 * s), end, end + Vec2::new(3.0 * s, -3.0 * s)], stroke));
    };
    // A plane seen aslant, low in the icon.
    let plane = || vec![at(-7.0, 6.5), at(3.0, 6.5), at(7.0, 1.5), at(-3.0, 1.5)];
    match icon {
        Icon::Undo => turn(1.0),
        Icon::Redo => turn(-1.0),
        Icon::Edit => {
            // The pencil's body along the diagonal, its point at the lower left.
            let body = [at(-4.0, 6.0), at(-5.5, 6.5), at(-5.0, 5.0), at(4.0, -4.0), at(6.0, -2.0), at(-4.0, 6.0)];
            painter.add(egui::Shape::line(body.to_vec(), stroke));
            painter.line_segment([at(2.5, -5.5), at(5.5, -2.5)], stroke);
            painter.line_segment([at(-5.0, 5.0), at(-4.0, 6.0)], stroke);
        }
        Icon::Up => {
            painter.add(egui::Shape::convex_polygon(vec![at(0.0, -5.0), at(5.5, 3.5), at(-5.5, 3.5)], colour, Stroke::NONE));
        }
        Icon::Remove => {
            painter.line_segment([at(-5.0, -5.0), at(5.0, 5.0)], stroke);
            painter.line_segment([at(-5.0, 5.0), at(5.0, -5.0)], stroke);
        }
        Icon::Home => {
            let house = [at(-6.0, 0.0), at(0.0, -6.0), at(6.0, 0.0), at(4.0, 0.0), at(4.0, 6.0), at(-4.0, 6.0), at(-4.0, 0.0), at(-6.0, 0.0)];
            painter.add(egui::Shape::line(house.to_vec(), stroke));
        }
        Icon::Flip => {
            painter.line_segment([at(-6.0, -2.5), at(6.0, -2.5)], stroke);
            painter.line_segment([at(-6.0, 2.5), at(6.0, 2.5)], stroke);
            painter.add(egui::Shape::line(vec![at(3.0, -5.5), at(6.0, -2.5), at(3.0, 0.5)], stroke));
            painter.add(egui::Shape::line(vec![at(-3.0, -0.5), at(-6.0, 2.5), at(-3.0, 5.5)], stroke));
        }
        Icon::Select => {
            let arrow = vec![at(-4.0, -7.0), at(-4.0, 5.0), at(-1.0, 2.0), at(2.0, 7.0), at(4.0, 6.0), at(1.0, 1.0), at(5.0, 1.0)];
            painter.add(egui::Shape::closed_line(arrow, stroke));
        }
        Icon::Line => {
            painter.line_segment([at(-6.0, 5.0), at(6.0, -5.0)], stroke);
            for p in [at(-6.0, 5.0), at(6.0, -5.0)] {
                painter.rect_filled(egui::Rect::from_center_size(p, vec2(3.0 * s, 3.0 * s)), 0.0, colour);
            }
        }
        Icon::Arc => {
            let pts: Vec<Pos2> = (0..=16)
                .map(|k| {
                    let a = (180.0 - 180.0 * k as f32 / 16.0).to_radians();
                    at(6.0 * a.cos(), 3.0 - 6.0 * a.sin())
                })
                .collect();
            painter.add(egui::Shape::line(pts, stroke));
            painter.circle_filled(at(0.0, 3.0), 1.3 * s, colour);
        }
        Icon::Bezier => {
            let (p0, c1, c2, p3) = (at(-6.0, 5.0), at(-6.0, -5.0), at(6.0, 5.0), at(6.0, -5.0));
            let pts: Vec<Pos2> = (0..=16)
                .map(|k| {
                    let t = k as f32 / 16.0;
                    let u = 1.0 - t;
                    let u2 = u * u;
                    let t2 = t * t;
                    Pos2::new(
                        u2 * u * p0.x + 3.0 * u2 * t * c1.x + 3.0 * u * t2 * c2.x + t2 * t * p3.x,
                        u2 * u * p0.y + 3.0 * u2 * t * c1.y + 3.0 * u * t2 * c2.y + t2 * t * p3.y,
                    )
                })
                .collect();
            painter.add(egui::Shape::line(pts, stroke));
            let thin = Stroke::new(1.0 * s, colour.gamma_multiply(0.7));
            painter.line_segment([p0, c1], thin);
            painter.line_segment([p3, c2], thin);
            painter.circle_filled(c1, 1.3 * s, colour);
            painter.circle_filled(c2, 1.3 * s, colour);
            for p in [p0, p3] {
                painter.rect_filled(egui::Rect::from_center_size(p, vec2(2.6 * s, 2.6 * s)), 0.0, colour);
            }
        }
        Icon::Circle => {
            painter.circle_stroke(c, 6.0 * s, stroke);
            painter.circle_filled(c, 1.3 * s, colour);
        }
        Icon::Point => {
            painter.rect_filled(egui::Rect::from_center_size(c, vec2(4.0 * s, 4.0 * s)), 0.0, colour);
            painter.line_segment([at(-6.0, 0.0), at(-3.5, 0.0)], stroke);
            painter.line_segment([at(3.5, 0.0), at(6.0, 0.0)], stroke);
        }
        Icon::Project => {
            painter.line_segment([at(-6.0, -6.0), at(6.0, -6.0)], stroke);
            painter.line_segment([at(0.0, -4.0), at(0.0, 1.0)], stroke);
            painter.add(egui::Shape::convex_polygon(vec![at(0.0, 4.0), at(-2.5, 0.5), at(2.5, 0.5)], colour, Stroke::NONE));
            painter.line_segment([at(-6.0, 6.0), at(6.0, 6.0)], Stroke::new(2.0 * s, colour));
        }
        Icon::Trim => {
            painter.line_segment([at(-6.0, 6.0), at(6.0, -6.0)], stroke);
            painter.line_segment([at(-6.0, -1.0), at(0.0, -1.0)], stroke);
            for k in 0..2 {
                let x = 2.0 + 3.0 * k as f32;
                painter.line_segment([at(x, -1.0), at(x + 1.5, -1.0)], stroke);
            }
        }
        Icon::Fillet => {
            painter.line_segment([at(-6.0, 6.0), at(-6.0, -1.0)], stroke);
            painter.line_segment([at(1.0, -6.0), at(6.0, -6.0)], stroke);
            let pts: Vec<Pos2> = (0..=8)
                .map(|k| {
                    let a = (90.0 * k as f32 / 8.0).to_radians();
                    at(1.0 - 7.0 * a.cos(), -1.0 - 5.0 * a.sin())
                })
                .collect();
            painter.add(egui::Shape::line(pts, stroke));
        }
        Icon::Group => crate::sketch::paint_glyph_scaled(painter, c, crate::sketch::Glyph::Group, colour, s),
        Icon::Pattern => crate::sketch::paint_glyph_scaled(painter, c, crate::sketch::Glyph::Pattern, colour, s),
        Icon::Mirror => {
            for k in 0..4 {
                let y = -7.0 + 4.0 * k as f32;
                painter.line_segment([at(0.0, y), at(0.0, y + 2.0)], stroke);
            }
            painter.add(egui::Shape::closed_line(vec![at(-2.0, -5.0), at(-2.0, 5.0), at(-7.0, 5.0)], stroke));
            painter.add(egui::Shape::closed_line(vec![at(2.0, -5.0), at(2.0, 5.0), at(7.0, 5.0)], stroke));
        }
        Icon::Offset => {
            painter.add(egui::Shape::line(vec![at(-7.0, 7.0), at(-7.0, -7.0), at(7.0, -7.0)], stroke));
            painter.add(egui::Shape::line(vec![at(-2.5, 7.0), at(-2.5, -2.5), at(7.0, -2.5)], stroke));
        }
        Icon::Polygon => {
            let pts: Vec<Pos2> = (0..6)
                .map(|k| {
                    let a = (60.0 * k as f32 - 90.0).to_radians();
                    at(6.5 * a.cos(), 6.5 * a.sin())
                })
                .collect();
            painter.add(egui::Shape::closed_line(pts, stroke));
        }
        Icon::Dimension => {
            painter.line_segment([at(-6.0, -6.0), at(-6.0, 6.0)], stroke);
            painter.line_segment([at(6.0, -6.0), at(6.0, 6.0)], stroke);
            painter.line_segment([at(-6.0, 0.0), at(6.0, 0.0)], stroke);
            painter.add(egui::Shape::convex_polygon(vec![at(-6.0, 0.0), at(-3.0, -2.0), at(-3.0, 2.0)], colour, Stroke::NONE));
            painter.add(egui::Shape::convex_polygon(vec![at(6.0, 0.0), at(3.0, 2.0), at(3.0, -2.0)], colour, Stroke::NONE));
        }
        Icon::NewSketch => {
            painter.add(egui::Shape::closed_line(plane(), stroke));
            // A pencil down to the plane, its point at the lower left.
            let body = [at(-1.0, 3.0), at(-1.5, 1.0), at(5.0, -5.5), at(6.5, -4.0), at(0.0, 2.5), at(-1.0, 3.0)];
            painter.add(egui::Shape::line(body.to_vec(), stroke));
        }
        Icon::WorkAxis => {
            for start in [-8.0, -2.0, 4.0] {
                painter.line_segment([at(start, -start), at(start + 4.0, -start - 4.0)], stroke);
            }
        }
        Icon::WorkPlane => {
            painter.add(egui::Shape::closed_line(plane(), stroke));
            painter.line_segment([at(0.0, 3.5), at(0.0, -6.0)], stroke);
            painter.add(egui::Shape::line(vec![at(-2.5, -3.5), at(0.0, -6.0), at(2.5, -3.5)], stroke));
        }
        Icon::LookAt => {
            let lid = |sign: f32| -> Vec<Pos2> {
                (0..=16)
                    .map(|k| {
                        let a = (180.0 * k as f32 / 16.0).to_radians();
                        at(-7.0 * a.cos(), sign * 4.5 * a.sin())
                    })
                    .collect()
            };
            painter.add(egui::Shape::line(lid(1.0), stroke));
            painter.add(egui::Shape::line(lid(-1.0), stroke));
            painter.circle_filled(c, 2.3 * s, colour);
        }
        Icon::Extrude => {
            painter.add(egui::Shape::closed_line(vec![at(-6.0, 3.0), at(6.0, 3.0), at(6.0, 7.0), at(-6.0, 7.0)], stroke));
            painter.line_segment([at(0.0, 1.0), at(0.0, -7.0)], stroke);
            painter.add(egui::Shape::line(vec![at(-2.5, -4.5), at(0.0, -7.0), at(2.5, -4.5)], stroke));
        }
        Icon::Revolve => {
            painter.add(egui::Shape::dashed_line(&[at(0.0, -8.0), at(0.0, 8.0)], stroke, 2.0 * s, 1.5 * s));
            // The front half of an ellipse about the axis, ending in an arrow.
            let turn: Vec<Pos2> = (0..=12).map(|k| k as f32 / 12.0 * std::f32::consts::PI).map(|t| at(-7.0 * t.cos(), 3.0 * t.sin())).collect();
            painter.add(egui::Shape::line(turn, stroke));
            painter.add(egui::Shape::line(vec![at(4.0, -1.5), at(7.0, 0.0), at(7.5, -3.5)], stroke));
        }
        Icon::Loft => {
            let upper = [at(-3.5, -5.0), at(0.0, -6.0), at(3.5, -5.0)];
            let lower = [at(-6.5, 4.0), at(0.0, 6.0), at(6.5, 4.0)];
            painter.add(egui::Shape::line(upper.to_vec(), stroke));
            painter.add(egui::Shape::line(lower.to_vec(), stroke));
            painter.line_segment([upper[0], lower[0]], stroke);
            painter.line_segment([upper[2], lower[2]], stroke);
        }
        Icon::Flat => {
            painter.add(egui::Shape::closed_line(vec![at(-7.0, -5.0), at(7.0, -5.0), at(7.0, 5.0), at(-7.0, 5.0)], stroke));
            for x in [-2.0, 2.0] {
                painter.add(egui::Shape::dashed_line(&[at(x, -5.0), at(x, 5.0)], stroke, 1.5 * s, 1.5 * s));
            }
        }
        Icon::Library => {
            // Two upright books and a leaning one on a shelf.
            painter.line_segment([at(-6.5, 5.5), at(6.5, 5.5)], stroke);
            painter.add(egui::Shape::closed_line(vec![at(-6.0, -5.5), at(-3.0, -5.5), at(-3.0, 5.5), at(-6.0, 5.5)], stroke));
            painter.add(egui::Shape::closed_line(vec![at(-1.5, -3.5), at(1.5, -3.5), at(1.5, 5.5), at(-1.5, 5.5)], stroke));
            painter.line_segment([at(3.0, -5.0), at(5.8, 5.5)], stroke);
        }
        Icon::Done => {
            painter.add(egui::Shape::line(vec![at(-5.5, 0.5), at(-2.0, 4.0), at(5.5, -4.5)], stroke));
        }
        Icon::Failed => {
            painter.line_segment([at(-4.5, -4.5), at(4.5, 4.5)], stroke);
            painter.line_segment([at(-4.5, 4.5), at(4.5, -4.5)], stroke);
        }
        Icon::Warning => {
            painter.add(egui::Shape::closed_line(vec![at(0.0, -6.0), at(6.5, 5.5), at(-6.5, 5.5)], stroke));
            painter.line_segment([at(0.0, -2.0), at(0.0, 1.5)], stroke);
            painter.circle_filled(at(0.0, 3.6), 0.9 * s, colour);
        }
        Icon::Measure => {
            // A ruler laid aslant, its ticks.
            painter.add(egui::Shape::closed_line(vec![at(-7.0, 3.0), at(3.0, -7.0), at(7.0, -3.0), at(-3.0, 7.0)], stroke));
            for t in [2.5, 5.0, 7.5] {
                painter.line_segment([at(-7.0 + t, 3.0 - t), at(-5.0 + t, 5.0 - t)], stroke);
            }
        }
        Icon::SheetAdd => {
            painter.add(egui::Shape::closed_line(vec![at(-6.0, -6.0), at(6.0, -6.0), at(6.0, 6.0), at(-6.0, 6.0)], stroke));
            painter.line_segment([at(-3.0, 0.0), at(3.0, 0.0)], stroke);
            painter.line_segment([at(0.0, -3.0), at(0.0, 3.0)], stroke);
        }
        Icon::SheetRemove => {
            painter.add(egui::Shape::closed_line(vec![at(-6.0, -6.0), at(6.0, -6.0), at(6.0, 6.0), at(-6.0, 6.0)], stroke));
            painter.line_segment([at(-3.0, 0.0), at(3.0, 0.0)], stroke);
        }
        Icon::Refresh => {
            let r = 5.0;
            let pts: Vec<Pos2> = (0..=24)
                .map(|k| {
                    let a = (40.0 + 300.0 * k as f32 / 24.0).to_radians();
                    at(r * a.cos(), r * a.sin())
                })
                .collect();
            let end = pts[pts.len() - 1];
            painter.add(egui::Shape::line(pts, stroke));
            painter.add(egui::Shape::line(vec![end + Vec2::new(-3.5 * s, -s), end, end + Vec2::new(-0.5 * s, 3.5 * s)], stroke));
        }
        Icon::Standard => {
            painter.add(egui::Shape::closed_line(vec![at(-6.0, -7.0), at(6.0, -7.0), at(6.0, 7.0), at(-6.0, 7.0)], stroke));
            for y in [-2.5, 2.5] {
                painter.line_segment([at(-3.5, y), at(3.5, y)], stroke);
            }
            painter.line_segment([at(0.0, -2.5), at(0.0, 7.0)], stroke);
        }
        Icon::Orientation => {
            painter.add(egui::Shape::closed_line(vec![at(-5.0, -2.0), at(1.0, -2.0), at(1.0, 6.0), at(-5.0, 6.0)], stroke));
            painter.add(egui::Shape::line(vec![at(-5.0, -2.0), at(-1.0, -6.0), at(5.0, -6.0), at(1.0, -2.0)], stroke));
            painter.add(egui::Shape::line(vec![at(5.0, -6.0), at(5.0, 2.0), at(1.0, 6.0)], stroke));
            painter.add(egui::Shape::line(vec![at(4.0, -9.0), at(7.0, -9.0), at(7.0, -5.0)], stroke));
        }
        Icon::Fragment => {
            let outline = [at(-6.0, 1.0), at(-2.5, -5.0), at(3.0, -3.0), at(6.0, 3.0), at(1.0, 6.0), at(-3.0, 4.5), at(-6.0, 1.0)];
            painter.add(egui::Shape::line(outline.to_vec(), stroke));
            painter.circle_filled(at(0.0, 0.5), 1.2 * s, colour);
        }
        Icon::PlaceFragment => {
            painter.add(egui::Shape::closed_line(vec![at(-7.0, -6.0), at(7.0, -6.0), at(7.0, 6.0), at(-7.0, 6.0)], stroke));
            let outline = [at(-4.5, 1.5), at(-2.0, -2.5), at(1.5, -1.0), at(2.5, 2.5), at(-1.0, 3.5), at(-4.5, 1.5)];
            painter.add(egui::Shape::line(outline.to_vec(), stroke));
            painter.line_segment([at(3.5, -9.0), at(3.5, -4.5)], stroke);
            painter.add(egui::Shape::convex_polygon(vec![at(3.5, -3.0), at(1.5, -5.5), at(5.5, -5.5)], colour, Stroke::NONE));
        }
        Icon::ModelSketch => {
            let block = [at(-7.0, -1.0), at(-1.0, -1.0), at(-1.0, 6.0), at(-7.0, 6.0)];
            painter.add(egui::Shape::closed_line(block.to_vec(), stroke));
            painter.add(egui::Shape::line(vec![at(-7.0, -1.0), at(-4.0, -5.0), at(2.0, -5.0), at(-1.0, -1.0)], stroke));
            painter.add(egui::Shape::line(vec![at(2.0, -5.0), at(2.0, 2.0), at(-1.0, 6.0)], stroke));
            painter.circle_stroke(at(4.5, 3.5), 3.0 * s, stroke);
        }
        Icon::Folder => {
            let outline = [at(-7.0, -4.0), at(-2.0, -4.0), at(-0.5, -6.0), at(6.0, -6.0), at(6.0, 5.0), at(-7.0, 5.0), at(-7.0, -4.0)];
            painter.add(egui::Shape::line(outline.to_vec(), stroke));
        }
        Icon::LocateFile => {
            let outline = [at(-7.0, -2.0), at(-2.5, -2.0), at(-1.0, -5.0), at(4.0, -5.0), at(4.0, 3.0), at(-7.0, 3.0), at(-7.0, -2.0)];
            painter.add(egui::Shape::line(outline.to_vec(), stroke));
            painter.line_segment([at(-1.0, 6.5), at(4.0, 1.5)], stroke);
            painter.add(egui::Shape::line(vec![at(0.5, 1.5), at(4.0, 1.5), at(4.0, 5.0)], stroke));
        }
        Icon::SplitPane => {
            painter.add(egui::Shape::closed_line(vec![at(-7.0, -6.0), at(7.0, -6.0), at(7.0, 6.0), at(-7.0, 6.0)], stroke));
            painter.line_segment([at(0.0, -6.0), at(0.0, 6.0)], stroke);
        }
        Icon::SplitRows => {
            painter.add(egui::Shape::closed_line(vec![at(-7.0, -6.0), at(7.0, -6.0), at(7.0, 6.0), at(-7.0, 6.0)], stroke));
            painter.line_segment([at(-7.0, 0.0), at(7.0, 0.0)], stroke);
        }
        Icon::Part => {
            let front = [at(-6.5, -2.0), at(2.0, -2.0), at(2.0, 7.0), at(-6.5, 7.0)];
            painter.add(egui::Shape::closed_line(front.to_vec(), stroke));
            painter.add(egui::Shape::line(vec![at(-6.5, -2.0), at(-2.0, -6.5), at(6.5, -6.5), at(2.0, -2.0)], stroke));
            painter.add(egui::Shape::line(vec![at(6.5, -6.5), at(6.5, 2.5), at(2.0, 7.0)], stroke));
        }
        Icon::PartDrawing => {
            painter.add(egui::Shape::closed_line(vec![at(-7.0, -7.0), at(7.0, -7.0), at(7.0, 7.0), at(-7.0, 7.0)], stroke));
            let view = [at(-4.5, 0.5), at(-0.5, 0.5), at(-0.5, 4.5), at(-4.5, 4.5)];
            painter.add(egui::Shape::closed_line(view.to_vec(), stroke));
            painter.add(egui::Shape::line(vec![at(-4.5, 0.5), at(-3.0, -1.0), at(1.0, -1.0), at(-0.5, 0.5)], stroke));
            painter.add(egui::Shape::line(vec![at(1.0, -1.0), at(1.0, 3.0), at(-0.5, 4.5)], stroke));
            for y in [4.5, 2.0, -0.5] {
                painter.line_segment([at(1.5, y), at(4.5, y)], stroke);
            }
        }
        Icon::More => {
            for x in [-4.5, 0.0, 4.5] {
                painter.circle_filled(at(x, 0.0), 1.5 * s, colour);
            }
        }
        Icon::Diagnostics => {
            painter.add(egui::Shape::closed_line(vec![at(-7.0, -6.0), at(7.0, -6.0), at(7.0, 6.0), at(-7.0, 6.0)], stroke));
            painter.add(egui::Shape::line(vec![at(-4.0, -2.5), at(-1.0, 0.0), at(-4.0, 2.5)], stroke));
            painter.line_segment([at(0.5, 2.5), at(4.0, 2.5)], stroke);
        }
        Icon::Layers => {
            painter.add(egui::Shape::closed_line(vec![at(0.0, -6.5), at(7.0, -2.5), at(0.0, 1.5), at(-7.0, -2.5)], stroke));
            painter.add(egui::Shape::line(vec![at(-7.0, 1.0), at(0.0, 5.0), at(7.0, 1.0)], stroke));
            painter.add(egui::Shape::line(vec![at(-7.0, 4.0), at(0.0, 8.0), at(7.0, 4.0)], stroke));
        }
        Icon::Eye => {
            painter.add(egui::Shape::line(vec![at(-7.0, 0.0), at(-3.5, -3.5), at(0.0, -4.5), at(3.5, -3.5), at(7.0, 0.0)], stroke));
            painter.add(egui::Shape::line(vec![at(-7.0, 0.0), at(-3.5, 3.5), at(0.0, 4.5), at(3.5, 3.5), at(7.0, 0.0)], stroke));
            painter.circle_filled(at(0.0, 0.0), 2.0 * s, colour);
        }
        Icon::EyeOff => {
            painter.add(egui::Shape::line(vec![at(-7.0, 0.0), at(-3.5, -3.5), at(0.0, -4.5), at(3.5, -3.5), at(7.0, 0.0)], stroke));
            painter.add(egui::Shape::line(vec![at(-7.0, 0.0), at(-3.5, 3.5), at(0.0, 4.5), at(3.5, 3.5), at(7.0, 0.0)], stroke));
            painter.line_segment([at(-6.0, 5.5), at(6.0, -5.5)], stroke);
        }
        Icon::Lock => {
            painter.add(egui::Shape::closed_line(vec![at(-4.5, -1.0), at(4.5, -1.0), at(4.5, 6.0), at(-4.5, 6.0)], stroke));
            painter.add(egui::Shape::line(vec![at(-2.8, -1.0), at(-2.8, -4.0), at(-1.4, -5.8), at(1.4, -5.8), at(2.8, -4.0), at(2.8, -1.0)], stroke));
        }
        Icon::Unlock => {
            painter.add(egui::Shape::closed_line(vec![at(-4.5, -1.0), at(4.5, -1.0), at(4.5, 6.0), at(-4.5, 6.0)], stroke));
            painter.add(egui::Shape::line(vec![at(-2.8, -1.0), at(-2.8, -4.2), at(-1.4, -5.8), at(1.4, -5.8), at(2.8, -4.2)], stroke));
        }
    }
}

/// Smart view: a main view frame with a corner projection marker and a small smart-spark star.
pub fn view_smart(painter: &Painter, c: Pos2, colour: Color32) {
    let s = scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, colour);
    let thin = Stroke::new(1.2 * s, colour);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.add(egui::Shape::closed_line(vec![at(-7.0, -4.5), at(2.0, -4.5), at(2.0, 5.5), at(-7.0, 5.5)], stroke));
    painter.add(egui::Shape::line(vec![at(4.5, -1.5), at(7.0, -1.5), at(7.0, 5.5), at(4.5, 5.5)], thin));
    // Smart 4-point star in upper-right corner.
    painter.line_segment([at(4.5, -7.5), at(4.5, -3.5)], thin);
    painter.line_segment([at(2.5, -5.5), at(6.5, -5.5)], thin);
}

/// Auxiliary view: a sloped edge with an arrow pointing perpendicular to it toward the view line.
pub fn view_auxiliary(painter: &Painter, c: Pos2, colour: Color32) {
    let s = scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, colour);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.line_segment([at(-6.5, 4.5), at(-1.5, -0.5)], stroke);
    painter.line_segment([at(-3.5, 1.5), at(2.0, -4.0)], stroke);
    painter.add(egui::Shape::convex_polygon(vec![at(3.5, -5.5), at(0.2, -4.4), at(2.4, -2.2)], colour, Stroke::NONE));
    painter.line_segment([at(1.5, -6.5), at(6.5, -1.5)], stroke);
    painter.line_segment([at(3.5, 5.5), at(6.5, 2.5)], stroke);
}

/// Local view: a closed wavy boundary around a small view region with a direction tick.
pub fn view_local(painter: &Painter, c: Pos2, colour: Color32) {
    let s = scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, colour);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    let outline = vec![at(-6.0, 1.0), at(-4.5, -3.5), at(-0.5, -5.0), at(3.5, -3.0), at(5.5, 0.5), at(3.5, 4.5), at(-1.0, 5.5), at(-4.5, 4.0)];
    painter.add(egui::Shape::closed_line(outline, stroke));
    painter.line_segment([at(-2.5, 0.5), at(2.5, 0.5)], stroke);
    painter.line_segment([at(0.0, -2.0), at(0.0, 3.0)], stroke);
}

/// Detail view: a circular callout with a leader extending to an enlarged arc.
pub fn view_detail(painter: &Painter, c: Pos2, colour: Color32) {
    let s = scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, colour);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.circle_stroke(at(-2.0, -1.5), 4.0 * s, stroke);
    painter.line_segment([at(1.0, 1.5), at(5.5, 6.0)], stroke);
    painter.line_segment([at(3.0, 6.0), at(6.0, 6.0)], stroke);
    painter.circle_filled(at(-2.0, -1.5), 1.1 * s, colour);
}

/// Crop view: a view frame with a wavy crop edge separating the kept side from a dashed cut-off side.
pub fn view_crop(painter: &Painter, c: Pos2, colour: Color32) {
    let s = scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, colour);
    let thin = Stroke::new(1.2 * s, colour);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.add(egui::Shape::line(vec![at(0.5, -5.5), at(-6.0, -5.5), at(-6.0, 5.5), at(0.5, 5.5)], stroke));
    painter.add(egui::Shape::line(vec![at(0.5, -5.5), at(2.0, -2.8), at(-0.5, 0.0), at(2.0, 2.8), at(0.5, 5.5)], stroke));
    painter.add(egui::Shape::dashed_line(&[at(0.5, -5.5), at(6.0, -5.5), at(6.0, 5.5), at(0.5, 5.5)], thin, 2.0 * s, 1.5 * s));
}

/// Local section: a view rectangle containing a wavy hatched breakout region.
pub fn view_local_section(painter: &Painter, c: Pos2, colour: Color32) {
    let s = scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, colour);
    let hatch = Stroke::new(1.0 * s, colour);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.add(egui::Shape::closed_line(vec![at(-6.5, -5.5), at(6.5, -5.5), at(6.5, 5.5), at(-6.5, 5.5)], stroke));
    let breakout = vec![at(-3.5, 0.0), at(-1.0, -3.5), at(3.5, -2.5), at(4.0, 2.0), at(1.0, 3.5), at(-2.5, 3.0)];
    painter.add(egui::Shape::closed_line(breakout, stroke));
    painter.line_segment([at(-2.0, 1.5), at(1.5, -2.0)], hatch);
    painter.line_segment([at(-0.5, 2.8), at(3.2, -0.9)], hatch);
}

/// Part break: two halves separated by a gap with zigzag break lines.
pub fn view_part_break(painter: &Painter, c: Pos2, colour: Color32) {
    let s = scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, colour);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    // Left half
    painter.add(egui::Shape::line(vec![at(-2.5, -4.5), at(-6.5, -4.5), at(-6.5, 4.5), at(-2.5, 4.5)], stroke));
    painter.add(egui::Shape::line(vec![at(-2.5, -5.8), at(-2.5, -1.8), at(-4.0, -0.5), at(-1.0, 0.8), at(-2.5, 2.0), at(-2.5, 5.8)], stroke));
    // Right half
    painter.add(egui::Shape::line(vec![at(2.5, -4.5), at(6.5, -4.5), at(6.5, 4.5), at(2.5, 4.5)], stroke));
    painter.add(egui::Shape::line(vec![at(2.5, -5.8), at(2.5, -1.8), at(1.0, -0.5), at(4.0, 0.8), at(2.5, 2.0), at(2.5, 5.8)], stroke));
}

/// Complex section: a stepped cutting-plane line with thick end bars and arrows.
pub fn view_complex_section(painter: &Painter, c: Pos2, colour: Color32) {
    let s = scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, colour);
    let thick = Stroke::new(2.4 * s, colour);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.line_segment([at(-6.0, -4.0), at(-2.0, -4.0)], thick);
    painter.add(egui::Shape::line(vec![at(-2.0, -4.0), at(-2.0, 0.0), at(2.0, 0.0), at(2.0, 4.0)], stroke));
    painter.line_segment([at(2.0, 4.0), at(6.0, 4.0)], thick);
    // Arrows pointing upward from thick bars
    painter.add(egui::Shape::convex_polygon(vec![at(-5.0, -7.0), at(-6.5, -4.6), at(-3.5, -4.6)], colour, Stroke::NONE));
    painter.add(egui::Shape::convex_polygon(vec![at(5.0, 1.0), at(3.5, 3.4), at(6.5, 3.4)], colour, Stroke::NONE));
}

/// Flat pattern view: unfolded sheet outline with dashed bend lines.
pub fn view_flat(painter: &Painter, c: Pos2, colour: Color32) {
    let s = scale(painter.ctx());
    let stroke = Stroke::new(1.5 * s, colour);
    let bend = Stroke::new(1.2 * s, colour);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.add(egui::Shape::closed_line(vec![at(-6.5, -4.5), at(6.5, -4.5), at(6.5, 4.5), at(-6.5, 4.5)], stroke));
    painter.add(egui::Shape::dashed_line(&[at(-2.2, -4.5), at(-2.2, 4.5)], bend, 2.0 * s, 1.5 * s));
    painter.add(egui::Shape::dashed_line(&[at(2.2, -4.5), at(2.2, 4.5)], bend, 2.0 * s, 1.5 * s));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_scale_scales_the_tile_and_drawing() {
        let ctx = egui::Context::default();
        assert_eq!(scale(&ctx), 1.0);
        let mut at_default = 0.0;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let r = tile(ui, "x", "x", false, true, |p, c, colour| paint(p, c, Icon::Done, colour));
            at_default = r.rect.width();
        });
        out.textures_delta.clear();
        assert!((at_default - ui_side_1x()).abs() < 0.01, "default tile side {at_default}");

        set_scale(&ctx, 2.0);
        assert_eq!(scale(&ctx), 2.0);
        let mut at_double = 0.0;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let r = tile(ui, "x", "x", false, true, |p, c, colour| paint(p, c, Icon::Done, colour));
            at_double = r.rect.width();
        });
        out.textures_delta.clear();
        assert!((at_double - at_default * 2.0).abs() < 0.01, "scaled tile side {at_double} from {at_default}");
    }

    fn ui_side_1x() -> f32 {
        let ctx = egui::Context::default();
        let mut side = 0.0;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            side = ui.spacing().interact_size.y.max(20.0);
        });
        out.textures_delta.clear();
        side
    }
}
