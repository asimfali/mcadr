//! Interactive leader/note tool and technical requirement editors (ESKD 4.4).

use mcadr_drawing::leader::{LeaderKind, LeaderShelfSide};
use mcadr_drawing::sheet::LeaderEnding;
use mcadr_model::drawing::DrawingPage;
use mcadr_model::drawing::automation::{NormcontrolIssue, analyze_leaders_and_tt_normcontrol_with_lines};
use mcadr_model::drawing::dimensions::{Anchor, DimensionView, DrawingAnnotation, LeaderAnnotation, LeaderTarget, LeaderTipSpec};

use crate::i18n::I18n;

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

pub(crate) struct RequirementsEditor {
    pub(crate) page_index: usize,
    pub(crate) text: String,
    pub(crate) focus_requested: bool,
}

impl RequirementsEditor {
    pub(crate) fn open(page: &DrawingPage, page_index: usize) -> Self {
        Self { page_index, text: page.technical_requirements.join("\n"), focus_requested: true }
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, lang: &I18n, page: &DrawingPage) -> Option<RequirementsOutcome> {
        let mut outcome = None;
        let mut open = true;
        egui::Window::new(lang.t("drawing-tr-editor-title", "Technical requirements"))
            .id(egui::Id::new("drawing-tr-editor"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label(lang.t("drawing-tr-editor-hint", "One requirement per line; numbering is added automatically."));
                let r = ui.add(egui::TextEdit::multiline(&mut self.text).desired_rows(6).desired_width(360.0));
                if self.focus_requested {
                    r.request_focus();
                    self.focus_requested = false;
                }
                ui.label(lang.t("drawing-tr-editor-templates", "Standard notes"));
                ui.horizontal_wrapped(|ui| {
                    for template in TECHNICAL_REQUIREMENT_TEMPLATES {
                        if ui.button(template).clicked() {
                            if !self.text.trim().is_empty() && !self.text.ends_with('\n') {
                                self.text.push('\n');
                            }
                            self.text.push_str(template);
                        }
                    }
                });
                ui.separator();
                ui.strong(lang.t("drawing-tr-normcontrol", "Norm control"));
                let settings = page.automation_settings();
                let lines = split_lines(&self.text);
                let report = analyze_leaders_and_tt_normcontrol_with_lines(page, &settings, &lines);
                if report.issues.is_empty() {
                    ui.weak(lang.t("drawing-tr-normcontrol-ok", "No remarks."));
                } else {
                    for issue in &report.issues {
                        let line = match issue {
                            NormcontrolIssue::MissingReferenceNote => {
                                lang.t("drawing-tr-issue-missing-ref", "The sheet has * reference dimensions, but TT lacks the * note.").to_owned()
                            }
                            NormcontrolIssue::DanglingReferenceNote => {
                                lang.t("drawing-tr-issue-dangling-ref", "TT has a * reference note, but the sheet has no * dimensions.").to_owned()
                            }
                            NormcontrolIssue::MissingControlledNote => lang
                                .t("drawing-tr-issue-missing-ctrl", "The sheet has ** controlled dimensions, but TT lacks the ** note.")
                                .to_owned(),
                            NormcontrolIssue::DanglingControlledNote => lang
                                .t("drawing-tr-issue-dangling-ctrl", "TT has a ** controlled note, but the sheet has no ** dimensions.")
                                .to_owned(),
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
                        };
                        ui.colored_label(ui.visuals().warn_fg_color, format!("• {line}"));
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if crate::icons::button(
                        ui,
                        crate::icons::Icon::Done,
                        lang.t("drawing-view-apply", "Apply"),
                        lang.t("drawing-view-apply", "Apply"),
                        true,
                    )
                    .clicked()
                    {
                        outcome = Some(RequirementsOutcome::Commit(split_lines(&self.text)));
                    }
                    if crate::icons::button(ui, crate::icons::Icon::Failed, lang.t("cancel", "Cancel"), lang.t("cancel", "Cancel"), true).clicked() {
                        outcome = Some(RequirementsOutcome::Cancel);
                    }
                });
            });
        if !open && outcome.is_none() {
            outcome = Some(RequirementsOutcome::Cancel);
        }
        outcome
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
