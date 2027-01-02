//! Interactive leader/note tool and technical requirement editors (ESKD 4.4).

use mcadr_drawing::dimension::{DimensionQualifier, DimensionRole, LinearDirection, NumberPlacement, SurfaceLink};
use mcadr_drawing::leader::{LeaderKind, LeaderShelfSide};
use mcadr_drawing::sheet::LeaderEnding;
use mcadr_model::drawing::DrawingPage;
use mcadr_model::drawing::automation::{BendCollisionTarget, HoleCollisionTarget, NormcontrolIssue, analyze_leaders_and_tt_normcontrol_with_lines};
use mcadr_model::drawing::dimensions::{Anchor, DimensionView, DrawingAnnotation, DrawingDimension, LeaderAnnotation, LeaderTarget, LeaderTipSpec};

use egui::{Color32, FontId, Pos2, Rect, Stroke, Vec2};

use crate::canvas::Canvas;
use crate::i18n::I18n;

use super::title_block_editor::{ACCENT_COLOR, DIM_COLOR, QUICK_SYMBOLS, char_to_byte};

pub(crate) const TECHNICAL_REQUIREMENT_TEMPLATES: [&str; 4] = [
    "* Размеры для справок.",
    "** Размеры, обеспечиваемые инструментом.",
    "Неуказанные предельные отклонения размеров: H14, h14, ±IT14/2.",
    "Острые кромки притупить.",
];

fn split_lines(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect()
}

fn view_at_with_tolerance(page: &DrawingPage, paper: [f64; 2], tolerance: f64) -> Option<DimensionView> {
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
    best.map(|(_, key)| key)
}

fn view_at(page: &DrawingPage, paper: [f64; 2]) -> Option<DimensionView> {
    view_at_with_tolerance(page, paper, 0.0).or_else(|| page.views.first().map(|view| view.key()))
}

fn point_segment_dist(point: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    if !(len_sq > 1e-12 && len_sq.is_finite()) {
        return libm::hypot(point[0] - a[0], point[1] - a[1]);
    }
    let t = (((point[0] - a[0]) * dx + (point[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
    libm::hypot(point[0] - (a[0] + t * dx), point[1] - (a[1] + t * dy))
}

struct ThicknessEdgePick {
    len_mm: f64,
    segment: [[f64; 2]; 2],
    dim: Option<([Anchor; 2], LinearDirection)>,
}

/// If `paper` clicks/hovers a straight contour edge on `view`, returns its model length, segment and anchors.
/// When `sheet_t` is given, prefers an edge whose model length matches `sheet_t` over longer adjacent edges at corners.
fn pick_thickness_edge(page: &DrawingPage, view: DimensionView, paper: [f64; 2], tolerance: f64, sheet_t: Option<f64>) -> Option<ThicknessEdgePick> {
    let geometry = page.dimension_views.get(&view)?;
    let view_scale = page.views.iter().find(|v| v.key() == view).map_or(1.0, |v| v.scale);
    let mut best_matching: Option<(f64, f64, [f64; 2], [f64; 2])> = None;
    let mut best_any: Option<(f64, f64, [f64; 2], [f64; 2])> = None;
    for (_, [a, b]) in geometry.straight_targets() {
        let dist = point_segment_dist(paper, a, b);
        if dist > tolerance {
            continue;
        }
        let paper_len = libm::hypot(b[0] - a[0], b[1] - a[1]);
        let model_len = paper_len * view_scale;
        if sheet_t.is_some_and(|t| (model_len - t).abs() <= 0.15) && best_matching.as_ref().is_none_or(|(best_d, ..)| dist < *best_d) {
            best_matching = Some((dist, model_len, a, b));
        }
        if best_any.as_ref().is_none_or(|(best_d, ..)| dist < *best_d) {
            best_any = Some((dist, model_len, a, b));
        }
    }
    let (_, model_len, a, b) = best_matching.or(best_any)?;
    let direction = if (a[0] - b[0]).abs() < 1e-4 {
        Some(LinearDirection::Vertical)
    } else if (a[1] - b[1]).abs() < 1e-4 {
        Some(LinearDirection::Horizontal)
    } else {
        None
    };
    let dim_pick = direction.and_then(|dir| {
        let axis = usize::from(dir == LinearDirection::Vertical);
        let other = 1 - axis;
        let find_anchor = |target_pt: [f64; 2]| -> Option<Anchor> {
            let mut best_a: Option<(f64, Anchor)> = None;
            for (id, kind, pts) in geometry.targets(dir) {
                if (pts[0][axis] - target_pt[axis]).abs() <= 0.15 {
                    let d = (pts[0][other] - target_pt[other]).abs();
                    if best_a.as_ref().is_none_or(|(bd, _)| d < *bd) {
                        best_a = Some((d, Anchor { id: format!("{id:?}"), kind }));
                    }
                }
            }
            best_a.map(|(_, anchor)| anchor)
        };
        let a0 = find_anchor(a)?;
        let a1 = find_anchor(b)?;
        (a0 != a1).then_some(([a0, a1], dir))
    });
    Some(ThicknessEdgePick { len_mm: model_len, segment: [a, b], dim: dim_pick })
}

fn target_at(page: &DrawingPage, view: DimensionView, paper: [f64; 2], scale: f32) -> LeaderTarget {
    let Some(geometry) = page.dimension_views.get(&view) else {
        return LeaderTarget::Point { point: paper };
    };
    let tolerance = 6.0 / f64::from(scale.max(f32::EPSILON));
    let mut best: Option<(f64, Anchor)> = None;
    for direction in [mcadr_drawing::dimension::LinearDirection::Horizontal, mcadr_drawing::dimension::LinearDirection::Vertical] {
        for (id, kind, points) in geometry.targets(direction) {
            let point = points[0];
            let distance = libm::hypot(point[0] - paper[0], point[1] - paper[1]);
            if best.as_ref().is_none_or(|(best, _)| distance < *best) {
                best = Some((distance, Anchor { id: format!("{id:?}"), kind }));
            }
        }
    }
    if let Some((distance, anchor)) = best
        && distance <= tolerance
    {
        return LeaderTarget::Contour { anchor };
    }
    if let Some([x, y, w, h]) = page.view_contour_rect(view)
        && paper[0] >= x
        && paper[0] <= x + w
        && paper[1] >= y
        && paper[1] <= y + h
        && let Some(face_id) = geometry.any_visible_face()
    {
        return LeaderTarget::Surface { face_id, point: paper };
    }
    LeaderTarget::Point { point: paper }
}

fn shelf_right_of_placement(shelf_side: LeaderShelfSide, tips: &[LeaderTipSpec], placement: [f64; 2]) -> bool {
    match shelf_side {
        LeaderShelfSide::Left => false,
        LeaderShelfSide::Right => true,
        LeaderShelfSide::Auto => {
            let mut sum = 0.0;
            let mut count = 0usize;
            for tip in tips {
                let point = match &tip.target {
                    LeaderTarget::Contour { .. } => continue,
                    LeaderTarget::Surface { point, .. } | LeaderTarget::Point { point } => *point,
                };
                if point.iter().all(|coordinate| coordinate.is_finite()) {
                    sum += point[0];
                    count += 1;
                }
            }
            count == 0 || sum / count as f64 <= placement[0]
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TwoRowFocus {
    Top,
    Bottom,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TwoRowAnchorSide {
    Left,
    Right,
    Center,
}

pub(crate) enum TwoRowOutcome {
    Continue,
    Commit,
    Cancel,
}

pub(crate) enum TwoRowMini<'a> {
    Leader {
        kind: &'a mut LeaderKind,
        shelf_side: &'a mut LeaderShelfSide,
        ending: &'a mut Option<LeaderEnding>,
    },
    Dimension {
        reference: Option<&'a mut bool>,
        role: Option<&'a mut DimensionRole>,
        qualifier: Option<&'a mut DimensionQualifier>,
        surface_link: Option<&'a mut SurfaceLink>,
        all_reference: bool,
        tolerance: Option<&'a mut super::tolerance::DimensionToleranceDraft>,
    },
}

/// Shared two-row inline editor used for leaders, dimensions and new leader creation.
/// Top field lies above the shelf/line, bottom field below it; the line between them is also
/// the visual separator/shelf.
pub(crate) struct TwoRowInlineEditor {
    pub(crate) top: String,
    pub(crate) bottom: String,
    focus: TwoRowFocus,
    pub(crate) focus_requested: bool,
    just_opened: bool,
    popup_open_prev: bool,
}

const TWO_ROW_FONT_SIZE: f32 = 13.0;
const TWO_ROW_MIN_WIDTH: f32 = 90.0;
const TWO_ROW_MAX_WIDTH: f32 = 260.0;
const TWO_ROW_TEXT_PADDING: f32 = 16.0;
const TWO_ROW_FRAME_MARGIN_X: f32 = 4.0;
const TWO_ROW_FRAME_MARGIN_Y: f32 = 2.0;
const TWO_ROW_SEPARATOR_HEIGHT: f32 = 6.0;
const TWO_ROW_LINE_ESTIMATE: f32 = 17.0;
const TWO_ROW_NOMINAL_ESTIMATE: f32 = 15.0;

impl TwoRowInlineEditor {
    pub(crate) fn new(top: String, bottom: String) -> Self {
        Self { top, bottom, focus: TwoRowFocus::Top, focus_requested: true, just_opened: true, popup_open_prev: false }
    }

    fn top_id() -> egui::Id {
        egui::Id::new("two-row-inline-top")
    }

    fn bottom_id() -> egui::Id {
        egui::Id::new("two-row-inline-bottom")
    }

    fn active_id(&self) -> egui::Id {
        match self.focus {
            TwoRowFocus::Top => Self::top_id(),
            TwoRowFocus::Bottom => Self::bottom_id(),
        }
    }

    fn char_count(text: &str) -> usize {
        text.chars().count()
    }

    fn cursor_at_start(&self, ctx: &egui::Context) -> bool {
        egui::TextEdit::load_state(ctx, self.active_id()).and_then(|state| state.cursor.char_range()).is_some_and(|range| {
            let start: usize = range.primary.index.min(range.secondary.index).into();
            let end: usize = range.primary.index.max(range.secondary.index).into();
            start == 0 && end == 0
        })
    }

    fn cursor_at_end(&self, ctx: &egui::Context) -> bool {
        let len = match self.focus {
            TwoRowFocus::Top => Self::char_count(&self.top),
            TwoRowFocus::Bottom => Self::char_count(&self.bottom),
        };
        egui::TextEdit::load_state(ctx, self.active_id()).and_then(|state| state.cursor.char_range()).is_some_and(|range| {
            let start: usize = range.primary.index.min(range.secondary.index).into();
            let end: usize = range.primary.index.max(range.secondary.index).into();
            start == len && end == len
        })
    }

    fn insert_symbol(&mut self, ctx: &egui::Context, snippet: &str) {
        let id = self.active_id();
        let (text, is_top) = match self.focus {
            TwoRowFocus::Top => (&mut self.top, true),
            TwoRowFocus::Bottom => (&mut self.bottom, false),
        };
        let inserted = if let Some(mut state) = egui::TextEdit::load_state(ctx, id)
            && let Some(range) = state.cursor.char_range()
        {
            let start: usize = range.primary.index.min(range.secondary.index).into();
            let end: usize = range.primary.index.max(range.secondary.index).into();
            let byte_start = char_to_byte(text, start);
            let byte_end = char_to_byte(text, end);
            text.replace_range(byte_start..byte_end, snippet);
            let new_idx = start + snippet.chars().count();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(new_idx))));
            state.store(ctx, id);
            true
        } else {
            false
        };
        if !inserted {
            let _ = is_top;
            text.push_str(snippet);
        }
        self.focus_requested = true;
    }

    fn switch_focus(&mut self) {
        self.focus = match self.focus {
            TwoRowFocus::Top => TwoRowFocus::Bottom,
            TwoRowFocus::Bottom => TwoRowFocus::Top,
        };
        self.focus_requested = true;
    }

    fn anchor_side_offset(side: TwoRowAnchorSide, card_width: f32) -> f32 {
        match side {
            TwoRowAnchorSide::Right => 0.0,
            TwoRowAnchorSide::Left => -card_width,
            TwoRowAnchorSide::Center => -card_width * 0.5,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        viewport: Rect,
        anchor: Pos2,
        side: TwoRowAnchorSide,
        nominal: Option<&str>,
        field_hints: (&str, &str),
        lang: &I18n,
        mini: &mut TwoRowMini<'_>,
    ) -> TwoRowOutcome {
        let ctx = ui.ctx().clone();
        if let Some(focused) = ui.memory(|memory| memory.focused()) {
            if focused == Self::top_id() {
                self.focus = TwoRowFocus::Top;
            } else if focused == Self::bottom_id() {
                self.focus = TwoRowFocus::Bottom;
            }
        }
        let (esc, commit, tab_next, tab_prev) = ui.input_mut(|input| {
            let shift_enter = input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. } if modifiers.shift
                )
            });
            let esc = input.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            let commit = !shift_enter && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            let tab_prev = input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab);
            let tab_next = !tab_prev && input.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
            (esc, commit, tab_next, tab_prev)
        });
        if esc {
            return TwoRowOutcome::Cancel;
        }
        if commit {
            return TwoRowOutcome::Commit;
        }
        if tab_next || tab_prev {
            self.switch_focus();
        }
        // Up/Down across the shared boundary: Down at the end of the top field enters the
        // bottom field, Up at the start of the bottom field returns to the top field.
        if self.focus == TwoRowFocus::Top
            && self.cursor_at_end(&ctx)
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown))
        {
            self.focus = TwoRowFocus::Bottom;
            self.focus_requested = true;
        } else if self.focus == TwoRowFocus::Bottom
            && self.cursor_at_start(&ctx)
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp))
        {
            self.focus = TwoRowFocus::Top;
            self.focus_requested = true;
        }

        let layout_font = FontId::proportional(TWO_ROW_FONT_SIZE);
        let measure = |text: &str| -> f32 {
            text.lines()
                .map(|line| ctx.fonts_mut(|fonts| fonts.layout_no_wrap(line.to_owned(), layout_font.clone(), Color32::PLACEHOLDER).size().x))
                .fold(0.0_f32, f32::max)
        };
        let inner_width = (measure(&self.top).max(measure(&self.bottom)) + TWO_ROW_TEXT_PADDING).clamp(TWO_ROW_MIN_WIDTH, TWO_ROW_MAX_WIDTH);
        let card_width = inner_width + 2.0 * TWO_ROW_FRAME_MARGIN_X;
        let nominal_height = if nominal.is_some() { TWO_ROW_NOMINAL_ESTIMATE } else { 0.0 };
        let line_center_offset = TWO_ROW_FRAME_MARGIN_Y + nominal_height + TWO_ROW_LINE_ESTIMATE + TWO_ROW_SEPARATOR_HEIGHT * 0.5;
        let card_height = line_center_offset + TWO_ROW_SEPARATOR_HEIGHT * 0.5 + TWO_ROW_LINE_ESTIMATE + TWO_ROW_FRAME_MARGIN_Y;
        let x = (anchor.x + Self::anchor_side_offset(side, card_width))
            .clamp(viewport.left() + 4.0, (viewport.right() - card_width - 4.0).max(viewport.left() + 4.0));
        let y = (anchor.y - line_center_offset).clamp(viewport.top() + 4.0, (viewport.bottom() - card_height - 4.0).max(viewport.top() + 4.0));
        let text_color = ui.visuals().text_color();
        let card_fill = ui.visuals().panel_fill;
        let mut clicked_symbol: Option<&'static str> = None;
        let mut card_rect = Rect::NOTHING;
        egui::Area::new(egui::Id::new("two-row-inline-editor")).order(egui::Order::Foreground).fade_in(false).fixed_pos(Pos2::new(x, y)).show(
            &ctx,
            |ui| {
                let frame = egui::Frame::NONE
                    .fill(card_fill)
                    .stroke(Stroke::new(1.0, ACCENT_COLOR))
                    .inner_margin(egui::Margin::symmetric(TWO_ROW_FRAME_MARGIN_X as i8, TWO_ROW_FRAME_MARGIN_Y as i8));
                let response = frame.show(ui, |ui| {
                    ui.set_min_width(inner_width);
                    ui.set_max_width(inner_width);
                    ui.spacing_mut().item_spacing = Vec2::new(3.0, 2.0);
                    if let Some(nominal) = nominal {
                        ui.label(egui::RichText::new(nominal).strong().size(11.5).color(text_color));
                    }
                    let top_resp = ui.add(
                        egui::TextEdit::multiline(&mut self.top)
                            .id(Self::top_id())
                            .font(layout_font.clone())
                            .text_color(text_color)
                            .margin(egui::Margin::ZERO)
                            .frame(egui::Frame::NONE)
                            .desired_rows(1)
                            .desired_width(inner_width)
                            .hint_text(field_hints.0),
                    );
                    if self.focus_requested && self.focus == TwoRowFocus::Top {
                        top_resp.request_focus();
                        self.focus_requested = false;
                    }
                    let (separator_rect, _) = ui.allocate_exact_size(Vec2::new(inner_width, TWO_ROW_SEPARATOR_HEIGHT), egui::Sense::hover());
                    let line_y = separator_rect.center().y;
                    ui.painter().line_segment(
                        [Pos2::new(separator_rect.left(), line_y), Pos2::new(separator_rect.right(), line_y)],
                        Stroke::new(1.0, ACCENT_COLOR),
                    );
                    let bottom_resp = ui.add(
                        egui::TextEdit::multiline(&mut self.bottom)
                            .id(Self::bottom_id())
                            .font(layout_font.clone())
                            .text_color(text_color)
                            .margin(egui::Margin::ZERO)
                            .frame(egui::Frame::NONE)
                            .desired_rows(1)
                            .desired_width(inner_width)
                            .hint_text(field_hints.1),
                    );
                    if self.focus_requested && self.focus == TwoRowFocus::Bottom {
                        bottom_resp.request_focus();
                        self.focus_requested = false;
                    }
                });
                card_rect = response.response.rect;
            },
        );
        let max_mini_width = (viewport.width() - 8.0).clamp(120.0, 520.0);
        let mini_below = card_rect.bottom() + 30.0 <= viewport.bottom() - 4.0;
        let mini_x = card_rect.left().clamp(viewport.left() + 4.0, (viewport.right() - max_mini_width - 4.0).max(viewport.left() + 4.0));
        let mini_pos = if mini_below { Pos2::new(mini_x, card_rect.bottom() + 2.0) } else { Pos2::new(mini_x, card_rect.top() - 2.0) };
        let mini_pivot = if mini_below { egui::Align2::LEFT_TOP } else { egui::Align2::LEFT_BOTTOM };
        let mini_fill = ui.visuals().panel_fill;
        let mini_stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        let mut mini_rect = Rect::NOTHING;
        egui::Area::new(egui::Id::new("two-row-inline-mini"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .pivot(mini_pivot)
            .fixed_pos(mini_pos)
            .show(&ctx, |ui| {
                let frame = egui::Frame::NONE.fill(mini_fill).stroke(mini_stroke).inner_margin(egui::Margin::symmetric(4, 2));
                let response = frame.show(ui, |ui| {
                    ui.set_max_width(max_mini_width - 8.0);
                    ui.spacing_mut().item_spacing = Vec2::new(3.0, 2.0);
                    ui.horizontal_wrapped(|ui| {
                        for &(symbol, name) in QUICK_SYMBOLS {
                            if ui.add(egui::Button::new(symbol).small()).on_hover_text(name).clicked() {
                                clicked_symbol = Some(symbol);
                            }
                        }
                        match mini {
                            TwoRowMini::Leader { kind, shelf_side, ending } => {
                                ui.label(lang.t("drawing-leader-tool-kind", "Kind"));
                                egui::ComboBox::from_id_salt("two-row-leader-kind")
                                    .width(76.0)
                                    .selected_text(match *kind {
                                        LeaderKind::Note => lang.t("drawing-leader-kind-note", "Note"),
                                        LeaderKind::Position => lang.t("drawing-leader-kind-position", "Position"),
                                    })
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(*kind, LeaderKind::Note, lang.t("drawing-leader-kind-note", "Note"));
                                        ui.selectable_value(*kind, LeaderKind::Position, lang.t("drawing-leader-kind-position", "Position"));
                                    });
                                ui.label(lang.t("drawing-leader-tool-side", "Shelf side"));
                                egui::ComboBox::from_id_salt("two-row-leader-side")
                                    .width(64.0)
                                    .selected_text(match *shelf_side {
                                        LeaderShelfSide::Auto => lang.t("drawing-leader-side-auto", "Auto"),
                                        LeaderShelfSide::Left => lang.t("drawing-leader-side-left", "Left"),
                                        LeaderShelfSide::Right => lang.t("drawing-leader-side-right", "Right"),
                                    })
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(*shelf_side, LeaderShelfSide::Auto, lang.t("drawing-leader-side-auto", "Auto"));
                                        ui.selectable_value(*shelf_side, LeaderShelfSide::Left, lang.t("drawing-leader-side-left", "Left"));
                                        ui.selectable_value(*shelf_side, LeaderShelfSide::Right, lang.t("drawing-leader-side-right", "Right"));
                                    });
                                ui.label(lang.t("drawing-leader-tool-ending", "Ending"));
                                let ending_label = match *ending {
                                    None => lang.t("drawing-leader-ending-auto", "Auto by support"),
                                    Some(LeaderEnding::Arrow) => lang.t("drawing-settings-leader-ending-arrow", "Arrow"),
                                    Some(LeaderEnding::Dot) => lang.t("drawing-settings-mark-dot", "Dot"),
                                    Some(LeaderEnding::None) => lang.t("drawing-settings-leader-ending-none", "None"),
                                };
                                egui::ComboBox::from_id_salt("two-row-leader-ending").width(96.0).selected_text(ending_label).show_ui(ui, |ui| {
                                    ui.selectable_value(*ending, None, lang.t("drawing-leader-ending-auto", "Auto by support"));
                                    ui.selectable_value(*ending, Some(LeaderEnding::Arrow), lang.t("drawing-settings-leader-ending-arrow", "Arrow"));
                                    ui.selectable_value(*ending, Some(LeaderEnding::Dot), lang.t("drawing-settings-mark-dot", "Dot"));
                                    ui.selectable_value(*ending, Some(LeaderEnding::None), lang.t("drawing-settings-leader-ending-none", "None"));
                                });
                            }
                            TwoRowMini::Dimension { reference, role, qualifier, surface_link, all_reference, tolerance: _ } => {
                                if let Some(reference) = reference {
                                    let response = ui.checkbox(reference, lang.t("drawing-inline-reference", "Reference (*)"));
                                    if *all_reference {
                                        response.on_hover_text(lang.t(
                                            "drawing-inline-reference-all-mode",
                                            "All-reference sheet mode is on: the * mark is not drawn on the number.",
                                        ));
                                    } else {
                                        response.on_hover_text(lang.t("add-reference-hint", "Measured, constrains nothing"));
                                    }
                                }
                                if let Some(role) = role {
                                    ui.label(lang.t("drawing-inline-role", "Role"));
                                    let selected = match *role {
                                        DimensionRole::Working => lang.t("drawing-role-working", "Working"),
                                        DimensionRole::Overall => lang.t("drawing-role-overall", "Overall"),
                                        DimensionRole::Mounting => lang.t("drawing-role-mounting", "Mounting"),
                                        DimensionRole::Mating => lang.t("drawing-role-mating", "Mating"),
                                    };
                                    egui::ComboBox::from_id_salt("two-row-dimension-role").width(110.0).selected_text(selected).show_ui(ui, |ui| {
                                        for (value, label) in [
                                            (DimensionRole::Working, lang.t("drawing-role-working", "Working")),
                                            (DimensionRole::Overall, lang.t("drawing-role-overall", "Overall")),
                                            (DimensionRole::Mounting, lang.t("drawing-role-mounting", "Mounting")),
                                            (DimensionRole::Mating, lang.t("drawing-role-mating", "Mating")),
                                        ] {
                                            ui.selectable_value(&mut **role, value, label);
                                        }
                                    });
                                }
                                if let Some(qualifier) = qualifier {
                                    ui.label(lang.t("drawing-inline-qualifier", "Qualifier"));
                                    let selected = match *qualifier {
                                        DimensionQualifier::None => lang.t("drawing-qualifier-none", "Normal"),
                                        DimensionQualifier::Approximate => lang.t("drawing-qualifier-approximate", "Machining zone (≈)"),
                                        DimensionQualifier::ToolControlled => lang.t("drawing-qualifier-tool", "Tool-controlled"),
                                        DimensionQualifier::FittingAllowance => lang.t("drawing-qualifier-fitting", "Fitting allowance"),
                                    };
                                    egui::ComboBox::from_id_salt("two-row-dimension-qualifier").width(160.0).selected_text(selected).show_ui(
                                        ui,
                                        |ui| {
                                            for (value, label) in [
                                                (DimensionQualifier::None, lang.t("drawing-qualifier-none", "Normal")),
                                                (DimensionQualifier::Approximate, lang.t("drawing-qualifier-approximate", "Machining zone (≈)")),
                                                (DimensionQualifier::ToolControlled, lang.t("drawing-qualifier-tool", "Tool-controlled")),
                                                (DimensionQualifier::FittingAllowance, lang.t("drawing-qualifier-fitting", "Fitting allowance")),
                                            ] {
                                                ui.selectable_value(&mut **qualifier, value, label);
                                            }
                                        },
                                    );
                                }
                                if let Some(link) = surface_link {
                                    ui.label(lang.t("drawing-inline-surface-link", "Surfaces"));
                                    let selected = match *link {
                                        SurfaceLink::Unspecified => lang.t("drawing-surface-link-unspecified", "Not set"),
                                        SurfaceLink::MachinedToMachined => lang.t("drawing-surface-link-machined", "Machined — machined"),
                                        SurfaceLink::UnmachinedToUnmachined => lang.t("drawing-surface-link-unmachined", "Unmachined — unmachined"),
                                        SurfaceLink::MachinedToUnmachined => lang.t("drawing-surface-link-mixed", "Machined — unmachined (4.15)"),
                                    };
                                    egui::ComboBox::from_id_salt("two-row-dimension-surface-link").width(180.0).selected_text(selected).show_ui(
                                        ui,
                                        |ui| {
                                            for (value, label) in [
                                                (SurfaceLink::Unspecified, lang.t("drawing-surface-link-unspecified", "Not set")),
                                                (SurfaceLink::MachinedToMachined, lang.t("drawing-surface-link-machined", "Machined — machined")),
                                                (
                                                    SurfaceLink::UnmachinedToUnmachined,
                                                    lang.t("drawing-surface-link-unmachined", "Unmachined — unmachined"),
                                                ),
                                                (
                                                    SurfaceLink::MachinedToUnmachined,
                                                    lang.t("drawing-surface-link-mixed", "Machined — unmachined (4.15)"),
                                                ),
                                            ] {
                                                ui.selectable_value(&mut **link, value, label);
                                            }
                                        },
                                    );
                                }
                            }
                        }
                    });
                    if let TwoRowMini::Dimension { tolerance, .. } = mini
                        && let Some(tolerance) = tolerance.as_deref_mut()
                    {
                        tolerance.show(ui, lang);
                    }
                });
                mini_rect = response.response.rect;
            });
        if let Some(symbol) = clicked_symbol {
            self.insert_symbol(&ctx, symbol);
        }
        let pointer_clicked = !self.just_opened && ui.input(|input| input.pointer.primary_clicked());
        let click_pos = ui.input(|input| input.pointer.interact_pos());
        let any_popup_now = egui::Popup::is_any_open(ui.ctx());
        let clicked_outside = pointer_clicked
            && !self.popup_open_prev
            && !any_popup_now
            && click_pos.is_some_and(|pos| !card_rect.contains(pos) && !mini_rect.contains(pos) && viewport.contains(pos));
        self.popup_open_prev = any_popup_now;
        self.just_opened = false;
        if clicked_outside { TwoRowOutcome::Commit } else { TwoRowOutcome::Continue }
    }
}

#[derive(Default)]
pub(crate) struct LeaderTool {
    pub(crate) sheet_name: String,
    pub(crate) view: Option<DimensionView>,
    pub(crate) tips: Vec<LeaderTipSpec>,
    pub(crate) placement: Option<[f64; 2]>,
    pub(crate) kind: LeaderKind,
    pub(crate) shelf_side: LeaderShelfSide,
    pub(crate) ending: Option<LeaderEnding>,
    pub(crate) add_pointer: bool,
    /// Dedicated GOST 2.307 cl. 5.38 sheet-thickness callout mode (`s<t>` + two no-removal signs at 1/3).
    pub(crate) thickness_callout: bool,
    /// When smart thickness tool (`T`) clicked a contour edge equal to sheet thickness, holds the
    /// pending linear thickness dimension (`no_removal: true`) waiting for placement click or Space.
    pub(crate) pending_thickness_dim: Option<(DimensionView, [Anchor; 2], LinearDirection)>,
    inline: TwoRowInlineEditor,
}

pub(crate) enum LeaderToolEditorOutcome {
    Commit(LeaderAnnotation),
    Cancel,
}

#[allow(clippy::large_enum_variant)]
pub(crate) enum LeaderEditorOutcome {
    Continue,
    Commit(DrawingAnnotation),
    Cancel,
}

#[allow(clippy::large_enum_variant)]
pub(crate) enum DimensionEditorOutcome {
    Continue,
    Commit(DrawingAnnotation),
    Cancel,
}

pub(crate) enum RequirementsOutcome {
    Continue,
    Commit(Vec<String>),
    Cancel,
    SetAllReference(bool),
    SyncReference,
}

impl Default for TwoRowInlineEditor {
    fn default() -> Self {
        Self::new(String::new(), String::new())
    }
}

impl LeaderTool {
    pub(crate) fn new(sheet_name: String) -> Self {
        Self {
            sheet_name,
            view: None,
            tips: Vec::new(),
            placement: None,
            kind: LeaderKind::Note,
            shelf_side: LeaderShelfSide::Auto,
            ending: None,
            add_pointer: false,
            thickness_callout: false,
            pending_thickness_dim: None,
            inline: TwoRowInlineEditor::new(String::new(), String::new()),
        }
    }

    pub(crate) fn new_thickness(sheet_name: String) -> Self {
        Self { ending: Some(LeaderEnding::Dot), thickness_callout: true, ..Self::new(sheet_name) }
    }

    pub(crate) fn sheet_matches(&self, name: &str) -> bool {
        self.sheet_name.is_empty() || self.sheet_name == name
    }

    pub(crate) fn editor_active(&self) -> bool {
        self.placement.is_some()
    }

    pub(crate) fn view(&self) -> Option<DimensionView> {
        self.view
    }

    pub(crate) fn pointer_count(&self) -> usize {
        self.tips.len()
    }

    pub(crate) fn placement(&self) -> Option<[f64; 2]> {
        self.placement
    }

    pub(crate) fn reset_current(&mut self) {
        self.view = None;
        self.tips.clear();
        self.placement = None;
        self.add_pointer = false;
        self.pending_thickness_dim = None;
        self.inline = TwoRowInlineEditor::new(String::new(), String::new());
    }

    pub(crate) fn has_pending_thickness_dim(&self) -> bool {
        self.pending_thickness_dim.is_some()
    }

    /// Paper-space segment of a hovered edge matching sheet thickness (for hover highlight in `T` mode).
    pub(crate) fn hovered_thickness_edge(&self, page: &DrawingPage, paper: [f64; 2], scale: f32) -> Option<[[f64; 2]; 2]> {
        if !self.thickness_callout || self.pending_thickness_dim.is_some() || !self.tips.is_empty() {
            return None;
        }
        let sheet_t = page.detected_sheet_thickness_mm()?;
        let tolerance = 6.0 / f64::from(scale.max(f32::EPSILON));
        let view = view_at_with_tolerance(page, paper, tolerance)?;
        let pick = pick_thickness_edge(page, view, paper, tolerance, Some(sheet_t))?;
        ((pick.len_mm - sheet_t).abs() <= 0.15 && pick.dim.is_some()).then_some(pick.segment)
    }

    pub(crate) fn thickness_dim_at(&self, placement: [f64; 2]) -> Option<DrawingAnnotation> {
        let (view, anchors, direction) = self.pending_thickness_dim.clone()?;
        Some(DrawingAnnotation::Linear(DrawingDimension {
            view,
            anchors,
            direction,
            placement,
            square: false,
            from_zero: false,
            reference: false,
            role: DimensionRole::Working,
            qualifier: DimensionQualifier::None,
            no_removal: true,
            label_offset: None,
            number_placement: NumberPlacement::Auto,
            note: None,
            note_below: None,
            surface_link: SurfaceLink::Unspecified,
            tolerance: None,
        }))
    }

    pub(crate) fn click(&mut self, page: &DrawingPage, paper: [f64; 2], shift: bool, scale: f32) -> bool {
        if self.sheet_name.is_empty() {
            self.sheet_name = page.name.clone();
        }
        if self.pending_thickness_dim.is_some() {
            self.placement = Some(paper);
            return true;
        }
        let tolerance = 6.0 / f64::from(scale.max(f32::EPSILON));
        if self.view.is_none() {
            self.view = if self.thickness_callout { view_at_with_tolerance(page, paper, tolerance) } else { view_at(page, paper) };
        }
        let Some(view) = self.view else { return false };
        if self.tips.is_empty() || self.add_pointer || shift {
            if self.thickness_callout {
                let sheet_t = page.detected_sheet_thickness_mm();
                if let Some(pick) = pick_thickness_edge(page, view, paper, tolerance, sheet_t) {
                    let Some(sheet_t) = sheet_t else { return false };
                    if (pick.len_mm - sheet_t).abs() <= 0.15
                        && let Some((anchors, direction)) = pick.dim
                    {
                        self.pending_thickness_dim = Some((view, anchors, direction));
                        return true;
                    }
                    // Clicked a contour edge whose length does NOT equal sheet thickness: reject.
                    self.view = None;
                    return false;
                }
                let inside =
                    page.view_contour_rect(view).is_some_and(|[x, y, w, h]| paper[0] >= x && paper[0] <= x + w && paper[1] >= y && paper[1] <= y + h);
                if !inside {
                    self.view = None;
                    return false;
                }
                let target = if let Some(geometry) = page.dimension_views.get(&view)
                    && let Some(face_id) = geometry.any_visible_face()
                {
                    LeaderTarget::Surface { face_id, point: paper }
                } else {
                    LeaderTarget::Point { point: paper }
                };
                self.tips.push(LeaderTipSpec { target, ending: self.ending, bend: None });
                self.add_pointer = false;
                return true;
            }
            let target = target_at(page, view, paper, scale);
            self.tips.push(LeaderTipSpec { target, ending: self.ending, bend: None });
            self.add_pointer = false;
            return true;
        }
        self.placement = Some(paper);
        let initial_top = if self.thickness_callout {
            page.detected_sheet_thickness_mm().map(mcadr_model::drawing::dimensions::format_sheet_thickness_label).unwrap_or_else(|| "s".into())
        } else {
            String::new()
        };
        self.inline = TwoRowInlineEditor::new(initial_top, String::new());
        true
    }

    pub(crate) fn annotation(&self) -> Option<LeaderAnnotation> {
        let view = self.view?;
        let placement = self.placement?;
        if self.tips.is_empty() {
            return None;
        }
        let mut tips = self.tips.clone();
        for tip in &mut tips {
            tip.ending = self.ending;
        }
        Some(LeaderAnnotation {
            view,
            tips,
            kind: self.kind,
            text_above: split_lines(&self.inline.top),
            text_below: split_lines(&self.inline.bottom),
            placement,
            shelf_side: self.shelf_side,
            thickness_callout: self.thickness_callout,
        })
    }

    /// Live rubber-band preview for the first pointer while the shelf position has not been
    /// fixed yet: the leader line stretches from every chosen tip to the cursor with a short shelf.
    pub(crate) fn preview_annotation(&self, hover_paper: [f64; 2]) -> Option<LeaderAnnotation> {
        if self.placement.is_some() || self.tips.is_empty() {
            return None;
        }
        let view = self.view?;
        let mut tips = self.tips.clone();
        for tip in &mut tips {
            tip.ending = self.ending;
        }
        Some(LeaderAnnotation {
            view,
            tips,
            kind: self.kind,
            text_above: Vec::new(),
            text_below: Vec::new(),
            placement: hover_paper,
            shelf_side: self.shelf_side,
            thickness_callout: self.thickness_callout,
        })
    }

    pub(crate) fn preview_drawing_annotation(&self, hover_paper: [f64; 2]) -> Option<DrawingAnnotation> {
        if self.pending_thickness_dim.is_some() {
            return self.thickness_dim_at(hover_paper);
        }
        self.preview_annotation(hover_paper).map(DrawingAnnotation::Leader)
    }

    pub(crate) fn show_inline_editor(
        &mut self,
        ui: &mut egui::Ui,
        viewport: Rect,
        canvas: &Canvas,
        lang: &I18n,
        page: &DrawingPage,
    ) -> Option<LeaderToolEditorOutcome> {
        let placement = self.placement?;
        let anchor = canvas.screen(viewport, [page.sheet.origin_x_mm + placement[0], placement[1]]);
        let side = if shelf_right_of_placement(self.shelf_side, &self.tips, placement) { TwoRowAnchorSide::Right } else { TwoRowAnchorSide::Left };
        let hints = (lang.t("drawing-leader-tool-text-above", "Text above"), lang.t("drawing-leader-tool-text-below", "Text below"));
        let mut mini = TwoRowMini::Leader { kind: &mut self.kind, shelf_side: &mut self.shelf_side, ending: &mut self.ending };
        match self.inline.show(ui, viewport, anchor, side, None, hints, lang, &mut mini) {
            TwoRowOutcome::Continue => None,
            TwoRowOutcome::Commit => self.annotation().map(LeaderToolEditorOutcome::Commit),
            TwoRowOutcome::Cancel => Some(LeaderToolEditorOutcome::Cancel),
        }
    }
}

pub(crate) struct LeaderEditor {
    pub(crate) page_index: usize,
    pub(crate) original: DrawingAnnotation,
    anchor_mm: [f64; 2],
    side: TwoRowAnchorSide,
    kind: LeaderKind,
    shelf_side: LeaderShelfSide,
    ending: Option<LeaderEnding>,
    inline: TwoRowInlineEditor,
}

impl LeaderEditor {
    pub(crate) fn open(page: &DrawingPage, page_index: usize, index: usize, annotation: &DrawingAnnotation) -> Option<Self> {
        let DrawingAnnotation::Leader(leader) = annotation else { return None };
        let ending = leader.tips.first().and_then(|tip| tip.ending);
        let all_same = leader.tips.iter().all(|tip| tip.ending == ending);
        let mark = page.dimension_label(index);
        let anchor_mm = mark.map_or([page.sheet.origin_x_mm + leader.placement[0], leader.placement[1]], |mark| {
            [mark.center[0] + page.sheet.origin_x_mm, mark.center[1]]
        });
        let right = shelf_right_of_placement(leader.shelf_side, &leader.tips, leader.placement);
        Some(Self {
            page_index,
            original: annotation.clone(),
            anchor_mm,
            side: if right { TwoRowAnchorSide::Right } else { TwoRowAnchorSide::Left },
            kind: leader.kind,
            shelf_side: leader.shelf_side,
            ending: all_same.then_some(ending).flatten(),
            inline: TwoRowInlineEditor::new(leader.text_above.join("\n"), leader.text_below.join("\n")),
        })
    }

    pub(crate) fn updated(&self) -> Option<DrawingAnnotation> {
        let mut updated = self.original.clone();
        let DrawingAnnotation::Leader(leader) = &mut updated else { return None };
        leader.text_above = split_lines(&self.inline.top);
        leader.text_below = split_lines(&self.inline.bottom);
        leader.kind = self.kind;
        leader.shelf_side = self.shelf_side;
        for tip in &mut leader.tips {
            tip.ending = self.ending;
        }
        Some(updated)
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, viewport: Rect, canvas: &Canvas, lang: &I18n) -> LeaderEditorOutcome {
        let anchor = canvas.screen(viewport, self.anchor_mm);
        let hints = (lang.t("drawing-leader-tool-text-above", "Text above"), lang.t("drawing-leader-tool-text-below", "Text below"));
        let mut mini = TwoRowMini::Leader { kind: &mut self.kind, shelf_side: &mut self.shelf_side, ending: &mut self.ending };
        match self.inline.show(ui, viewport, anchor, self.side, None, hints, lang, &mut mini) {
            TwoRowOutcome::Continue => LeaderEditorOutcome::Continue,
            TwoRowOutcome::Commit => self.updated().map_or(LeaderEditorOutcome::Continue, LeaderEditorOutcome::Commit),
            TwoRowOutcome::Cancel => LeaderEditorOutcome::Cancel,
        }
    }
}

pub(crate) struct DimensionEditor {
    pub(crate) page_index: usize,
    pub(crate) original: DrawingAnnotation,
    anchor_mm: [f64; 2],
    nominal: String,
    reference: Option<bool>,
    role: Option<DimensionRole>,
    qualifier: Option<DimensionQualifier>,
    surface_link: Option<SurfaceLink>,
    all_reference: bool,
    pub(crate) tolerance: Option<super::tolerance::DimensionToleranceDraft>,
    inline: TwoRowInlineEditor,
}

impl DimensionEditor {
    pub(crate) fn open(page: &DrawingPage, page_index: usize, annotation_index: usize, original: DrawingAnnotation, nominal: String) -> Self {
        let anchor_mm =
            page.dimension_label(annotation_index).map_or([page.sheet.origin_x_mm + original.placement()[0], original.placement()[1]], |mark| {
                [mark.center[0] + page.sheet.origin_x_mm, mark.center[1]]
            });
        let reference = original.reference();
        let role = original.role();
        let qualifier = original.qualifier();
        let surface_link = original.surface_link();
        let all_reference = page.all_dimensions_reference;
        let nominal_mm = page.annotation_nominal_mm(&original).or_else(|| parse_nominal_label(&nominal));
        let tolerance = original.supports_tolerance().then(|| {
            super::tolerance::DimensionToleranceDraft::new(original.tolerance(), nominal_mm, matches!(original, DrawingAnnotation::Angular(_)))
        });
        let inline = TwoRowInlineEditor::new(original.note().unwrap_or("").to_owned(), original.note_below().unwrap_or("").to_owned());
        Self { page_index, original, anchor_mm, nominal, reference, role, qualifier, surface_link, all_reference, tolerance, inline }
    }

    pub(crate) fn updated(&self) -> DrawingAnnotation {
        let top = self.inline.top.trim();
        let bottom = self.inline.bottom.trim();
        let mut updated =
            self.original.with_note((!top.is_empty()).then(|| top.to_owned())).with_note_below((!bottom.is_empty()).then(|| bottom.to_owned()));
        if let Some(reference) = self.reference {
            updated.set_reference(reference);
        }
        if let Some(role) = self.role {
            updated.set_role(role);
        }
        if let Some(qualifier) = self.qualifier {
            updated.set_qualifier(qualifier);
        }
        if let Some(surface_link) = self.surface_link {
            updated.set_surface_link(surface_link);
        }
        if self.original.supports_tolerance() {
            super::tolerance::apply_tolerance_draft(&mut updated, self.tolerance.as_ref());
        }
        updated
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, viewport: Rect, canvas: &Canvas, lang: &I18n) -> DimensionEditorOutcome {
        let anchor = canvas.screen(viewport, self.anchor_mm);
        let hints = (lang.t("drawing-inline-note-top", "Dimension note"), lang.t("drawing-inline-note-bottom", "Text below the dimension line"));
        let mut mini = TwoRowMini::Dimension {
            reference: self.reference.as_mut(),
            role: self.role.as_mut(),
            qualifier: self.qualifier.as_mut(),
            surface_link: self.surface_link.as_mut(),
            all_reference: self.all_reference,
            tolerance: self.tolerance.as_mut(),
        };
        match self.inline.show(ui, viewport, anchor, TwoRowAnchorSide::Center, Some(&self.nominal), hints, lang, &mut mini) {
            TwoRowOutcome::Continue => DimensionEditorOutcome::Continue,
            TwoRowOutcome::Commit => {
                if self.tolerance.as_ref().is_some_and(|tolerance| tolerance.validation_error().is_some()) {
                    DimensionEditorOutcome::Continue
                } else {
                    DimensionEditorOutcome::Commit(self.updated())
                }
            }
            TwoRowOutcome::Cancel => DimensionEditorOutcome::Cancel,
        }
    }
}

fn parse_nominal_label(text: &str) -> Option<f64> {
    let filtered: String = text.chars().filter(|c| c.is_ascii_digit() || *c == ',' || *c == '.').collect();
    if filtered.is_empty() {
        return None;
    }
    filtered.replace(',', ".").parse().ok()
}

const TOOLBAR_HEIGHT_PX: f32 = 92.0;

fn technical_requirements_area(page: &DrawingPage) -> [f64; 4] {
    let frame = page.sheet.frame;
    let (x, y, w, h) = if !page.tech_req_rects.is_empty() {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut max_column_w = 0.0_f64;
        for rect in &page.tech_req_rects {
            min_x = min_x.min(rect.x);
            min_y = min_y.min(rect.y);
            max_x = max_x.max(rect.x + rect.w);
            max_y = max_y.max(rect.y + rect.h);
            max_column_w = max_column_w.max(rect.w);
        }
        let x0 = (min_x - 4.0).max(frame.x);
        let y0 = (min_y - 3.0).max(frame.y);
        let x1 = (max_x + 4.0).min(frame.x + frame.w);
        let y1 = (max_y + 3.0).min(frame.y + frame.h);
        let width = (x1 - x0).max(max_column_w);
        (x0, y0, width, (y1 - y0).max(12.0))
    } else if let Some([tx, ty, tw, th]) = page.title_block_rect {
        let width = tw.clamp(40.0, 185.0);
        let height = 40.0_f64.min((frame.y + frame.h - (ty + th)).max(12.0));
        let x = tx + tw - width;
        let y = (ty + th + 2.0).min(frame.y + frame.h - height);
        (x, y, width, height)
    } else {
        let width = 185.0_f64.min(frame.w.max(1.0));
        let height = 40.0_f64.min(frame.h.max(1.0));
        (frame.x + frame.w - width - 2.0, frame.y + frame.h - height - 2.0, width, height)
    };
    [page.sheet.origin_x_mm + x, y, w, h]
}

pub(crate) fn normcontrol_issue_text(lang: &I18n, issue: &NormcontrolIssue) -> String {
    match issue {
        NormcontrolIssue::MissingReferenceNote => {
            lang.t("drawing-tr-issue-missing-ref", "The sheet has * reference dimensions, but TT lacks the * note.").to_owned()
        }
        NormcontrolIssue::DanglingReferenceNote => {
            lang.t("drawing-tr-issue-dangling-ref", "TT has a * reference note, but the sheet has no * dimensions.").to_owned()
        }
        NormcontrolIssue::MissingControlledNote => {
            lang.t("drawing-tr-issue-missing-ctrl", "The sheet has ** controlled dimensions, but TT lacks the ** note.").to_owned()
        }
        NormcontrolIssue::DanglingControlledNote => {
            lang.t("drawing-tr-issue-dangling-ctrl", "TT has a ** controlled note, but the sheet has no ** dimensions.").to_owned()
        }
        NormcontrolIssue::DanglingLetterLink { letter, line_index } => lang.f(
            "drawing-tr-issue-letter",
            "TT line { $line } refers to designation { $letter }, which is not on the sheet.",
            &[("line", &(line_index + 1).to_string()), ("letter", letter)],
        ),
        NormcontrolIssue::LeaderIntersection { first_annotation, second_annotation } => lang.f(
            "drawing-tr-issue-intersection",
            "Leaders { $first } and { $second } intersect.",
            &[("first", &(first_annotation + 1).to_string()), ("second", &(second_annotation + 1).to_string())],
        ),
        NormcontrolIssue::BendCalloutMissingRow { key, order } => lang.f(
            "drawing-tr-issue-bend-callout-row",
            "Bend callout { $order } ({ $key }) has no row in the bend table.",
            &[("order", &order.to_string()), ("key", key)],
        ),
        NormcontrolIssue::BendTableRowMissingCallout { key, order_label } => lang.f(
            "drawing-tr-issue-bend-row-callout",
            "Bend table row { $order } ({ $key }) has no callout on the sheet.",
            &[("order", order_label), ("key", key)],
        ),
        NormcontrolIssue::BendNumberMismatch { key, callout_order, row_order_label } => lang.f(
            "drawing-tr-issue-bend-number",
            "Bend callout { $order } ({ $key }) does not match bend table row { $row }.",
            &[("order", &callout_order.to_string()), ("key", key), ("row", row_order_label)],
        ),
        NormcontrolIssue::BendLsCountMismatch { shown, expected } => lang.f(
            "drawing-tr-issue-bend-ls-count",
            "Bend summary callout shows { $shown }, expected { $expected }.",
            &[("shown", &shown.to_string()), ("expected", &expected.to_string())],
        ),
        NormcontrolIssue::BendLsCalloutMissing => {
            lang.t("drawing-tr-issue-bend-ls-missing", "The sheet has bends, but the ЛС (N) callout is missing.").to_owned()
        }
        NormcontrolIssue::BendTableAngleMismatch { key, order_label, shown, expected } => lang.f(
            "drawing-tr-issue-bend-angle",
            "Bend table angle for row { $order } ({ $key }) is { $shown }, expected { $expected }.",
            &[("order", order_label), ("key", key), ("shown", shown), ("expected", expected)],
        ),
        NormcontrolIssue::BendAngleEndViewMismatch { key, order_label, table_angle, end_view_angle } => lang.f(
            "drawing-tr-issue-bend-end-view-angle",
            "Bend table angle for row { $order } ({ $key }) is { $table }, but the end view shows { $view }.",
            &[("order", order_label), ("key", key), ("table", table_angle), ("view", end_view_angle)],
        ),
        NormcontrolIssue::BendCalloutCollision { key, target } => {
            let target_text = match target {
                BendCollisionTarget::Dimension(index) => {
                    lang.f("drawing-tr-issue-bend-target-dimension", "dimension { $index }", &[("index", &(index + 1).to_string())])
                }
                BendCollisionTarget::Contour => lang.t("drawing-tr-issue-bend-target-contour", "contour").to_owned(),
                BendCollisionTarget::BendTable => lang.t("drawing-tr-issue-bend-target-table", "bend table").to_owned(),
            };
            lang.f("drawing-tr-issue-bend-collision", "Bend callout { $key } collides with { $target }.", &[("key", key), ("target", &target_text)])
        }
        NormcontrolIssue::BendCalloutOverlap { first, second } => {
            lang.f("drawing-tr-issue-bend-overlap", "Bend callouts { $first } and { $second } overlap.", &[("first", first), ("second", second)])
        }
        NormcontrolIssue::HoleCalloutMissingRow { key, label } => lang.f(
            "drawing-tr-issue-hole-callout-row",
            "Hole designation { $label } ({ $key }) has no row in the hole table.",
            &[("label", label), ("key", key)],
        ),
        NormcontrolIssue::HoleTableRowMissingCallout { key, label } => lang.f(
            "drawing-tr-issue-hole-row-callout",
            "Hole table row { $label } ({ $key }) has no designation on the sheet.",
            &[("label", label), ("key", key)],
        ),
        NormcontrolIssue::HoleNumberMismatch { key, callout_number, row_number } => lang.f(
            "drawing-tr-issue-hole-number",
            "Hole designation { $number } ({ $key }) does not match hole table row { $row }.",
            &[("number", &callout_number.to_string()), ("key", key), ("row", &row_number.to_string())],
        ),
        NormcontrolIssue::HoleSummaryCountMismatch { group_key, marker, shown, actual } => lang.f(
            "drawing-tr-issue-hole-summary-count",
            "Hole group { $marker } ({ $key }) shows { $shown } hole(s), expected { $actual }.",
            &[("marker", marker), ("key", group_key), ("shown", &shown.to_string()), ("actual", &actual.to_string())],
        ),
        NormcontrolIssue::HoleTableDatumLost => lang.t("drawing-tr-issue-hole-datum-lost", "The hole table datum base is lost.").to_owned(),
        NormcontrolIssue::HoleDuplicateDimension { annotation, hole_key } => lang.f(
            "drawing-tr-issue-hole-duplicate-dim",
            "Dimension { $index } duplicates the hole table entry for { $key }.",
            &[("index", &(annotation + 1).to_string()), ("key", hole_key)],
        ),
        NormcontrolIssue::HoleCalloutCollision { key, target } => {
            let target_text = match target {
                HoleCollisionTarget::Dimension(index) => {
                    lang.f("drawing-tr-issue-hole-target-dimension", "dimension { $index }", &[("index", &(index + 1).to_string())])
                }
                HoleCollisionTarget::Contour => lang.t("drawing-tr-issue-hole-target-contour", "contour").to_owned(),
                HoleCollisionTarget::HoleTable => lang.t("drawing-tr-issue-hole-target-table", "hole table").to_owned(),
            };
            lang.f(
                "drawing-tr-issue-hole-collision",
                "Hole designation { $key } collides with { $target }.",
                &[("key", key), ("target", &target_text)],
            )
        }
        NormcontrolIssue::HoleCalloutOverlap { first, second } => {
            lang.f("drawing-tr-issue-hole-overlap", "Hole designations { $first } and { $second } overlap.", &[("first", first), ("second", second)])
        }
        NormcontrolIssue::MissingAllReferenceNote => {
            lang.t("drawing-tr-issue-missing-all-ref", "All-reference mode is on, but TT lacks «Размеры для справок».").to_owned()
        }
        NormcontrolIssue::AllReferenceModeHasStar => {
            lang.t("drawing-tr-issue-all-ref-star", "All-reference mode is on, but a star «*» remains in TT or on a dimension.").to_owned()
        }
        NormcontrolIssue::AllDimensionsMarkedReference => {
            lang.t("drawing-tr-issue-all-ref-mode", "Every dimension on the sheet is reference; switch on all-reference mode instead.").to_owned()
        }
        NormcontrolIssue::MissingToolControlledNote => {
            lang.t("drawing-tr-issue-missing-tool-note", "A tool-controlled dimension requires its TT note.").to_owned()
        }
        NormcontrolIssue::DanglingToolControlledNote => {
            lang.t("drawing-tr-issue-dangling-tool-note", "TT has a tool-controlled note, but no dimension is tool-controlled.").to_owned()
        }
        NormcontrolIssue::MissingFittingAllowanceNote => {
            lang.t("drawing-tr-issue-missing-fitting-note", "A fitting-allowance dimension requires its TT note.").to_owned()
        }
        NormcontrolIssue::DanglingFittingAllowanceNote => {
            lang.t("drawing-tr-issue-dangling-fitting-note", "TT has a fitting-allowance note, but no dimension has that qualifier.").to_owned()
        }
        NormcontrolIssue::ReferenceOrApproxHasTolerance { annotation } => lang.f(
            "drawing-tr-issue-ref-tolerance",
            "Reference or approximate dimension { $index } must not carry limiting deviations.",
            &[("index", &(annotation + 1).to_string())],
        ),
        NormcontrolIssue::ToleranceFieldNeedsNumericValues { annotation, field, reason } => {
            let reason_text = match reason {
                mcadr_model::drawing::automation::ToleranceFieldNumericReason::NotNormalSize => {
                    lang.t("drawing-tr-issue-tolerance-not-normal-size", "nominal is outside GOST 6636 normal sizes")
                }
                mcadr_model::drawing::automation::ToleranceFieldNumericReason::NonStandardField => {
                    lang.t("drawing-tr-issue-tolerance-nonstandard-field", "field is not in GOST 25347")
                }
                mcadr_model::drawing::automation::ToleranceFieldNumericReason::LedgedAsymmetricField => {
                    lang.t("drawing-tr-issue-tolerance-ledge-field", "asymmetric field on a ledge dimension")
                }
            };
            lang.f(
                "drawing-tr-issue-tolerance-field-numeric",
                "Dimension { $index } field { $field } requires numeric deviations in brackets ({ $reason }).",
                &[("index", &(annotation + 1).to_string()), ("field", field), ("reason", reason_text)],
            )
        }
        NormcontrolIssue::AngularDimensionFieldTolerance { annotation } => lang.f(
            "drawing-tr-issue-angular-tolerance-field",
            "Angular dimension { $index } must use numeric deviations, not a letter tolerance field.",
            &[("index", &(annotation + 1).to_string())],
        ),
        NormcontrolIssue::MissingGeneralToleranceRecord => lang
            .t(
                "drawing-tr-issue-missing-general-tolerance",
                "Working dimensions lack explicit deviations and no general tolerance record is given (GOST 2.307-2011, 6.1).",
            )
            .to_owned(),
        NormcontrolIssue::DuplicateDimension { first_annotation, second_annotation } => lang.f(
            "drawing-tr-issue-duplicate-dimension",
            "Dimensions { $first } and { $second } duplicate the same geometry.",
            &[("first", &(first_annotation + 1).to_string()), ("second", &(second_annotation + 1).to_string())],
        ),
        NormcontrolIssue::ClosedDimensionChain { view, direction, annotations } => {
            let list = annotations.iter().map(|index| (index + 1).to_string()).collect::<Vec<_>>().join(", ");
            let direction = match direction {
                mcadr_drawing::dimension::LinearDirection::Horizontal => lang.t("drawing-direction-horizontal", "horizontal"),
                mcadr_drawing::dimension::LinearDirection::Vertical => lang.t("drawing-direction-vertical", "vertical"),
                mcadr_drawing::dimension::LinearDirection::Aligned => lang.t("drawing-direction-aligned", "aligned"),
            };
            lang.f(
                "drawing-tr-issue-closed-chain",
                "Closed { $direction } dimension chain on view { $view } ({ $annotations }) lacks a reference (*) link.",
                &[("direction", direction), ("view", &format!("{view:?}")), ("annotations", &list)],
            )
        }
        NormcontrolIssue::MachinedUnmachinedMultipleLinks { direction, annotations } => {
            let list = annotations.iter().map(|index| (index + 1).to_string()).collect::<Vec<_>>().join(", ");
            let direction = match direction {
                mcadr_drawing::dimension::LinearDirection::Horizontal => lang.t("drawing-direction-horizontal", "horizontal"),
                mcadr_drawing::dimension::LinearDirection::Vertical => lang.t("drawing-direction-vertical", "vertical"),
                mcadr_drawing::dimension::LinearDirection::Aligned => lang.t("drawing-direction-aligned", "aligned"),
            };
            lang.f(
                "drawing-tr-issue-machined-unmachined",
                "More than one non-reference { $direction } dimension links machined and unmachined surfaces: { $annotations }.",
                &[("direction", direction), ("annotations", &list)],
            )
        }
        NormcontrolIssue::DanglingTtDimensionRef { value, line_index } => lang.f(
            "drawing-tr-issue-tt-dimension-ref",
            "TT line { $line } references dimension { $value }, which is not on the sheet.",
            &[("line", &(line_index + 1).to_string()), ("value", value)],
        ),
        NormcontrolIssue::RoughnessDuplicateOverall { annotation } => lang.f(
            "drawing-tr-issue-roughness-duplicate",
            "Local roughness { $index } repeats the overall roughness of all surfaces.",
            &[("index", &(annotation + 1).to_string())],
        ),
        NormcontrolIssue::RoughnessLocalWithoutExceptionBracket { annotation } => lang.f(
            "drawing-tr-issue-roughness-no-bracket",
            "Local roughness { $index } differs from the overall roughness without a bracketed exception at the corner.",
            &[("index", &(annotation + 1).to_string())],
        ),
        NormcontrolIssue::RoughnessExceptionWithoutLocal => lang
            .t("drawing-tr-issue-roughness-bracket-no-local", "The overall roughness has a bracketed exception but no local sign carries it.")
            .to_owned(),
        NormcontrolIssue::RoughnessPartOfSurfacesWithoutLocal => lang
            .t("drawing-tr-issue-roughness-part-no-local", "The overall roughness applies to part of surfaces, but no local sign marks them.")
            .to_owned(),
        NormcontrolIssue::RoughnessLostBinding { annotation } => lang.f(
            "drawing-tr-issue-roughness-lost",
            "Roughness sign { $index } lost its support binding.",
            &[("index", &(annotation + 1).to_string())],
        ),
        NormcontrolIssue::RoughnessCollision { annotation, target } => {
            let target_text = match target {
                mcadr_model::drawing::automation::RoughnessCollisionTarget::Contour => {
                    lang.t("drawing-tr-issue-roughness-target-contour", "contour").to_owned()
                }
                mcadr_model::drawing::automation::RoughnessCollisionTarget::Dimension(index) => {
                    lang.f("drawing-tr-issue-roughness-target-dimension", "dimension { $index }", &[("index", &(index + 1).to_string())])
                }
                mcadr_model::drawing::automation::RoughnessCollisionTarget::Annotation(index) => {
                    lang.f("drawing-tr-issue-roughness-target-annotation", "annotation { $index }", &[("index", &(index + 1).to_string())])
                }
                mcadr_model::drawing::automation::RoughnessCollisionTarget::Roughness(index) => {
                    lang.f("drawing-tr-issue-roughness-target-roughness", "roughness sign { $index }", &[("index", &(index + 1).to_string())])
                }
                mcadr_model::drawing::automation::RoughnessCollisionTarget::Overall => {
                    lang.t("drawing-tr-issue-roughness-target-overall", "overall roughness").to_owned()
                }
                mcadr_model::drawing::automation::RoughnessCollisionTarget::Table => {
                    lang.t("drawing-tr-issue-roughness-target-table", "table").to_owned()
                }
            };
            lang.f(
                "drawing-tr-issue-roughness-collision",
                "Roughness sign { $index } collides with { $target }.",
                &[("index", &(annotation + 1).to_string()), ("target", &target_text)],
            )
        }
        NormcontrolIssue::SheetThicknessMissing { thickness_mm } => lang.f(
            "drawing-tr-issue-sheet-thickness-missing",
            "Critical: sheet thickness ({ $thickness }) is not designated on the drawing.",
            &[("thickness", thickness_mm)],
        ),
        NormcontrolIssue::SheetThicknessDuplicate { annotations } => {
            let list = annotations.iter().map(|i| format!("#{}", i + 1)).collect::<Vec<_>>().join(", ");
            lang.f("drawing-tr-issue-sheet-thickness-duplicate", "Duplicate sheet thickness designation ({ $list }).", &[("list", &list)])
        }
    }
}

/// Inline technical-requirements editor anchored over the sheet block, with a compact top
/// toolbar for GOST templates, symbols, live norm control and apply/cancel.
pub(crate) struct RequirementsEditor {
    pub(crate) page_index: usize,
    pub(crate) text: String,
    pub(crate) focus_requested: bool,
    area_rect: [f64; 4],
    prev_canvas: Option<([f64; 2], f64)>,
    needs_fit: bool,
    just_opened: bool,
    popup_open_prev: bool,
    all_reference_toggle: Option<bool>,
    sync_requested: bool,
}

impl RequirementsEditor {
    pub(crate) fn open(page: &DrawingPage, page_index: usize, canvas: &mut Canvas, viewport: Option<Rect>) -> Self {
        let prev_canvas = Some(canvas.view_state());
        let area_rect = technical_requirements_area(page);
        let mut editor = Self {
            page_index,
            text: page.technical_requirements.join("\n"),
            focus_requested: true,
            area_rect,
            prev_canvas,
            needs_fit: true,
            just_opened: true,
            popup_open_prev: false,
            all_reference_toggle: None,
            sync_requested: false,
        };
        if let Some(viewport) = viewport.filter(|viewport| viewport.is_positive()) {
            editor.fit(canvas, viewport);
        }
        editor
    }

    pub(crate) fn prev_canvas(&self) -> Option<([f64; 2], f64)> {
        self.prev_canvas
    }

    fn fit(&mut self, canvas: &mut Canvas, viewport: Rect) {
        canvas.fit_subrect(self.area_rect, viewport, 0.78, TOOLBAR_HEIGHT_PX);
        self.needs_fit = false;
    }

    fn area_screen_rect(&self, canvas: &Canvas, viewport: Rect) -> Rect {
        let [x, y, w, h] = self.area_rect;
        Rect::from_two_pos(canvas.screen(viewport, [x, y + h]), canvas.screen(viewport, [x + w, y]))
    }

    fn edit_widget_id() -> egui::Id {
        egui::Id::new("tt-inline-multiline-edit")
    }

    fn append_requirement(&mut self, snippet: &str) {
        if !self.text.trim().is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
        self.text.push_str(snippet);
        self.focus_requested = true;
    }

    fn insert_symbol(&mut self, ctx: &egui::Context, snippet: &str) {
        let id = Self::edit_widget_id();
        let inserted = if let Some(mut state) = egui::TextEdit::load_state(ctx, id)
            && let Some(range) = state.cursor.char_range()
        {
            let start: usize = range.primary.index.min(range.secondary.index).into();
            let end: usize = range.primary.index.max(range.secondary.index).into();
            let byte_start = char_to_byte(&self.text, start);
            let byte_end = char_to_byte(&self.text, end);
            self.text.replace_range(byte_start..byte_end, snippet);
            let new_idx = start + snippet.chars().count();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(new_idx))));
            state.store(ctx, id);
            true
        } else {
            false
        };
        if !inserted {
            self.text.push_str(snippet);
        }
        self.focus_requested = true;
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, viewport: Rect, canvas: &mut Canvas, lang: &I18n, page: &DrawingPage) -> RequirementsOutcome {
        if self.needs_fit && viewport.is_positive() {
            self.fit(canvas, viewport);
        }
        let mut commit = false;
        let mut cancel = false;
        let (esc, ctrl_enter) = ui.input_mut(|input| {
            (input.consume_key(egui::Modifiers::NONE, egui::Key::Escape), input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter))
        });
        if esc {
            cancel = true;
        }
        if ctrl_enter {
            commit = true;
        }

        let area_rect = self.area_screen_rect(canvas, viewport);
        let painter = ui.painter_at(viewport);
        let clip_area = area_rect.intersect(viewport);
        if clip_area.is_positive() {
            if clip_area.top() > viewport.top() {
                painter.rect_filled(Rect::from_min_max(viewport.min, Pos2::new(viewport.max.x, clip_area.top())), 0.0, DIM_COLOR);
            }
            if clip_area.bottom() < viewport.bottom() {
                painter.rect_filled(Rect::from_min_max(Pos2::new(viewport.left(), clip_area.bottom()), viewport.max), 0.0, DIM_COLOR);
            }
            if clip_area.left() > viewport.left() {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(viewport.left(), clip_area.top()), Pos2::new(clip_area.left(), clip_area.bottom())),
                    0.0,
                    DIM_COLOR,
                );
            }
            if clip_area.right() < viewport.right() {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(clip_area.right(), clip_area.top()), Pos2::new(viewport.right(), clip_area.bottom())),
                    0.0,
                    DIM_COLOR,
                );
            }
        } else {
            painter.rect_filled(viewport, 0.0, DIM_COLOR);
        }
        painter.rect_stroke(area_rect.expand(1.5), 0.0, Stroke::new(2.0, ACCENT_COLOR), egui::StrokeKind::Outside);

        let (toolbar_rect, toolbar_commit, toolbar_cancel) = self.show_toolbar(ui, viewport, lang, page);
        if toolbar_commit {
            commit = true;
        }
        if toolbar_cancel {
            cancel = true;
        }
        if let Some(enabled) = self.all_reference_toggle.take() {
            return RequirementsOutcome::SetAllReference(enabled);
        }
        if self.sync_requested {
            self.sync_requested = false;
            return RequirementsOutcome::SyncReference;
        }
        if !commit && !cancel {
            self.show_area_editor(ui, area_rect, canvas, lang);
        }

        let pointer_clicked = !self.just_opened && ui.input(|input| input.pointer.primary_clicked());
        let click_pos = ui.input(|input| input.pointer.interact_pos());
        let any_popup_now = egui::Popup::is_any_open(ui.ctx());
        if !commit
            && !cancel
            && pointer_clicked
            && !self.popup_open_prev
            && !any_popup_now
            && let Some(pos) = click_pos
            && viewport.contains(pos)
            && !area_rect.contains(pos)
            && !toolbar_rect.contains(pos)
        {
            commit = true;
        }
        self.popup_open_prev = any_popup_now;
        self.just_opened = false;

        if cancel {
            RequirementsOutcome::Cancel
        } else if commit {
            RequirementsOutcome::Commit(split_lines(&self.text))
        } else {
            RequirementsOutcome::Continue
        }
    }

    fn show_area_editor(&mut self, ui: &mut egui::Ui, area_rect: Rect, canvas: &Canvas, lang: &I18n) {
        egui::Area::new(egui::Id::new("tt-inline-area-editor")).order(egui::Order::Foreground).fixed_pos(area_rect.min).show(ui.ctx(), |ui| {
            let frame =
                egui::Frame::NONE.fill(ui.visuals().panel_fill).stroke(Stroke::new(1.0, ACCENT_COLOR)).inner_margin(egui::Margin::symmetric(6, 4));
            frame.show(ui, |ui| {
                let font_px = (3.5 * canvas.scale as f32 * 1.15).clamp(11.0, 24.0);
                let inner_size = (area_rect.size() - Vec2::new(16.0, 12.0)).max(Vec2::new(120.0, 48.0));
                ui.set_min_size(inner_size);
                ui.set_max_size(inner_size);
                let rows = (inner_size.y / (font_px * 1.25)).floor().max(3.0) as usize;
                let hint = lang.t("drawing-tr-editor-hint", "One requirement per line; numbering is added automatically.");
                egui::ScrollArea::vertical().id_salt("tt-inline-scroll").auto_shrink([false, false]).show(ui, |ui| {
                    let edit = egui::TextEdit::multiline(&mut self.text)
                        .id(Self::edit_widget_id())
                        .font(FontId::proportional(font_px))
                        .text_color(ui.visuals().text_color())
                        .frame(egui::Frame::NONE)
                        .desired_width(inner_size.x)
                        .desired_rows(rows);
                    let resp = ui.add(edit).on_hover_text(hint);
                    if self.focus_requested {
                        resp.request_focus();
                        self.focus_requested = false;
                    }
                });
            });
        });
    }

    fn show_toolbar(&mut self, ui: &mut egui::Ui, viewport: Rect, lang: &I18n, page: &DrawingPage) -> (Rect, bool, bool) {
        let settings = page.automation_settings();
        let lines = split_lines(&self.text);
        let report = analyze_leaders_and_tt_normcontrol_with_lines(page, &settings, &lines);
        let issue_lines: Vec<String> = report.issues.iter().map(|issue| normcontrol_issue_text(lang, issue)).collect();
        let title = lang.t("drawing-tr-editor-title", "Technical requirements");
        let templates_label = lang.t("drawing-tr-editor-templates", "Standard notes");
        let normcontrol_label = lang.t("drawing-tr-normcontrol", "Norm control");
        let ok_text = lang.t("drawing-tr-normcontrol-ok", "No remarks.");
        let apply_label = lang.t("drawing-view-apply", "Apply");
        let cancel_label = lang.t("cancel", "Cancel");

        let mut append_template: Option<&'static str> = None;
        let mut insert_symbol: Option<&'static str> = None;
        let mut commit = false;
        let mut cancel = false;
        let mut all_reference_toggle = None;
        let mut sync_reference = false;
        let area_resp =
            egui::Area::new(egui::Id::new("tt-inline-toolbar")).order(egui::Order::Foreground).fixed_pos(viewport.min).show(ui.ctx(), |ui| {
                let frame = egui::Frame::NONE
                    .fill(ui.visuals().panel_fill)
                    .stroke(Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
                    .inner_margin(egui::Margin::symmetric(8, 6));
                frame.show(ui, |ui| {
                    ui.set_min_width((viewport.width() - 16.0).max(120.0));
                    ui.set_max_width((viewport.width() - 16.0).max(120.0));
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(title);
                        ui.separator();
                        ui.label(templates_label);
                        for template in TECHNICAL_REQUIREMENT_TEMPLATES {
                            if ui.button(template).clicked() {
                                append_template = Some(template);
                            }
                        }
                        ui.separator();
                        for &(symbol, name) in QUICK_SYMBOLS {
                            if ui.button(symbol).on_hover_text(name).clicked() {
                                insert_symbol = Some(symbol);
                            }
                        }
                        ui.separator();
                        if ui.button(egui::RichText::new(apply_label).strong()).clicked() {
                            commit = true;
                        }
                        if ui.button(cancel_label).clicked() {
                            cancel = true;
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let mut all_reference = page.all_dimensions_reference;
                        if ui.checkbox(&mut all_reference, lang.t("drawing-all-reference-mode", "All dimensions reference")).changed() {
                            all_reference_toggle = Some(all_reference);
                        }
                        if ui.button(lang.t("drawing-sync-reference-tt", "Sync GOST notes in TT")).clicked() {
                            sync_reference = true;
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(normcontrol_label);
                        if issue_lines.is_empty() {
                            ui.weak(ok_text);
                        } else {
                            for issue in &issue_lines {
                                ui.colored_label(ui.visuals().warn_fg_color, format!("• {issue}"));
                            }
                        }
                    });
                });
            });
        if let Some(template) = append_template {
            self.append_requirement(template);
        }
        if let Some(symbol) = insert_symbol {
            self.insert_symbol(ui.ctx(), symbol);
        }
        if let Some(enabled) = all_reference_toggle {
            self.all_reference_toggle = Some(enabled);
        }
        if sync_reference {
            self.sync_requested = true;
        }
        (area_resp.response.rect, commit, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn flange_page() -> DrawingPage {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/drawing-flange.json");
        let mut session = mcadr_model::Session::default();
        session.execute("open", &json!({"path": path.display().to_string()})).unwrap();
        session.drawing_pages().unwrap().0.remove(0)
    }

    #[test]
    fn leader_targets_cover_contour_surface_and_free_point() {
        let page = flange_page();
        let view = page.views[0].key();
        let geometry = &page.dimension_views[&view];
        let contour_point = geometry
            .targets(mcadr_drawing::dimension::LinearDirection::Horizontal)
            .chain(geometry.targets(mcadr_drawing::dimension::LinearDirection::Vertical))
            .map(|(_, _, points)| points[0])
            .next()
            .expect("model view has selectable contour targets");
        let LeaderTarget::Contour { anchor } = target_at(&page, view, contour_point, 1.0) else { panic!("expected contour target") };
        assert!(!anchor.id.is_empty());

        let [x, y, w, h] = page.view_contour_rect(view).expect("contour rect");
        let mut surface_point = None;
        'search: for i in 1..12 {
            for j in 1..12 {
                let point = [x + w * f64::from(i) / 12.0, y + h * f64::from(j) / 12.0];
                if matches!(target_at(&page, view, point, 10_000.0), LeaderTarget::Surface { .. }) {
                    surface_point = Some(point);
                    break 'search;
                }
            }
        }
        let surface_point = surface_point.expect("a point inside the view contour must pick a visible surface");
        assert!(matches!(target_at(&page, view, surface_point, 10_000.0), LeaderTarget::Surface { .. }));

        let frame = page.sheet.frame;
        let free = [frame.x + frame.w - 2.0, frame.y + frame.h - 2.0];
        assert!(page.views.iter().all(|candidate| {
            page.view_contour_rect(candidate.key())
                .is_none_or(|[vx, vy, vw, vh]| free[0] < vx || free[0] > vx + vw || free[1] < vy || free[1] > vy + vh)
        }));
        assert_eq!(target_at(&page, view, free, 1.0), LeaderTarget::Point { point: free });
    }

    #[test]
    fn leader_tool_builds_annotation_and_editor_edits_it() {
        let page = flange_page();
        let view = page.views[0].key();
        let geometry = &page.dimension_views[&view];
        let contour_point = geometry
            .targets(mcadr_drawing::dimension::LinearDirection::Horizontal)
            .chain(geometry.targets(mcadr_drawing::dimension::LinearDirection::Vertical))
            .map(|(_, _, points)| points[0])
            .next()
            .expect("contour target");
        let frame = page.sheet.frame;
        let placement = [frame.x + 40.0, frame.y + frame.h - 30.0];
        let mut tool = LeaderTool::new(page.name.clone());
        tool.view = Some(view);
        assert!(tool.click(&page, contour_point, false, 1.0));
        assert!(matches!(tool.tips[0].target, LeaderTarget::Contour { .. }));
        assert!(tool.click(&page, [placement[0] - 5.0, placement[1]], true, 1.0));
        assert_eq!(tool.tips.len(), 2);
        assert!(tool.placement.is_none(), "shift-click adds a pointer without placing the shelf");
        assert!(tool.click(&page, placement, false, 1.0));
        tool.inline.top = "Метка".into();
        tool.inline.bottom = "низ".into();
        tool.kind = LeaderKind::Position;
        tool.shelf_side = LeaderShelfSide::Left;
        tool.ending = Some(LeaderEnding::Dot);
        let annotation = tool.annotation().expect("annotation ready after shelf placement");
        assert_eq!(annotation.tips.len(), 2);
        assert!(annotation.tips.iter().all(|tip| tip.ending == Some(LeaderEnding::Dot)));

        let original = DrawingAnnotation::Leader(annotation.clone());
        let mut editor = LeaderEditor::open(&page, 0, 0, &original).expect("leader editor opens for a leader");
        assert_eq!(editor.ending, Some(LeaderEnding::Dot));
        editor.inline.top = "Новый текст".into();
        editor.kind = LeaderKind::Note;
        editor.shelf_side = LeaderShelfSide::Right;
        editor.ending = None;
        let DrawingAnnotation::Leader(updated) = editor.updated().expect("updated annotation") else { panic!("expected leader") };
        assert_eq!(updated.text_above, vec!["Новый текст"]);
        assert_eq!(updated.kind, LeaderKind::Note);
        assert_eq!(updated.shelf_side, LeaderShelfSide::Right);
        assert!(updated.tips.iter().all(|tip| tip.ending.is_none()));
    }

    #[test]
    fn dimension_inline_editor_exposes_semantics_for_all_eight_dimension_types() {
        let page = flange_page();
        let samples = [
            json!({"anchors":[{"id":"a","kind":"start"},{"id":"b","kind":"end"}],"direction":"horizontal","placement":[10.0, 20.0]}),
            json!({"edges":["e1","e2"],"placement":[10.0, 20.0]}),
            json!({"arc":"a","placement":[10.0, 20.0]}),
            json!({"arc":"a","fraction":0.5,"placement":[10.0, 20.0]}),
            json!({"diameter_target":"d","fraction":0.5,"placement":[10.0, 20.0]}),
            json!({"rect_edges":["e1","e2"],"fraction":0.5,"placement":[10.0, 20.0]}),
            json!({"chamfer_edge":"c","placement":[10.0, 20.0]}),
            json!({"slope_edge":"s","format":"ratio","fraction":0.5,"placement":[10.0, 20.0]}),
        ];
        for sample in samples {
            let original: DrawingAnnotation = serde_json::from_value(sample).unwrap();
            assert!(original.reference().is_some(), "all eight dimension types expose reference");
            assert!(original.role().is_some());
            assert!(original.qualifier().is_some());
            let mut editor = DimensionEditor::open(&page, 0, 0, original.clone(), "25".into());
            assert_eq!(editor.reference, Some(false));
            assert_eq!(editor.surface_link.is_some(), original.surface_link().is_some());
            editor.reference = Some(true);
            editor.role = Some(DimensionRole::Mounting);
            editor.qualifier = Some(DimensionQualifier::Approximate);
            if editor.surface_link.is_some() {
                editor.surface_link = Some(SurfaceLink::MachinedToUnmachined);
            }
            let updated = editor.updated();
            assert_eq!(updated.reference(), Some(true));
            assert_eq!(updated.role(), Some(DimensionRole::Mounting));
            assert_eq!(updated.qualifier(), Some(DimensionQualifier::Approximate));
            if original.surface_link().is_some() {
                assert_eq!(updated.surface_link(), Some(SurfaceLink::MachinedToUnmachined));
            }
        }
    }
}
