//! Interactive leader/note tool and technical requirement editors (ESKD 4.4).

use mcadr_drawing::leader::{LeaderKind, LeaderShelfSide};
use mcadr_drawing::sheet::LeaderEnding;
use mcadr_model::drawing::DrawingPage;
use mcadr_model::drawing::automation::{NormcontrolIssue, analyze_leaders_and_tt_normcontrol_with_lines};
use mcadr_model::drawing::dimensions::{Anchor, DimensionView, DrawingAnnotation, LeaderAnnotation, LeaderTarget, LeaderTipSpec};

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

fn view_at(page: &DrawingPage, paper: [f64; 2]) -> Option<DimensionView> {
    let mut best: Option<(f64, DimensionView)> = None;
    for view in &page.views {
        let key = view.key();
        let Some([x, y, w, h]) = page.view_contour_rect(key) else { continue };
        if paper[0] >= x && paper[0] <= x + w && paper[1] >= y && paper[1] <= y + h {
            let area = w * h;
            if best.as_ref().is_none_or(|(best_area, _)| area < *best_area) {
                best = Some((area, key));
            }
        }
    }
    best.map(|(_, key)| key).or_else(|| page.views.first().map(|view| view.key()))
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

#[derive(Default)]
pub(crate) struct LeaderTool {
    pub(crate) sheet_name: String,
    pub(crate) view: Option<DimensionView>,
    pub(crate) tips: Vec<LeaderTipSpec>,
    pub(crate) placement: Option<[f64; 2]>,
    pub(crate) text_above: String,
    pub(crate) text_below: String,
    pub(crate) kind: LeaderKind,
    pub(crate) shelf_side: LeaderShelfSide,
    pub(crate) ending: Option<LeaderEnding>,
    pub(crate) add_pointer: bool,
}

pub(crate) enum LeaderPanelAction {
    Commit(LeaderAnnotation),
    Cancel,
}

pub(crate) enum LeaderEditorOutcome {
    Commit(DrawingAnnotation),
    Cancel,
}

pub(crate) enum RequirementsOutcome {
    Continue,
    Commit(Vec<String>),
    Cancel,
}

impl LeaderTool {
    pub(crate) fn new(sheet_name: String) -> Self {
        Self {
            sheet_name,
            view: None,
            tips: Vec::new(),
            placement: None,
            text_above: String::new(),
            text_below: String::new(),
            kind: LeaderKind::Note,
            shelf_side: LeaderShelfSide::Auto,
            ending: None,
            add_pointer: false,
        }
    }

    pub(crate) fn sheet(&self) -> &str {
        &self.sheet_name
    }

    pub(crate) fn click(&mut self, page: &DrawingPage, paper: [f64; 2], shift: bool, scale: f32) -> bool {
        if self.view.is_none() {
            self.view = view_at(page, paper);
        }
        let Some(view) = self.view else { return false };
        if self.tips.is_empty() || self.add_pointer || shift {
            let target = target_at(page, view, paper, scale);
            self.tips.push(LeaderTipSpec { target, ending: None, bend: None });
            self.add_pointer = false;
            return true;
        }
        self.placement = Some(paper);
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
            text_above: split_lines(&self.text_above),
            text_below: split_lines(&self.text_below),
            placement,
            shelf_side: self.shelf_side,
        })
    }

    pub(crate) fn panel(&mut self, ui: &mut egui::Ui, lang: &I18n, page_name: &str) -> Option<LeaderPanelAction> {
        let mut action = None;
        ui.group(|ui| {
            ui.strong(lang.t("drawing-leader-tool-title", "Leader / note"));
            if let Some(view) = self.view {
                let status = if self.tips.is_empty() {
                    lang.t("drawing-leader-tool-pick-support", "click a contour, surface or point").to_owned()
                } else if self.placement.is_some() {
                    lang.f("drawing-leader-tool-pointers", "{ $n } pointer(s), shelf placed", &[("n", &self.tips.len().to_string())])
                } else {
                    lang.t("drawing-leader-tool-pick-shelf", "click the shelf position").to_owned()
                };
                ui.weak(format!("{}: {} · {status}", lang.t("drawing-leader-tool-view", "View"), crate::drawing::view_label(lang, view)));
            } else {
                ui.weak(lang.t("drawing-leader-tool-pick-support", "click a contour, surface or point"));
            }
            ui.horizontal(|ui| {
                if ui.add(egui::Button::selectable(self.add_pointer, lang.t("drawing-leader-tool-add-pointer", "Add pointer"))).clicked() {
                    self.add_pointer = true;
                }
                ui.label(lang.t("drawing-leader-tool-text-above", "Text above"));
            });
            ui.add(egui::TextEdit::multiline(&mut self.text_above).desired_rows(2).desired_width(f32::INFINITY));
            ui.label(lang.t("drawing-leader-tool-text-below", "Text below"));
            ui.add(egui::TextEdit::multiline(&mut self.text_below).desired_rows(2).desired_width(f32::INFINITY));
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-leader-tool-kind", "Kind"));
                egui::ComboBox::from_id_salt("leader-tool-kind")
                    .selected_text(match self.kind {
                        LeaderKind::Note => lang.t("drawing-leader-kind-note", "Note"),
                        LeaderKind::Position => lang.t("drawing-leader-kind-position", "Position"),
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.kind, LeaderKind::Note, lang.t("drawing-leader-kind-note", "Note"));
                        ui.selectable_value(&mut self.kind, LeaderKind::Position, lang.t("drawing-leader-kind-position", "Position"));
                    });
                ui.label(lang.t("drawing-leader-tool-side", "Shelf side"));
                egui::ComboBox::from_id_salt("leader-tool-side")
                    .selected_text(match self.shelf_side {
                        LeaderShelfSide::Auto => lang.t("drawing-leader-side-auto", "Auto"),
                        LeaderShelfSide::Left => lang.t("drawing-leader-side-left", "Left"),
                        LeaderShelfSide::Right => lang.t("drawing-leader-side-right", "Right"),
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.shelf_side, LeaderShelfSide::Auto, lang.t("drawing-leader-side-auto", "Auto"));
                        ui.selectable_value(&mut self.shelf_side, LeaderShelfSide::Left, lang.t("drawing-leader-side-left", "Left"));
                        ui.selectable_value(&mut self.shelf_side, LeaderShelfSide::Right, lang.t("drawing-leader-side-right", "Right"));
                    });
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-leader-tool-ending", "Ending"));
                let label = match self.ending {
                    None => lang.t("drawing-leader-ending-auto", "Auto by support"),
                    Some(LeaderEnding::Arrow) => lang.t("drawing-settings-leader-ending-arrow", "Arrow"),
                    Some(LeaderEnding::Dot) => lang.t("drawing-settings-mark-dot", "Dot"),
                    Some(LeaderEnding::None) => lang.t("drawing-settings-leader-ending-none", "None"),
                };
                egui::ComboBox::from_id_salt("leader-tool-ending").selected_text(label).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.ending, None, lang.t("drawing-leader-ending-auto", "Auto by support"));
                    ui.selectable_value(&mut self.ending, Some(LeaderEnding::Arrow), lang.t("drawing-settings-leader-ending-arrow", "Arrow"));
                    ui.selectable_value(&mut self.ending, Some(LeaderEnding::Dot), lang.t("drawing-settings-mark-dot", "Dot"));
                    ui.selectable_value(&mut self.ending, Some(LeaderEnding::None), lang.t("drawing-settings-leader-ending-none", "None"));
                });
            });
            let ready = self.annotation().is_some();
            ui.horizontal_wrapped(|ui| {
                if crate::icons::button(
                    ui,
                    crate::icons::Icon::Done,
                    lang.t("drawing-leader-tool-place", "Place leader"),
                    lang.t("drawing-leader-tool-place-hint", "Place the shelf and text on the sheet"),
                    ready,
                )
                .clicked()
                    && let Some(annotation) = self.annotation()
                {
                    action = Some(LeaderPanelAction::Commit(annotation));
                }
                if crate::icons::button(ui, crate::icons::Icon::Failed, lang.t("cancel", "Cancel"), lang.t("cancel", "Cancel"), true).clicked() {
                    action = Some(LeaderPanelAction::Cancel);
                }
            });
            if let Some([x, y]) = self.placement {
                ui.weak(format!("{}: {x:.1}, {y:.1} — {page_name}", lang.t("drawing-leader-tool-shelf", "Shelf")));
            }
        });
        action
    }
}

pub(crate) struct LeaderEditor {
    pub(crate) page_index: usize,
    pub(crate) original: DrawingAnnotation,
    pub(crate) text_above: String,
    pub(crate) text_below: String,
    pub(crate) kind: LeaderKind,
    pub(crate) shelf_side: LeaderShelfSide,
    pub(crate) ending: Option<LeaderEnding>,
    pub(crate) focus_requested: bool,
}

impl LeaderEditor {
    pub(crate) fn open(page: &DrawingPage, page_index: usize, index: usize, annotation: &DrawingAnnotation) -> Option<Self> {
        let DrawingAnnotation::Leader(leader) = annotation else { return None };
        let ending = leader.tips.first().and_then(|tip| tip.ending);
        let all_same = leader.tips.iter().all(|tip| tip.ending == ending);
        let _ = (page, index);
        Some(Self {
            page_index,
            original: annotation.clone(),
            text_above: leader.text_above.join("\n"),
            text_below: leader.text_below.join("\n"),
            kind: leader.kind,
            shelf_side: leader.shelf_side,
            ending: all_same.then_some(ending).flatten(),
            focus_requested: true,
        })
    }

    pub(crate) fn updated(&self) -> Option<DrawingAnnotation> {
        let mut updated = self.original.clone();
        let DrawingAnnotation::Leader(leader) = &mut updated else { return None };
        leader.text_above = split_lines(&self.text_above);
        leader.text_below = split_lines(&self.text_below);
        leader.kind = self.kind;
        leader.shelf_side = self.shelf_side;
        for tip in &mut leader.tips {
            tip.ending = self.ending;
        }
        Some(updated)
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, lang: &I18n) -> Option<LeaderEditorOutcome> {
        let mut outcome = None;
        let mut open = true;
        egui::Window::new(lang.t("drawing-leader-editor-title", "Edit leader / note"))
            .id(egui::Id::new("drawing-leader-editor"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label(lang.t("drawing-leader-tool-text-above", "Text above"));
                let r = ui.add(egui::TextEdit::multiline(&mut self.text_above).desired_rows(2).desired_width(260.0));
                if self.focus_requested {
                    r.request_focus();
                    self.focus_requested = false;
                }
                ui.label(lang.t("drawing-leader-tool-text-below", "Text below"));
                ui.add(egui::TextEdit::multiline(&mut self.text_below).desired_rows(2).desired_width(260.0));
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-leader-tool-kind", "Kind"));
                    egui::ComboBox::from_id_salt("leader-editor-kind")
                        .selected_text(match self.kind {
                            LeaderKind::Note => lang.t("drawing-leader-kind-note", "Note"),
                            LeaderKind::Position => lang.t("drawing-leader-kind-position", "Position"),
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.kind, LeaderKind::Note, lang.t("drawing-leader-kind-note", "Note"));
                            ui.selectable_value(&mut self.kind, LeaderKind::Position, lang.t("drawing-leader-kind-position", "Position"));
                        });
                    ui.label(lang.t("drawing-leader-tool-side", "Shelf side"));
                    egui::ComboBox::from_id_salt("leader-editor-side")
                        .selected_text(match self.shelf_side {
                            LeaderShelfSide::Auto => lang.t("drawing-leader-side-auto", "Auto"),
                            LeaderShelfSide::Left => lang.t("drawing-leader-side-left", "Left"),
                            LeaderShelfSide::Right => lang.t("drawing-leader-side-right", "Right"),
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.shelf_side, LeaderShelfSide::Auto, lang.t("drawing-leader-side-auto", "Auto"));
                            ui.selectable_value(&mut self.shelf_side, LeaderShelfSide::Left, lang.t("drawing-leader-side-left", "Left"));
                            ui.selectable_value(&mut self.shelf_side, LeaderShelfSide::Right, lang.t("drawing-leader-side-right", "Right"));
                        });
                });
                let label = match self.ending {
                    None => lang.t("drawing-leader-ending-auto", "Auto by support"),
                    Some(LeaderEnding::Arrow) => lang.t("drawing-settings-leader-ending-arrow", "Arrow"),
                    Some(LeaderEnding::Dot) => lang.t("drawing-settings-mark-dot", "Dot"),
                    Some(LeaderEnding::None) => lang.t("drawing-settings-leader-ending-none", "None"),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-leader-tool-ending", "Ending"));
                    egui::ComboBox::from_id_salt("leader-editor-ending").selected_text(label).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.ending, None, lang.t("drawing-leader-ending-auto", "Auto by support"));
                        ui.selectable_value(&mut self.ending, Some(LeaderEnding::Arrow), lang.t("drawing-settings-leader-ending-arrow", "Arrow"));
                        ui.selectable_value(&mut self.ending, Some(LeaderEnding::Dot), lang.t("drawing-settings-mark-dot", "Dot"));
                        ui.selectable_value(&mut self.ending, Some(LeaderEnding::None), lang.t("drawing-settings-leader-ending-none", "None"));
                    });
                });
                ui.horizontal(|ui| {
                    if crate::icons::button(
                        ui,
                        crate::icons::Icon::Done,
                        lang.t("drawing-view-apply", "Apply"),
                        lang.t("drawing-view-apply", "Apply"),
                        true,
                    )
                    .clicked()
                        && let Some(updated) = self.updated()
                    {
                        outcome = Some(LeaderEditorOutcome::Commit(updated));
                    }
                    if crate::icons::button(ui, crate::icons::Icon::Failed, lang.t("cancel", "Cancel"), lang.t("cancel", "Cancel"), true).clicked() {
                        outcome = Some(LeaderEditorOutcome::Cancel);
                    }
                });
            });
        if !open && outcome.is_none() {
            outcome = Some(LeaderEditorOutcome::Cancel);
        }
        outcome
    }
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

fn normcontrol_issue_text(lang: &I18n, issue: &NormcontrolIssue) -> String {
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
            let frame = egui::Frame::NONE
                .fill(Color32::from_rgb(255, 255, 252))
                .stroke(Stroke::new(1.8, ACCENT_COLOR))
                .inner_margin(egui::Margin::symmetric(6, 4));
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
                        .text_color(Color32::from_rgb(20, 24, 30))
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
        tool.text_above = "Метка".into();
        tool.text_below = "низ".into();
        tool.kind = LeaderKind::Position;
        tool.shelf_side = LeaderShelfSide::Left;
        tool.ending = Some(LeaderEnding::Dot);
        let annotation = tool.annotation().expect("annotation ready after shelf placement");
        assert_eq!(annotation.tips.len(), 2);
        assert!(annotation.tips.iter().all(|tip| tip.ending == Some(LeaderEnding::Dot)));

        let original = DrawingAnnotation::Leader(annotation.clone());
        let mut editor = LeaderEditor::open(&page, 0, 0, &original).expect("leader editor opens for a leader");
        assert_eq!(editor.ending, Some(LeaderEnding::Dot));
        editor.text_above = "Новый текст".into();
        editor.kind = LeaderKind::Note;
        editor.shelf_side = LeaderShelfSide::Right;
        editor.ending = None;
        let DrawingAnnotation::Leader(updated) = editor.updated().expect("updated annotation") else { panic!("expected leader") };
        assert_eq!(updated.text_above, vec!["Новый текст"]);
        assert_eq!(updated.kind, LeaderKind::Note);
        assert_eq!(updated.shelf_side, LeaderShelfSide::Right);
        assert!(updated.tips.iter().all(|tip| tip.ending.is_none()));
    }
}
