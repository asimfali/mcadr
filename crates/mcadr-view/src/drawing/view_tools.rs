//! Interactive drawing view tools: Auxiliary (`AuxiliaryView`), Local (`LocalView`),
//! Crop (`ViewBreak`), Part Break (`PartBreak`), and Local Section (`LocalSection`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Color32, Painter, Pos2, Stroke, vec2};
use mcadr_brep::TopoId;
use mcadr_drawing::sheet::PartBreakStyle;
use mcadr_model::drawing::dimensions::DimensionView;
use mcadr_model::drawing::{
    AuxiliaryView, BreakAxis, BreakLineStyle, ComplexSection, ComplexSectionPath, CropSide, DETAIL_SHELF_MIN_CLEARANCE_MM, DRAWING_SCALES,
    DetailView, DrawingPage, DrawingView as ModelView, FlatChoice, FlatView, HalfSectionSide, LocalBoundary, LocalSection, LocalSectionDepth,
    LocalView, PartBreak, ProjectionDirection, ProjectionPreview, ProjectionSide, SectionKind, SectionSupports, SectionView, SupportError,
    UnhatchedExclusion, ViewBreak, ViewReference, ViewSource, detail_callout_leader,
};

use super::SELECTED;
use crate::i18n::I18n;
use crate::icons::{self, Icon};

const PREVIEW_SECTION_STROKE: Color32 = Color32::from_rgb(45, 125, 210);

fn preview_cut_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(225, 106, 32, 38)
}

fn preview_removed_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(200, 60, 45, 42)
}

pub(super) fn preview_section_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(45, 125, 210, 42)
}

fn preview_existing_stroke() -> Color32 {
    Color32::from_rgba_unmultiplied(110, 110, 120, 180)
}

/// Kind selector for toolbar tiles and action dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewToolKind {
    Auxiliary,
    Local,
    Detail,
    Crop,
    PartBreak,
    LocalSection,
    ComplexSection,
    Flat,
}

/// Active view tool on the drawing canvas.
#[derive(Clone, Debug)]
pub(crate) enum ViewTool {
    Auxiliary(AuxiliaryTool),
    Local(LocalTool),
    Detail(DetailTool),
    Crop(CropTool),
    PartBreak(PartBreakTool),
    LocalSection(LocalSectionTool),
    ComplexSection(ComplexSectionTool),
    Flat(FlatTool),
}

/// One undoable document edit emitted by a view tool.
#[allow(clippy::enum_variant_names)]
#[derive(Clone, Debug)]
pub(crate) enum ToolCommit {
    AddView { sheet: usize, view: Box<ModelView> },
    SetAuxiliary { sheet: usize, view: DimensionView, auxiliary: Option<AuxiliaryView>, detached: Option<bool> },
    SetLocal { sheet: usize, view: DimensionView, local: Option<LocalView>, detached: Option<bool> },
    SetDetail { sheet: usize, view: DimensionView, detail: Option<DetailView>, scale: Option<f64> },
    SetComplexSection { sheet: usize, view: DimensionView, complex_section: Option<ComplexSection> },
    SetViewCallout { sheet: usize, view: DimensionView, label_note: Option<String>, label_offset: Option<[f64; 2]>, arrow_offset: Option<[f64; 2]> },
    DeleteView { sheet: usize, view: DimensionView },
    SetCrop { sheet: usize, view: DimensionView, crop: Option<ViewBreak> },
    SetPartBreaks { sheet: usize, view: DimensionView, breaks: Vec<PartBreak>, close: bool },
    SetLocalSections { sheet: usize, view: DimensionView, local_sections: Vec<LocalSection>, close: bool },
    SetSheetFlat { sheet: usize, flat: Option<FlatView> },
}

impl ToolCommit {
    /// Remap the placeholder sheet index carried from preview to the actual document sheet index.
    pub(crate) fn with_sheet(self, sheet: usize) -> Self {
        match self {
            Self::AddView { view, .. } => Self::AddView { sheet, view },
            Self::SetAuxiliary { view, auxiliary, detached, .. } => Self::SetAuxiliary { sheet, view, auxiliary, detached },
            Self::SetLocal { view, local, detached, .. } => Self::SetLocal { sheet, view, local, detached },
            Self::SetDetail { view, detail, scale, .. } => Self::SetDetail { sheet, view, detail, scale },
            Self::SetComplexSection { view, complex_section, .. } => Self::SetComplexSection { sheet, view, complex_section },
            Self::SetViewCallout { view, label_note, label_offset, arrow_offset, .. } => {
                Self::SetViewCallout { sheet, view, label_note, label_offset, arrow_offset }
            }
            Self::DeleteView { view, .. } => Self::DeleteView { sheet, view },
            Self::SetCrop { view, crop, .. } => Self::SetCrop { sheet, view, crop },
            Self::SetPartBreaks { view, breaks, close, .. } => Self::SetPartBreaks { sheet, view, breaks, close },
            Self::SetLocalSections { view, local_sections, close, .. } => Self::SetLocalSections { sheet, view, local_sections, close },
            Self::SetSheetFlat { flat, .. } => Self::SetSheetFlat { sheet, flat },
        }
    }
}

impl ViewTool {
    pub(crate) fn new(kind: ViewToolKind) -> Self {
        match kind {
            ViewToolKind::Auxiliary => Self::Auxiliary(AuxiliaryTool::default()),
            ViewToolKind::Local => Self::Local(LocalTool::default()),
            ViewToolKind::Detail => Self::Detail(DetailTool::default()),
            ViewToolKind::Crop => Self::Crop(CropTool::default()),
            ViewToolKind::PartBreak => Self::PartBreak(PartBreakTool::default()),
            ViewToolKind::LocalSection => Self::LocalSection(LocalSectionTool::default()),
            ViewToolKind::ComplexSection => Self::ComplexSection(ComplexSectionTool::default()),
            ViewToolKind::Flat => Self::Flat(FlatTool::default()),
        }
    }

    pub(crate) fn kind(&self) -> ViewToolKind {
        match self {
            Self::Auxiliary(_) => ViewToolKind::Auxiliary,
            Self::Local(_) => ViewToolKind::Local,
            Self::Detail(_) => ViewToolKind::Detail,
            Self::Crop(_) => ViewToolKind::Crop,
            Self::PartBreak(_) => ViewToolKind::PartBreak,
            Self::LocalSection(_) => ViewToolKind::LocalSection,
            Self::ComplexSection(_) => ViewToolKind::ComplexSection,
            Self::Flat(_) => ViewToolKind::Flat,
        }
    }

    pub(crate) fn wants_tab(&self) -> bool {
        matches!(self, Self::Crop(_) | Self::PartBreak(_))
    }

    pub(crate) fn wants_enter(&self) -> bool {
        matches!(self, Self::Crop(_) | Self::PartBreak(_) | Self::LocalSection(_) | Self::ComplexSection(_))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn preview_and_interact(
        &mut self,
        page_index: usize,
        page: &DrawingPage,
        view_key: DimensionView,
        pages_generation: u64,
        default_scale: Option<f64>,
        painter: &Painter,
        point: impl Fn([f64; 2]) -> Pos2,
        hover_paper: Option<[f64; 2]>,
        click_paper: Option<[f64; 2]>,
        enter_pressed: bool,
        tab_pressed: bool,
        double_clicked: bool,
    ) -> Option<ToolCommit> {
        if view_key == DimensionView::Flat {
            return match self {
                Self::PartBreak(tool) => {
                    tool.preview_and_interact(page, view_key, painter, point, hover_paper, click_paper, enter_pressed, tab_pressed)
                }
                _ => None,
            };
        }
        let model_view = page.views.iter().find(|v| v.key() == view_key)?;
        match self {
            Self::Auxiliary(tool) => {
                tool.sync_from(page_index, model_view, pages_generation, None);
                tool.preview_and_interact(page_index, page, model_view, pages_generation, default_scale, painter, point, hover_paper, click_paper)
            }
            Self::Local(tool) => {
                tool.sync_from(page_index, page, model_view, pages_generation, None);
                tool.preview_and_interact(page_index, page, model_view, default_scale, painter, point, hover_paper, click_paper)
            }
            Self::Detail(tool) => {
                tool.sync_from(page_index, page, model_view, pages_generation, None);
                tool.preview_and_interact(page_index, page, model_view, painter, point, hover_paper, click_paper)
            }
            Self::Crop(tool) => {
                tool.sync_from(page_index, page, model_view, pages_generation);
                tool.preview_and_interact(page, view_key, painter, point, hover_paper, click_paper, enter_pressed, tab_pressed)
            }
            Self::PartBreak(tool) => {
                tool.sync_from(page_index, page, model_view, pages_generation);
                tool.preview_and_interact(page, view_key, painter, point, hover_paper, click_paper, enter_pressed, tab_pressed)
            }
            Self::LocalSection(tool) => {
                tool.sync_from(page_index, model_view, pages_generation);
                tool.preview_and_interact(page, view_key, painter, point, hover_paper, click_paper, enter_pressed, double_clicked)
            }
            Self::ComplexSection(tool) => {
                tool.sync_from(page_index, model_view, pages_generation, None);
                tool.preview_and_interact(
                    page_index,
                    page,
                    model_view,
                    default_scale,
                    painter,
                    point,
                    hover_paper,
                    click_paper,
                    enter_pressed,
                    double_clicked,
                )
            }
            Self::Flat(tool) => tool.preview_and_interact(page_index, page, painter, point, hover_paper, click_paper),
        }
    }
}

// ---------------------------------------------------------------------------
// Flat pattern view tool (FlatView)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(crate) struct FlatTool {
    initialized: bool,
    model: Option<PathBuf>,
    level: Option<String>,
    levels: Vec<String>,
    choices: Vec<FlatChoice>,
    selected: usize,
    /// `None` = auto-fit scale from standard reductions, `Some(s)` = explicit model mm / paper mm.
    scale: Option<f64>,
    error: Option<String>,
}

impl FlatTool {
    fn load_model(&mut self, drawing: &Path, model: &Path, sources: &super::OpenModels) -> Result<(), String> {
        let disk;
        let doc = match sources.lookup(model) {
            Some(doc) => doc,
            None => {
                disk = mcadr_model::parse_doc(&std::fs::read_to_string(model).map_err(|e| format!("{}: {e}", model.display()))?)
                    .map_err(|e| e.to_string())?;
                &disk
            }
        };
        self.levels = doc.levels.keys().cloned().collect();
        self.level = self.level.take().filter(|name| doc.levels.contains_key(name));
        self.choices = ViewSource::flat_choices(drawing, model, doc, self.level.as_deref())?;
        Ok(())
    }

    fn reload(&mut self, drawing: &Path, sources: &super::OpenModels) {
        self.error = None;
        let Some(model) = self.model.clone() else {
            self.levels.clear();
            self.choices.clear();
            self.selected = 0;
            return;
        };
        match self.load_model(drawing, &model, sources) {
            Ok(()) => {
                if self.selected >= self.choices.len() {
                    self.selected = 0;
                }
            }
            Err(error) => {
                self.levels.clear();
                self.choices.clear();
                self.selected = 0;
                self.error = Some(error);
            }
        }
    }

    fn init_if_needed(&mut self, drawing: &Path, existing: Option<&FlatView>, sources: &super::OpenModels) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        if let Some(flat) = existing {
            self.model = Some(drawing.with_file_name(&flat.source.document));
            self.level = flat.source.level.clone();
            self.scale = flat.scale;
            self.reload(drawing, sources);
            if let Some(pos) = self.choices.iter().position(|c| c.source.output == flat.source.output) {
                self.selected = pos;
            }
            return;
        }
        // Auto-discover the first open model that actually has an enabled unfold feature.
        for open in sources.open_models() {
            self.model = Some(open.path.clone());
            self.level = open.level.clone();
            self.reload(drawing, sources);
            if !self.choices.is_empty() {
                return;
            }
        }
        // Otherwise fall back to the default open model (if any) so user sees why none matched.
        if let Some(default) = sources.default_model() {
            self.model = Some(default.path.clone());
            self.level = default.level.clone();
            self.reload(drawing, sources);
        } else {
            self.model = None;
            self.level = None;
            self.levels.clear();
            self.choices.clear();
            self.error = None;
        }
    }

    fn effective_scale(&self, page: &DrawingPage, size: [f64; 2]) -> f64 {
        if let Some(s) = self.scale {
            return s;
        }
        let margin = 12.0;
        let [_, _, area_w, area_h] = page.view_area_mm();
        let avail_w = (area_w - 2.0 * margin).max(1.0);
        let avail_h = (area_h - 2.0 * margin).max(1.0);
        DRAWING_SCALES
            .iter()
            .copied()
            .map(|(s, _)| s)
            .filter(|&s| s >= 1.0)
            .find(|&s| size[0] / s <= avail_w && size[1] / s <= avail_h)
            .unwrap_or(1.0)
    }

    pub(crate) fn preview_and_interact(
        &mut self,
        page_index: usize,
        page: &DrawingPage,
        painter: &Painter,
        point: impl Fn([f64; 2]) -> Pos2,
        hover_paper: Option<[f64; 2]>,
        click_paper: Option<[f64; 2]>,
    ) -> Option<ToolCommit> {
        let choice = self.choices.get(self.selected)?;
        let scale = self.effective_scale(page, choice.size);
        let w = choice.size[0] / scale;
        let h = choice.size[1] / scale;

        if let Some(origin) = hover_paper {
            let [area_x, area_y, area_w, area_h] = page.view_area_mm();
            let fits = origin[0] >= area_x && origin[1] >= area_y && origin[0] + w <= area_x + area_w && origin[1] + h <= area_y + area_h;
            let stroke = super::placement::preview_stroke(fits);
            let p0 = point([origin[0], origin[1]]);
            let p1 = point([origin[0] + w, origin[1]]);
            let p2 = point([origin[0] + w, origin[1] + h]);
            let p3 = point([origin[0], origin[1] + h]);
            painter.add(egui::Shape::closed_line(vec![p0, p1, p2, p3], stroke));
            // Subtle bend-line cues inside the preview box.
            let b1_a = point([origin[0] + w * 0.33, origin[1]]);
            let b1_b = point([origin[0] + w * 0.33, origin[1] + h]);
            let b2_a = point([origin[0] + w * 0.67, origin[1]]);
            let b2_b = point([origin[0] + w * 0.67, origin[1] + h]);
            painter.add(egui::Shape::dashed_line(&[b1_a, b1_b], stroke, 4.0, 3.0));
            painter.add(egui::Shape::dashed_line(&[b2_a, b2_b], stroke, 4.0, 3.0));
            let label = DRAWING_SCALES
                .iter()
                .find(|(s, _)| (*s - scale).abs() <= f64::EPSILON)
                .map_or_else(|| format!("1:{scale}"), |(_, text)| (*text).to_owned());
            painter.text(
                point([origin[0] + w * 0.5, origin[1] + h * 0.5]),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(11.0),
                stroke.color,
            );
        }

        click_paper.map(|origin| ToolCommit::SetSheetFlat {
            sheet: page_index,
            flat: Some(FlatView { source: choice.source.clone(), origin: Some(origin), scale: self.scale, rotated_90: false, breaks: Vec::new() }),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn panel(
        &mut self,
        ui: &mut egui::Ui,
        lang: &I18n,
        drawing: &Path,
        sheet: usize,
        existing: Option<&FlatView>,
        pick: &mut impl FnMut(Option<PathBuf>) -> Option<PathBuf>,
        sources: &mut impl FnMut() -> super::OpenModels,
    ) -> Option<ToolCommit> {
        let captured = sources();
        self.init_if_needed(drawing, existing, &captured);
        let open: Vec<(PathBuf, Option<String>)> = captured.open_models().iter().map(|m| (m.path.clone(), m.level.clone())).collect();
        let mut chosen_model = None;
        let mut chosen_level: Option<Option<String>> = None;
        let mut commit = None;

        ui.label(lang.t("drawing-view-flat-hint", "Hover over a sheet and click to place · Esc to cancel"));
        ui.horizontal_wrapped(|ui| {
            if !open.is_empty() {
                let current = self.model.as_ref().and_then(|p| p.file_name()).unwrap_or_default().to_string_lossy();
                egui::ComboBox::from_id_salt("flat-view-model").selected_text(current).show_ui(ui, |ui| {
                    for (path, level) in &open {
                        let selected = self.model.as_deref() == Some(path.as_path());
                        if ui.selectable_label(selected, path.file_name().unwrap_or_default().to_string_lossy()).clicked() {
                            chosen_model = Some((path.clone(), level.clone()));
                        }
                    }
                });
            }
            let choose = lang.t("drawing-view-flat-choose-model", "Choose model file…");
            if icons::button(ui, Icon::Folder, choose, choose, true).clicked()
                && let Some(path) = pick(drawing.parent().map(Path::to_owned))
            {
                chosen_model = Some((path, None));
            }
            if let Some(model) = &self.model {
                ui.label(model.file_name().unwrap_or_default().to_string_lossy()).on_hover_text(model.display().to_string());
            }
        });

        if !self.levels.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-view-flat-level", "Configuration"));
                let base = lang.t("drawing-source-base", "Base model");
                let current = self.level.as_deref().unwrap_or(base).to_owned();
                egui::ComboBox::from_id_salt("flat-view-level").selected_text(current).show_ui(ui, |ui| {
                    for name in std::iter::once(None).chain(self.levels.iter().map(Some)) {
                        let label = name.map_or(base, String::as_str);
                        if ui.selectable_label(self.level.as_ref() == name, label).clicked() {
                            chosen_level = Some(name.cloned());
                        }
                    }
                });
            });
        }

        if let Some((model, level)) = chosen_model {
            self.model = Some(model);
            self.level = level;
            self.selected = 0;
            self.reload(drawing, &captured);
        } else if let Some(level) = chosen_level {
            self.level = level;
            self.selected = 0;
            self.reload(drawing, &captured);
        }

        if self.choices.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-view-flat-feature", "Unfold"));
                let current = self.choices.get(self.selected).map_or("—", |c| c.name.as_str());
                egui::ComboBox::from_id_salt("flat-view-feature").selected_text(current).show_ui(ui, |ui| {
                    for (idx, choice) in self.choices.iter().enumerate() {
                        if ui.selectable_label(self.selected == idx, choice.name.as_str()).clicked() {
                            self.selected = idx;
                        }
                    }
                });
            });
        } else if let Some(choice) = self.choices.first() {
            ui.weak(format!("{}: {} ({:.1} × {:.1} mm)", lang.t("drawing-view-flat-feature", "Unfold"), choice.name, choice.size[0], choice.size[1]));
        }

        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        } else if self.model.is_some() && self.choices.is_empty() {
            ui.label(lang.t("drawing-view-flat-none", "No unfold features in this configuration."));
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-scale", "Scale"));
            let auto_label = lang.t("drawing-view-flat-auto-scale", "Auto");
            if ui.selectable_label(self.scale.is_none(), auto_label).clicked() {
                self.scale = None;
            }
            for &(scale, label) in &DRAWING_SCALES {
                if scale < 1.0 {
                    continue;
                }
                let selected = self.scale.is_some_and(|s| (s - scale).abs() <= f64::EPSILON);
                if ui.selectable_label(selected, label).clicked() {
                    self.scale = Some(scale);
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            let can_place = self.choices.get(self.selected).is_some();
            let place_label = lang.t("drawing-view-flat-place", "Place on sheet");
            if ui.add_enabled(can_place, egui::Button::new(place_label)).clicked()
                && let Some(choice) = self.choices.get(self.selected)
            {
                commit = Some(ToolCommit::SetSheetFlat {
                    sheet,
                    flat: Some(FlatView { source: choice.source.clone(), origin: None, scale: self.scale, rotated_90: false, breaks: Vec::new() }),
                });
            }
            if existing.is_some() {
                let remove_label = lang.t("drawing-view-flat-remove", "Remove flat pattern");
                if ui.button(remove_label).clicked() {
                    commit = Some(ToolCommit::SetSheetFlat { sheet, flat: None });
                }
            }
        });

        commit
    }
}

// ---------------------------------------------------------------------------
// Auxiliary view tool (AuxiliaryView)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct AuxiliaryTool {
    loaded_for: Option<(usize, DimensionView)>,
    loaded_gen: u64,
    direction: ProjectionDirection,
    picked_edge: Option<([f64; 2], [f64; 2], [f64; 2])>,
    edge_flipped: bool,
    side: ProjectionSide,
    detached: bool,
    letter: String,
    letter_edited: bool,
    auto_letter: String,
    rotation_deg: f64,
    cached_proj: Option<(ProjectionDirection, u64, Arc<ProjectionPreview>)>,
    error: Option<String>,
}

impl std::fmt::Debug for AuxiliaryTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuxiliaryTool")
            .field("direction", &self.direction)
            .field("picked_edge", &self.picked_edge)
            .field("edge_flipped", &self.edge_flipped)
            .field("side", &self.side)
            .field("detached", &self.detached)
            .field("letter", &self.letter)
            .field("rotation_deg", &self.rotation_deg)
            .finish()
    }
}

impl Default for AuxiliaryTool {
    fn default() -> Self {
        Self {
            loaded_for: None,
            loaded_gen: 0,
            direction: ProjectionDirection::Top,
            picked_edge: None,
            edge_flipped: false,
            side: ProjectionSide::Below,
            detached: false,
            letter: String::new(),
            letter_edited: false,
            auto_letter: String::new(),
            rotation_deg: 0.0,
            cached_proj: None,
            error: None,
        }
    }
}

impl AuxiliaryTool {
    fn sync_from(&mut self, page_index: usize, parent: &ModelView, generation: u64, auto_letter: Option<String>) {
        if let Some(next_letter) = auto_letter
            && self.auto_letter != next_letter
        {
            self.auto_letter = next_letter;
            let is_inclined = matches!(self.direction, ProjectionDirection::Inclined { .. });
            if !self.letter_edited && (self.detached || self.rotation_deg != 0.0 || is_inclined) {
                self.letter = self.auto_letter.clone();
            }
        }
        let key = parent.key();
        if self.loaded_for == Some((page_index, key)) && self.loaded_gen == generation {
            return;
        }
        let same_parent = self.loaded_for == Some((page_index, key));
        self.loaded_for = Some((page_index, key));
        self.loaded_gen = generation;
        if !same_parent {
            self.direction = parent.direction.projected(self.side).unwrap_or(ProjectionDirection::Top);
            self.picked_edge = None;
            self.edge_flipped = false;
            self.cached_proj = None;
            self.error = None;
            if !self.letter_edited && !self.auto_letter.is_empty() && (self.detached || self.rotation_deg != 0.0) {
                self.letter = self.auto_letter.clone();
            }
        }
    }

    fn resolve_projection(&mut self, page: &DrawingPage, generation: u64) -> Option<Arc<ProjectionPreview>> {
        if let Some((dir, cached_gen, proj)) = &self.cached_proj
            && *dir == self.direction
            && *cached_gen == generation
        {
            return Some(Arc::clone(proj));
        }
        match page.prepare_projection(self.direction) {
            Ok(proj) => {
                self.error = None;
                self.cached_proj = Some((self.direction, generation, Arc::clone(&proj)));
                Some(proj)
            }
            Err(err) => {
                self.error = Some(err);
                self.cached_proj = None;
                None
            }
        }
    }

    fn resolved_letter(&self, needs_mark: bool) -> Option<String> {
        let trimmed = self.letter.trim();
        if !trimmed.is_empty() {
            Some(trimmed.to_owned())
        } else if needs_mark && !self.auto_letter.is_empty() {
            Some(self.auto_letter.clone())
        } else {
            None
        }
    }

    fn apply_picked_edge(&mut self, parent: &ModelView, p0: [f64; 2], p1: [f64; 2], n2d: [f64; 2]) -> bool {
        let Some(dir) = direction_from_edge(parent, p0, p1, n2d) else {
            return false;
        };
        self.direction = dir;
        if let Some(side) = parent.direction.side_of(dir) {
            self.side = side;
        }
        self.picked_edge = Some((p0, p1, n2d));
        self.edge_flipped = false;
        self.cached_proj = None;
        self.error = None;
        let is_inclined = matches!(dir, ProjectionDirection::Inclined { .. });
        if is_inclined && self.letter.trim().is_empty() && !self.auto_letter.is_empty() {
            self.letter = self.auto_letter.clone();
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn preview_and_interact(
        &mut self,
        page_index: usize,
        page: &DrawingPage,
        parent: &ModelView,
        generation: u64,
        default_scale: Option<f64>,
        painter: &Painter,
        point: impl Fn([f64; 2]) -> Pos2,
        hover_paper: Option<[f64; 2]>,
        click_paper: Option<[f64; 2]>,
    ) -> Option<ToolCommit> {
        let cursor = click_paper.or(hover_paper)?;
        let Some((ep0, ep1, base_n2d)) = self.picked_edge else {
            if let Some((p0, p1, n2d)) = pick_parent_edge_within(page, parent, cursor, AUX_EDGE_PICK_MM) {
                paint_edge_normal_arrow(painter, p0, p1, n2d, &point, SELECTED);
                if click_paper.is_some() {
                    self.apply_picked_edge(parent, p0, p1, n2d);
                }
            }
            return None;
        };

        let mid = [f64::midpoint(ep0[0], ep1[0]), f64::midpoint(ep0[1], ep1[1])];
        let signed = (cursor[0] - mid[0]) * base_n2d[0] + (cursor[1] - mid[1]) * base_n2d[1];
        let next_flipped = if self.detached { self.edge_flipped } else { signed < -1.0 };
        if next_flipped != self.edge_flipped {
            let flipped_n2d = if next_flipped { [-base_n2d[0], -base_n2d[1]] } else { base_n2d };
            if let Some(dir) = direction_from_edge(parent, ep0, ep1, flipped_n2d) {
                self.edge_flipped = next_flipped;
                self.direction = dir;
                if let Some(side) = parent.direction.side_of(dir) {
                    self.side = side;
                }
                self.cached_proj = None;
                self.error = None;
            }
        }
        let active_n2d = if self.edge_flipped { [-base_n2d[0], -base_n2d[1]] } else { base_n2d };

        let projection = self.resolve_projection(page, generation)?;
        let scale = default_scale.unwrap_or(parent.scale);
        let next_id = super::placement::next_instance(page.views.iter().filter_map(|v| v.id))?;
        let is_inclined = matches!(self.direction, ProjectionDirection::Inclined { .. });
        let needs_mark = self.detached || self.rotation_deg != 0.0 || is_inclined;
        let letter = self.resolved_letter(needs_mark);
        let mut candidate = ModelView {
            support: None,
            plane: None,
            parent: Some(parent.key()),
            section: None,
            complex_section: None,
            auxiliary: Some(AuxiliaryView { letter: letter.clone(), rotation_deg: self.rotation_deg }),
            local: None,
            detail: None,
            crop: None,
            local_sections: Vec::new(),
            breaks: Vec::new(),
            side: (!self.detached && !is_inclined).then_some(self.side),
            legacy_key: None,
            detached: self.detached,
            id: Some(next_id),
            direction: self.direction,
            origin: [0.0, 0.0],
            scale,
            label_note: None,
            label_offset: None,
            arrow_offset: None,
        };
        let size = projection.view_size(&candidate);
        let mut origin = [cursor[0] - size[0] * 0.5, cursor[1] - size[1] * 0.5];
        if !self.detached {
            let t = (cursor[0] - mid[0]) * active_n2d[0] + (cursor[1] - mid[1]) * active_n2d[1];
            let projected_center = [mid[0] + active_n2d[0] * t, mid[1] + active_n2d[1] * t];
            origin = [projected_center[0] - size[0] * 0.5, projected_center[1] - size[1] * 0.5];
        }
        candidate.origin = origin;

        let valid = projection.fits_placement(page, &candidate);

        // Allow interactively re-picking a different parent edge when cursor is on the parent view.
        if !valid
            && let Some((np0, np1, nn2d)) = pick_parent_edge_within(page, parent, cursor, AUX_EDGE_REPICK_MM)
            && !same_edge(ep0, ep1, np0, np1)
        {
            paint_edge_normal_arrow(painter, np0, np1, nn2d, &point, SELECTED);
            if click_paper.is_some() {
                self.apply_picked_edge(parent, np0, np1, nn2d);
            }
            return None;
        }

        let stroke = super::placement::preview_stroke(valid);

        let p0 = [origin[0], origin[1]];
        let p1 = [origin[0] + size[0], origin[1] + size[1]];
        let rect = egui::Rect::from_two_pos(point(p0), point(p1));
        painter.rect_filled(rect, 0.0, preview_section_fill());
        painter.rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Middle);

        let center = [origin[0] + size[0] * 0.5, origin[1] + size[1] * 0.5];
        let angle = self.rotation_deg.to_radians();
        let (sin_a, cos_a) = libm::sincos(angle);
        let rot = |p: [f64; 2]| -> [f64; 2] { if self.rotation_deg == 0.0 { p } else { rotate_2d(p, center, sin_a, cos_a) } };
        for seg in projection.view_lines(&candidate) {
            painter.line_segment([point(rot(seg[0])), point(rot(seg[1]))], stroke);
        }
        for (c, r, start, sweep) in projection.view_arcs(&candidate) {
            let pts = arc_polyline(c, r, start, sweep, |p| point(rot(p)));
            if pts.len() >= 2 {
                painter.add(egui::Shape::line(pts, stroke));
            }
        }

        paint_edge_normal_arrow(painter, ep0, ep1, active_n2d, &point, stroke.color);
        if !self.detached {
            painter.add(egui::Shape::dashed_line(&[point(mid), point(center)], Stroke::new(1.0, stroke.color), 4.0, 3.0));
        }

        if needs_mark {
            let display_letter = letter.as_deref().unwrap_or("А");
            let label = if self.rotation_deg != 0.0 || is_inclined { format!("{display_letter} \u{21BA}") } else { display_letter.to_owned() };
            let label_pos = point([origin[0] + size[0] * 0.5, origin[1] + size[1] + 4.0]);
            painter.text(label_pos, egui::Align2::CENTER_BOTTOM, label, egui::FontId::proportional(13.0), stroke.color);
            let text_pos = point([mid[0] + active_n2d[0] * 14.5, mid[1] + active_n2d[1] * 14.5]);
            painter.text(text_pos, egui::Align2::CENTER_CENTER, display_letter, egui::FontId::proportional(13.0), stroke.color);
        }

        if click_paper.is_some() && valid {
            return Some(ToolCommit::AddView { sheet: page_index, view: Box::new(candidate) });
        }
        None
    }

    fn panel(&mut self, ui: &mut egui::Ui, lang: &I18n) {
        if self.picked_edge.is_some() {
            ui.label(lang.t("drawing-view-auxiliary-place-hint", "Move cursor to the desired side and click on the sheet to place · Esc to cancel"));
        } else {
            ui.label(lang.t("drawing-view-auxiliary-hint", "Click an edge on the parent view · Esc to cancel"));
        }

        ui.horizontal_wrapped(|ui| {
            let linked_label = lang.t("drawing-view-param-linked", "Linked to parent");
            if icons::tile(ui, linked_label, linked_label, !self.detached, true, |p, c, col| paint_link_mode(p, c, false, col)).clicked() {
                self.detached = false;
            }
            let detached_label = lang.t("drawing-view-param-detached", "Detached");
            if icons::tile(ui, detached_label, detached_label, self.detached, true, |p, c, col| paint_link_mode(p, c, true, col)).clicked() {
                self.detached = true;
                if self.letter.trim().is_empty() && !self.auto_letter.is_empty() {
                    self.letter = self.auto_letter.clone();
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-letter", "Letter"));
            let resp = ui.add(egui::TextEdit::singleline(&mut self.letter).id_salt("drawing-aux-letter").desired_width(48.0));
            if resp.changed() {
                self.letter_edited = true;
            }
            let is_inclined = matches!(self.direction, ProjectionDirection::Inclined { .. });
            if self.detached || self.rotation_deg != 0.0 || is_inclined {
                let shown = self.resolved_letter(true).unwrap_or_default();
                if (self.rotation_deg != 0.0 || is_inclined) && !shown.is_empty() {
                    ui.label(format!("{shown} \u{21BA}"));
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-rotation", "Rotation, °"));
            if ui.add(egui::DragValue::new(&mut self.rotation_deg).speed(1.0).range(-180.0..=180.0).max_decimals(1)).changed()
                && self.rotation_deg != 0.0
                && self.letter.trim().is_empty()
                && !self.auto_letter.is_empty()
            {
                self.letter = self.auto_letter.clone();
            }
            if ui.small_button("0°").clicked() {
                self.rotation_deg = 0.0;
            }
        });

        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
    }
}

// ---------------------------------------------------------------------------
// Local view tool (LocalView)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalStep {
    PickCenter,
    PickRadius,
    Place,
}

#[derive(Clone, Debug)]
pub(crate) struct LocalTool {
    loaded_for: Option<(usize, DimensionView)>,
    loaded_gen: u64,
    step: LocalStep,
    center: [f64; 2],
    radius: f64,
    boundary: LocalBoundary,
    side: ProjectionSide,
    detached: bool,
    letter: String,
    letter_edited: bool,
    auto_letter: String,
    error: Option<String>,
}

impl Default for LocalTool {
    fn default() -> Self {
        Self {
            loaded_for: None,
            loaded_gen: 0,
            step: LocalStep::PickCenter,
            center: [0.0, 0.0],
            radius: 10.0,
            boundary: LocalBoundary::Wavy,
            side: ProjectionSide::Below,
            detached: true,
            letter: String::new(),
            letter_edited: false,
            auto_letter: String::new(),
            error: None,
        }
    }
}

impl LocalTool {
    fn sync_from(&mut self, page_index: usize, page: &DrawingPage, parent: &ModelView, generation: u64, auto_letter: Option<String>) {
        if let Some(next_letter) = auto_letter
            && self.auto_letter != next_letter
        {
            self.auto_letter = next_letter;
            if !self.letter_edited && self.detached {
                self.letter = self.auto_letter.clone();
            }
        }
        let key = parent.key();
        if self.loaded_for == Some((page_index, key)) && self.loaded_gen == generation {
            return;
        }
        let same_parent = self.loaded_for == Some((page_index, key));
        self.loaded_for = Some((page_index, key));
        self.loaded_gen = generation;
        if !same_parent {
            self.step = LocalStep::PickCenter;
            self.error = None;
            if let Some((lo, hi)) = page.view_local_bounds(key) {
                self.center = [f64::midpoint(lo[0], hi[0]), f64::midpoint(lo[1], hi[1])];
                let min_span = (hi[0] - lo[0]).min(hi[1] - lo[1]).abs();
                self.radius = (min_span * 0.2).max(2.0);
            }
            if !self.letter_edited && self.detached && !self.auto_letter.is_empty() {
                self.letter = self.auto_letter.clone();
            }
        }
    }

    fn resolved_letter(&self) -> Option<String> {
        let trimmed = self.letter.trim();
        if !trimmed.is_empty() {
            Some(trimmed.to_owned())
        } else if self.detached && !self.auto_letter.is_empty() {
            Some(self.auto_letter.clone())
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn preview_and_interact(
        &mut self,
        page_index: usize,
        page: &DrawingPage,
        parent: &ModelView,
        default_scale: Option<f64>,
        painter: &Painter,
        point: impl Fn([f64; 2]) -> Pos2,
        hover_paper: Option<[f64; 2]>,
        click_paper: Option<[f64; 2]>,
    ) -> Option<ToolCommit> {
        let parent_key = parent.key();
        let bounds = page.view_local_bounds(parent_key);
        let inside_parent = |paper: [f64; 2]| -> Option<[f64; 2]> {
            let local = page.view_paper_to_local(parent_key, paper)?;
            if let Some((lo, hi)) = bounds {
                (local[0] >= lo[0] && local[0] <= hi[0] && local[1] >= lo[1] && local[1] <= hi[1]).then_some(local)
            } else {
                Some(local)
            }
        };

        let mut zone_center = self.center;
        let mut zone_radius = self.radius;

        match self.step {
            LocalStep::PickCenter => {
                if let Some(paper) = click_paper
                    && let Some(local) = inside_parent(paper)
                {
                    self.center = local;
                    self.step = LocalStep::PickRadius;
                    self.error = None;
                    paint_local_boundary_on_parent(page, parent_key, self.center, self.radius, self.boundary, painter, &point, SELECTED);
                    return None;
                }
                if let Some(hover) = hover_paper
                    && let Some(local) = inside_parent(hover)
                {
                    zone_center = local;
                    let sp = point(hover);
                    painter.line_segment([sp - vec2(6.0, 0.0), sp + vec2(6.0, 0.0)], Stroke::new(1.2, SELECTED));
                    painter.line_segment([sp - vec2(0.0, 6.0), sp + vec2(0.0, 6.0)], Stroke::new(1.2, SELECTED));
                }
            }
            LocalStep::PickRadius => {
                if let Some(paper) = click_paper
                    && let Some(local) = inside_parent(paper)
                {
                    self.radius = libm::hypot(local[0] - self.center[0], local[1] - self.center[1]).max(0.5);
                    self.step = LocalStep::Place;
                    self.error = None;
                    paint_local_boundary_on_parent(page, parent_key, self.center, self.radius, self.boundary, painter, &point, SELECTED);
                    return None;
                }
                if let Some(hover) = hover_paper
                    && let Some(local) = inside_parent(hover)
                {
                    zone_radius = libm::hypot(local[0] - self.center[0], local[1] - self.center[1]).max(0.5);
                }
                paint_local_boundary_on_parent(page, parent_key, zone_center, zone_radius, self.boundary, painter, &point, SELECTED);
                return None;
            }
            LocalStep::Place => {}
        }

        paint_local_boundary_on_parent(page, parent_key, zone_center, zone_radius, self.boundary, painter, &point, SELECTED);

        let cursor = click_paper.or(hover_paper)?;
        // When still in PickCenter and hovering inside the parent, focus on picking the zone instead of placement preview.
        if self.step == LocalStep::PickCenter && click_paper.is_none() && inside_parent(cursor).is_some() {
            return None;
        }

        let scale = default_scale.unwrap_or(parent.scale);
        let next_id = super::placement::next_instance(page.views.iter().filter_map(|v| v.id))?;
        let d_mm = 2.0 * self.radius / scale;
        let mut origin = [cursor[0] - d_mm * 0.5, cursor[1] - d_mm * 0.5];
        if !self.detached
            && let Some(p_center) = page.view_center(parent)
        {
            let axis = self.side.axis();
            origin[axis] = p_center[axis] - d_mm * 0.5;
        }
        let letter = self.resolved_letter();
        let candidate = ModelView {
            support: None,
            plane: None,
            parent: Some(parent_key),
            section: None,
            complex_section: None,
            auxiliary: None,
            local: Some(LocalView { center: self.center, radius: self.radius, boundary: self.boundary, letter: letter.clone() }),
            detail: None,
            crop: None,
            local_sections: Vec::new(),
            breaks: Vec::new(),
            side: (!self.detached).then_some(self.side),
            legacy_key: None,
            detached: self.detached,
            id: Some(next_id),
            direction: parent.direction,
            origin,
            scale,
            label_note: None,
            label_offset: None,
            arrow_offset: None,
        };

        let valid = local_view_fits(page, origin, d_mm);
        let stroke = super::placement::preview_stroke(valid);

        let paper_center = [origin[0] + d_mm * 0.5, origin[1] + d_mm * 0.5];
        let paper_r = d_mm * 0.5;
        let outline =
            if self.boundary == LocalBoundary::Wavy { circular_wavy_points(paper_center, paper_r) } else { circle_points(paper_center, paper_r) };
        let screen_pts: Vec<Pos2> = outline.into_iter().map(&point).collect();
        if screen_pts.len() >= 3 {
            painter.add(egui::Shape::convex_polygon(screen_pts.clone(), preview_section_fill(), Stroke::NONE));
            painter.add(egui::Shape::closed_line(screen_pts, stroke));
        }

        if !self.detached
            && let Some(p_center) = page.view_center(parent)
        {
            painter.add(egui::Shape::dashed_line(&[point(p_center), point(paper_center)], Stroke::new(1.0, stroke.color), 4.0, 3.0));
        }

        if self.detached {
            let display_letter = letter.as_deref().unwrap_or("Б");
            let label_pos = point([origin[0] + d_mm * 0.5, origin[1] + d_mm + 4.0]);
            painter.text(label_pos, egui::Align2::CENTER_BOTTOM, display_letter, egui::FontId::proportional(13.0), stroke.color);
            paint_arrow_on_parent(painter, parent, display_letter, 1, &point, stroke.color);
        }

        if click_paper.is_some() && valid {
            return Some(ToolCommit::AddView { sheet: page_index, view: Box::new(candidate) });
        }
        None
    }

    fn panel(&mut self, ui: &mut egui::Ui, lang: &I18n) {
        ui.label(lang.t("drawing-view-local-hint", "Pick a zone on the parent view, then click on the sheet · Esc to cancel"));

        ui.horizontal_wrapped(|ui| {
            let pick_label = lang.t("drawing-view-local-pick-zone", "Pick zone on parent");
            if icons::tile(ui, pick_label, pick_label, matches!(self.step, LocalStep::PickCenter | LocalStep::PickRadius), true, |p, c, col| {
                icons::paint(p, c, Icon::Select, col)
            })
            .clicked()
            {
                self.step = LocalStep::PickCenter;
            }
            let place_label = lang.t("drawing-view-place", "Place on sheet");
            if icons::tile(ui, place_label, place_label, self.step == LocalStep::Place, true, icons::view_local).clicked() {
                self.step = LocalStep::Place;
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-boundary-style", "Boundary"));
            for (boundary, label) in [
                (LocalBoundary::Natural, lang.t("drawing-view-param-boundary-natural", "Natural")),
                (LocalBoundary::Wavy, lang.t("drawing-view-param-boundary-wavy", "Wavy")),
            ] {
                if icons::tile(ui, label, label, self.boundary == boundary, true, |p, c, col| paint_local_boundary(p, c, boundary, col)).clicked() {
                    self.boundary = boundary;
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            let linked_label = lang.t("drawing-view-param-linked", "Linked to parent");
            if icons::tile(ui, linked_label, linked_label, !self.detached, true, |p, c, col| paint_link_mode(p, c, false, col)).clicked() {
                self.detached = false;
            }
            let detached_label = lang.t("drawing-view-param-detached", "Detached");
            if icons::tile(ui, detached_label, detached_label, self.detached, true, |p, c, col| paint_link_mode(p, c, true, col)).clicked() {
                self.detached = true;
                if self.letter.trim().is_empty() && !self.auto_letter.is_empty() {
                    self.letter = self.auto_letter.clone();
                }
            }
        });

        if !self.detached {
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-view-param-side", "Projection side"));
                for (side, key, fallback) in [
                    (ProjectionSide::Left, "drawing-project-left", "To the left"),
                    (ProjectionSide::Right, "drawing-project-right", "To the right"),
                    (ProjectionSide::Above, "drawing-project-above", "Above"),
                    (ProjectionSide::Below, "drawing-project-below", "Below"),
                ] {
                    let label = lang.t(key, fallback);
                    if icons::tile(ui, label, label, self.side == side, true, |p, c, col| paint_projection_side(p, c, side, col)).clicked() {
                        self.side = side;
                    }
                }
            });
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-center", "Center"));
            ui.label("X");
            ui.add(egui::DragValue::new(&mut self.center[0]).speed(0.5).max_decimals(2));
            ui.label("Y");
            ui.add(egui::DragValue::new(&mut self.center[1]).speed(0.5).max_decimals(2));
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-radius", "Radius, mm"));
            ui.add(egui::DragValue::new(&mut self.radius).speed(0.5).range(0.5..=500.0).max_decimals(2));
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-letter", "Letter"));
            let resp = ui.add(egui::TextEdit::singleline(&mut self.letter).id_salt("drawing-local-letter").desired_width(48.0));
            if resp.changed() {
                self.letter_edited = true;
            }
        });

        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        if self.step == LocalStep::PickRadius {
            ui.weak(lang.t("drawing-view-local-hint", "Click a second point on the parent to set radius · Esc to cancel"));
        } else {
            ui.weak(lang.t("drawing-view-place", "Click to place · Esc to cancel"));
        }
    }
}

// ---------------------------------------------------------------------------
// Detail view tool (DetailView, including as_section)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct DetailTool {
    loaded_for: Option<(usize, DimensionView)>,
    loaded_gen: u64,
    step: LocalStep,
    center: [f64; 2],
    radius: f64,
    scale: f64,
    letter: String,
    letter_edited: bool,
    auto_letter: String,
    custom_shelf: bool,
    shelf_offset: [f64; 2],
    as_section: bool,
    section_kind: SectionKind,
    section_offset: f64,
    section_dir: ProjectionDirection,
    error: Option<String>,
}

impl Default for DetailTool {
    fn default() -> Self {
        Self {
            loaded_for: None,
            loaded_gen: 0,
            step: LocalStep::PickCenter,
            center: [0.0, 0.0],
            radius: 10.0,
            scale: 0.5, // 2:1 enlargement
            letter: String::new(),
            letter_edited: false,
            auto_letter: String::new(),
            custom_shelf: false,
            shelf_offset: [10.0, 10.0],
            as_section: false,
            section_kind: SectionKind::Full,
            section_offset: 0.0,
            section_dir: ProjectionDirection::Top,
            error: None,
        }
    }
}

impl DetailTool {
    fn sync_from(&mut self, page_index: usize, page: &DrawingPage, parent: &ModelView, generation: u64, auto_letter: Option<String>) {
        if let Some(next_letter) = auto_letter
            && self.auto_letter != next_letter
        {
            self.auto_letter = next_letter;
            if !self.letter_edited {
                self.letter = self.auto_letter.clone();
            }
        }
        let key = parent.key();
        if self.loaded_for == Some((page_index, key)) && self.loaded_gen == generation {
            return;
        }
        let same_parent = self.loaded_for == Some((page_index, key));
        self.loaded_for = Some((page_index, key));
        self.loaded_gen = generation;
        if !same_parent {
            self.step = LocalStep::PickCenter;
            self.section_dir = parent.direction;
            self.error = None;
            if let Some((lo, hi)) = page.view_local_bounds(key) {
                self.center = [f64::midpoint(lo[0], hi[0]), f64::midpoint(lo[1], hi[1])];
                let min_span = (hi[0] - lo[0]).min(hi[1] - lo[1]).abs();
                self.radius = (min_span * 0.2).max(2.0);
                self.shelf_offset = [self.radius * 0.9, self.radius * 0.9];
            }
            if !self.letter_edited && !self.auto_letter.is_empty() {
                self.letter = self.auto_letter.clone();
            }
        }
    }

    fn resolved_letter(&self) -> Option<String> {
        let trimmed = self.letter.trim();
        if !trimmed.is_empty() {
            Some(trimmed.to_owned())
        } else if !self.auto_letter.is_empty() {
            Some(self.auto_letter.clone())
        } else {
            None
        }
    }

    fn build_detail(&self) -> DetailView {
        let as_section = self.as_section.then_some(SectionView {
            supports: SectionSupports::Axis,
            offset: self.section_offset,
            letter: None,
            kind: self.section_kind,
            rotation_deg: 0.0,
            half_side: HalfSectionSide::Right,
        });
        DetailView {
            center: self.center,
            radius: self.radius,
            letter: self.resolved_letter(),
            shelf_offset: self.custom_shelf.then_some(self.shelf_offset),
            as_section,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn preview_and_interact(
        &mut self,
        page_index: usize,
        page: &DrawingPage,
        parent: &ModelView,
        painter: &Painter,
        point: impl Fn([f64; 2]) -> Pos2,
        hover_paper: Option<[f64; 2]>,
        click_paper: Option<[f64; 2]>,
    ) -> Option<ToolCommit> {
        let parent_key = parent.key();
        let bounds = page.view_local_bounds(parent_key);
        let inside_parent = |paper: [f64; 2]| -> Option<[f64; 2]> {
            let local = page.view_paper_to_local(parent_key, paper)?;
            if let Some((lo, hi)) = bounds {
                (local[0] >= lo[0] && local[0] <= hi[0] && local[1] >= lo[1] && local[1] <= hi[1]).then_some(local)
            } else {
                Some(local)
            }
        };

        let mut zone_center = self.center;
        let mut zone_radius = self.radius;
        let shelf = self.custom_shelf.then_some(self.shelf_offset);
        let letter_text = self.resolved_letter().unwrap_or_else(|| "А".to_owned());

        match self.step {
            LocalStep::PickCenter => {
                if let Some(paper) = click_paper
                    && let Some(local) = inside_parent(paper)
                {
                    self.center = local;
                    self.step = LocalStep::PickRadius;
                    self.error = None;
                    paint_detail_callout_on_parent(
                        page,
                        parent_key,
                        parent.scale,
                        self.center,
                        self.radius,
                        shelf,
                        &letter_text,
                        painter,
                        &point,
                        SELECTED,
                    );
                    return None;
                }
                if let Some(hover) = hover_paper
                    && let Some(local) = inside_parent(hover)
                {
                    zone_center = local;
                    let sp = point(hover);
                    painter.line_segment([sp - vec2(6.0, 0.0), sp + vec2(6.0, 0.0)], Stroke::new(1.2, SELECTED));
                    painter.line_segment([sp - vec2(0.0, 6.0), sp + vec2(0.0, 6.0)], Stroke::new(1.2, SELECTED));
                }
            }
            LocalStep::PickRadius => {
                if let Some(paper) = click_paper
                    && let Some(local) = inside_parent(paper)
                {
                    self.radius = libm::hypot(local[0] - self.center[0], local[1] - self.center[1]).max(0.5);
                    self.step = LocalStep::Place;
                    self.error = None;
                    paint_detail_callout_on_parent(
                        page,
                        parent_key,
                        parent.scale,
                        self.center,
                        self.radius,
                        shelf,
                        &letter_text,
                        painter,
                        &point,
                        SELECTED,
                    );
                    return None;
                }
                if let Some(hover) = hover_paper
                    && let Some(local) = inside_parent(hover)
                {
                    zone_radius = libm::hypot(local[0] - self.center[0], local[1] - self.center[1]).max(0.5);
                }
                paint_detail_callout_on_parent(
                    page,
                    parent_key,
                    parent.scale,
                    zone_center,
                    zone_radius,
                    shelf,
                    &letter_text,
                    painter,
                    &point,
                    SELECTED,
                );
                return None;
            }
            LocalStep::Place => {}
        }

        paint_detail_callout_on_parent(page, parent_key, parent.scale, zone_center, zone_radius, shelf, &letter_text, painter, &point, SELECTED);

        let cursor = click_paper.or(hover_paper)?;
        if self.step == LocalStep::PickCenter && click_paper.is_none() && inside_parent(cursor).is_some() {
            return None;
        }
        if !self.scale.is_finite() || self.scale <= 0.0 || !self.radius.is_finite() || self.radius <= 0.0 {
            return None;
        }

        let next_id = super::placement::next_instance(page.views.iter().filter_map(|v| v.id))?;
        let d_mm = 2.0 * self.radius / self.scale;
        let origin = [cursor[0] - d_mm * 0.5, cursor[1] - d_mm * 0.5];
        let valid = local_view_fits(page, origin, d_mm);
        let stroke = super::placement::preview_stroke(valid);

        let paper_center = [origin[0] + d_mm * 0.5, origin[1] + d_mm * 0.5];
        let outline = circular_wavy_points(paper_center, d_mm * 0.5);
        let screen_pts: Vec<Pos2> = outline.into_iter().map(&point).collect();
        if screen_pts.len() >= 3 {
            painter.add(egui::Shape::convex_polygon(screen_pts.clone(), preview_section_fill(), Stroke::NONE));
            painter.add(egui::Shape::closed_line(screen_pts, stroke));
        }

        let label = format!("{letter_text} ({})", format_scale_badge(self.scale));
        let label_pos = point([origin[0] + d_mm * 0.5, origin[1] + d_mm + 4.0]);
        painter.text(label_pos, egui::Align2::CENTER_BOTTOM, label, egui::FontId::proportional(13.0), stroke.color);

        if click_paper.is_some() && valid {
            let candidate = ModelView {
                support: None,
                plane: None,
                parent: Some(parent_key),
                section: None,
                complex_section: None,
                auxiliary: None,
                local: None,
                detail: Some(self.build_detail()),
                crop: None,
                local_sections: Vec::new(),
                breaks: Vec::new(),
                side: None,
                legacy_key: None,
                detached: true,
                id: Some(next_id),
                direction: if self.as_section { self.section_dir } else { parent.direction },
                origin,
                scale: self.scale,
                label_note: None,
                label_offset: None,
                arrow_offset: None,
            };
            return Some(ToolCommit::AddView { sheet: page_index, view: Box::new(candidate) });
        }
        None
    }

    fn panel(&mut self, ui: &mut egui::Ui, lang: &I18n) {
        ui.label(lang.t("drawing-view-detail-hint", "Pick center and radius on the parent view · Esc to cancel"));

        ui.horizontal_wrapped(|ui| {
            let pick_label = lang.t("drawing-view-local-pick-zone", "Pick zone on parent");
            if icons::tile(ui, pick_label, pick_label, matches!(self.step, LocalStep::PickCenter | LocalStep::PickRadius), true, |p, c, col| {
                icons::paint(p, c, Icon::Select, col)
            })
            .clicked()
            {
                self.step = LocalStep::PickCenter;
            }
            let place_label = lang.t("drawing-view-place", "Place on sheet");
            if icons::tile(ui, place_label, place_label, self.step == LocalStep::Place, true, icons::view_detail).clicked() {
                self.step = LocalStep::Place;
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-scale", "Scale"));
            for &(val, label) in DRAWING_SCALES.iter().take(5) {
                let selected = (self.scale - val).abs() < 1e-6;
                if ui.selectable_label(selected, label).clicked() {
                    self.scale = val;
                }
            }
            ui.add(egui::DragValue::new(&mut self.scale).speed(0.05).range(0.01..=10.0).max_decimals(3));
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-center", "Center"));
            ui.label("X");
            ui.add(egui::DragValue::new(&mut self.center[0]).speed(0.5).max_decimals(2));
            ui.label("Y");
            ui.add(egui::DragValue::new(&mut self.center[1]).speed(0.5).max_decimals(2));
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-radius", "Radius, mm"));
            ui.add(egui::DragValue::new(&mut self.radius).speed(0.5).range(0.5..=500.0).max_decimals(2));
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-letter", "Letter"));
            let resp = ui.add(egui::TextEdit::singleline(&mut self.letter).id_salt("drawing-detail-letter").desired_width(48.0));
            if resp.changed() {
                self.letter_edited = true;
            }
        });

        ui.horizontal_wrapped(|ui| {
            let shelf_label = lang.t("drawing-view-param-shelf-offset", "Shelf offset, mm");
            ui.toggle_value(&mut self.custom_shelf, shelf_label);
            if self.custom_shelf {
                ui.label("X");
                ui.add(egui::DragValue::new(&mut self.shelf_offset[0]).speed(0.5).max_decimals(1));
                ui.label("Y");
                ui.add(egui::DragValue::new(&mut self.shelf_offset[1]).speed(0.5).max_decimals(1));
            }
        });

        ui.horizontal_wrapped(|ui| {
            let as_sec_label = lang.t("drawing-view-param-as-section", "As section");
            if icons::tile(ui, as_sec_label, as_sec_label, self.as_section, true, |p, c, col| {
                super::creation::paint_section_kind(p, c, self.section_kind, col)
            })
            .clicked()
            {
                self.as_section = !self.as_section;
            }
        });

        if self.as_section {
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-section-kind", "Mode"));
                for (kind, key, fallback) in [
                    (SectionKind::Full, "drawing-section-kind-full", "Full section"),
                    (SectionKind::Removed, "drawing-section-kind-removed", "Removed section"),
                    (SectionKind::HalfView, "drawing-section-kind-half-view", "Half view / section"),
                ] {
                    let label = lang.t(key, fallback);
                    if icons::tile(ui, label, label, self.section_kind == kind, true, |p, c, col| {
                        super::creation::paint_section_kind(p, c, kind, col)
                    })
                    .clicked()
                    {
                        self.section_kind = kind;
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-section-offset", "Offset, mm"));
                ui.add(egui::DragValue::new(&mut self.section_offset).speed(0.5).max_decimals(2));
            });
            ui.horizontal_wrapped(|ui| {
                for dir in [ProjectionDirection::Top, ProjectionDirection::Bottom, ProjectionDirection::Left, ProjectionDirection::Right] {
                    let label = super::direction_label(lang, dir);
                    if icons::tile(ui, label, label, self.section_dir == dir, true, |p, c, col| super::creation::paint_direction(p, c, dir, col))
                        .clicked()
                    {
                        self.section_dir = dir;
                    }
                }
            });
        }

        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        if self.step == LocalStep::PickRadius {
            ui.weak(lang.t("drawing-view-detail-hint", "Click a second point on the parent to set radius · Esc to cancel"));
        } else {
            ui.weak(lang.t("drawing-view-place", "Click to place · Esc to cancel"));
        }
    }
}

// ---------------------------------------------------------------------------
// Complex section tool (ComplexSection)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ComplexKind {
    #[default]
    Stepped,
    Broken,
    Planar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComplexStep {
    DrawPath,
    Place,
}

#[derive(Clone, Debug)]
pub(crate) struct ComplexSectionTool {
    loaded_for: Option<(usize, DimensionView)>,
    loaded_gen: u64,
    kind: ComplexKind,
    step: ComplexStep,
    points: Vec<[f64; 2]>,
    arrow_dir: [f64; 2],
    arrow_flipped: bool,
    letter: String,
    letter_edited: bool,
    auto_letter: String,
    auto_unhatch_ribs: bool,
    max_rib_thickness_mm: f64,
    unhatched: Vec<UnhatchedExclusion>,
    picking_exclusion: bool,
    error: Option<String>,
}

impl Default for ComplexSectionTool {
    fn default() -> Self {
        Self {
            loaded_for: None,
            loaded_gen: 0,
            kind: ComplexKind::Stepped,
            step: ComplexStep::DrawPath,
            points: Vec::new(),
            arrow_dir: [0.0, 1.0],
            arrow_flipped: false,
            letter: String::new(),
            letter_edited: false,
            auto_letter: String::new(),
            auto_unhatch_ribs: true,
            max_rib_thickness_mm: 12.0,
            unhatched: Vec::new(),
            picking_exclusion: false,
            error: None,
        }
    }
}

impl ComplexSectionTool {
    fn sync_from(&mut self, page_index: usize, parent: &ModelView, generation: u64, auto_letter: Option<String>) {
        if let Some(next_letter) = auto_letter
            && self.auto_letter != next_letter
        {
            self.auto_letter = next_letter;
            if !self.letter_edited {
                self.letter = self.auto_letter.clone();
            }
        }
        let key = parent.key();
        if self.loaded_for == Some((page_index, key)) && self.loaded_gen == generation {
            return;
        }
        let same_parent = self.loaded_for == Some((page_index, key));
        self.loaded_for = Some((page_index, key));
        self.loaded_gen = generation;
        if !same_parent {
            self.step = ComplexStep::DrawPath;
            self.points.clear();
            self.arrow_dir = [0.0, 1.0];
            self.arrow_flipped = false;
            self.picking_exclusion = false;
            self.error = None;
            if !self.letter_edited && !self.auto_letter.is_empty() {
                self.letter = self.auto_letter.clone();
            }
        }
    }

    fn resolved_letter(&self) -> Option<String> {
        let trimmed = self.letter.trim();
        if !trimmed.is_empty() {
            Some(trimmed.to_owned())
        } else if !self.auto_letter.is_empty() {
            Some(self.auto_letter.clone())
        } else {
            None
        }
    }

    fn path_ready(&self) -> bool {
        match self.kind {
            ComplexKind::Planar => self.points.len() == 2,
            ComplexKind::Broken => self.points.len() == 3,
            ComplexKind::Stepped => self.points.len() >= 4 && self.points.len().is_multiple_of(2),
        }
    }

    fn update_arrow_from_first_segment(&mut self) {
        if self.points.len() >= 2
            && let Some(mut perp) = perp_unit(self.points[0], self.points[1])
        {
            if self.arrow_flipped {
                perp = [-perp[0], -perp[1]];
            }
            self.arrow_dir = perp;
        }
    }

    fn flip_arrows(&mut self) {
        self.arrow_flipped = !self.arrow_flipped;
        self.arrow_dir = [-self.arrow_dir[0], -self.arrow_dir[1]];
    }

    fn snap_point(&self, raw: [f64; 2]) -> [f64; 2] {
        if self.kind != ComplexKind::Stepped {
            return raw;
        }
        let n = self.points.len();
        if n == 1 {
            let p0 = self.points[0];
            if (raw[0] - p0[0]).abs() >= (raw[1] - p0[1]).abs() { [raw[0], p0[1]] } else { [p0[0], raw[1]] }
        } else if !n.is_multiple_of(2)
            && let Some(a) = unit_2d(self.arrow_dir)
        {
            // Project onto the line through points[n - 1] perpendicular to arrow_dir.
            let p0 = self.points[n - 1];
            let dot = (raw[0] - p0[0]) * a[0] + (raw[1] - p0[1]) * a[1];
            [raw[0] - dot * a[0], raw[1] - dot * a[1]]
        } else {
            raw
        }
    }

    fn build_path(&self) -> Option<ComplexSectionPath> {
        match self.kind {
            ComplexKind::Planar if self.points.len() == 2 => {
                Some(ComplexSectionPath::Planar { points: [self.points[0], self.points[1]], arrow_dir: self.arrow_dir })
            }
            ComplexKind::Broken if self.points.len() == 3 => {
                Some(ComplexSectionPath::Broken { points: [self.points[0], self.points[1], self.points[2]], arrow_dir: self.arrow_dir })
            }
            ComplexKind::Stepped if self.points.len() >= 4 && self.points.len().is_multiple_of(2) => {
                Some(ComplexSectionPath::Stepped { points: self.points.clone(), arrow_dir: self.arrow_dir })
            }
            _ => None,
        }
    }

    fn preview_frame_size(&self, parent_scale: f64, target_scale: f64) -> [f64; 2] {
        if self.points.len() < 2 {
            return [60.0, 40.0];
        }
        let mut lo = [f64::INFINITY, f64::INFINITY];
        let mut hi = [f64::NEG_INFINITY, f64::NEG_INFINITY];
        for &p in &self.points {
            lo[0] = lo[0].min(p[0]);
            lo[1] = lo[1].min(p[1]);
            hi[0] = hi[0].max(p[0]);
            hi[1] = hi[1].max(p[1]);
        }
        let span = libm::hypot(hi[0] - lo[0], hi[1] - lo[1]).max(20.0);
        let s = target_scale.max(1e-6);
        let w = (span / s).max(24.0);
        let h = ((span * 0.55) / s.max(parent_scale * 0.5)).max(18.0);
        [w, h]
    }

    #[allow(clippy::too_many_arguments)]
    fn preview_and_interact(
        &mut self,
        page_index: usize,
        page: &DrawingPage,
        parent: &ModelView,
        default_scale: Option<f64>,
        painter: &Painter,
        point: impl Fn([f64; 2]) -> Pos2,
        hover_paper: Option<[f64; 2]>,
        click_paper: Option<[f64; 2]>,
        enter_pressed: bool,
        double_clicked: bool,
    ) -> Option<ToolCommit> {
        let parent_key = parent.key();
        let letter_text = self.resolved_letter().unwrap_or_else(|| "А".to_owned());

        if self.picking_exclusion {
            if let Some(paper_pos) = click_paper.or(hover_paper)
                && let Some((id, seg)) = hit_edge_target(page, parent_key, point(paper_pos), &point)
            {
                painter.line_segment(seg.map(&point), Stroke::new(2.4, SELECTED));
                if click_paper.is_some() {
                    let ex = UnhatchedExclusion::Face { id: ViewReference(id) };
                    if !self.unhatched.contains(&ex) {
                        self.unhatched.push(ex);
                    }
                    self.picking_exclusion = false;
                }
            }
            paint_complex_section_path(page, parent_key, &self.points, self.arrow_dir, self.kind, &letter_text, painter, &point, SELECTED);
            return None;
        }

        let bounds = page.view_local_bounds(parent_key);
        let inside_parent = |paper: [f64; 2]| -> Option<[f64; 2]> {
            let local = page.view_paper_to_local(parent_key, paper)?;
            if let Some((lo, hi)) = bounds {
                (local[0] >= lo[0] && local[0] <= hi[0] && local[1] >= lo[1] && local[1] <= hi[1]).then_some(local)
            } else {
                Some(local)
            }
        };

        if self.step == ComplexStep::DrawPath {
            if (enter_pressed || double_clicked) && self.path_ready() {
                self.step = ComplexStep::Place;
                self.picking_exclusion = false;
                paint_complex_section_path(page, parent_key, &self.points, self.arrow_dir, self.kind, &letter_text, painter, &point, SELECTED);
                return None;
            }
            if !double_clicked
                && let Some(paper) = click_paper
                && let Some(raw) = inside_parent(paper)
            {
                let pt = self.snap_point(raw);
                self.points.push(pt);
                if self.points.len() == 2 {
                    self.update_arrow_from_first_segment();
                }
                self.error = None;
                match self.kind {
                    ComplexKind::Planar if self.points.len() >= 2 => self.step = ComplexStep::Place,
                    ComplexKind::Broken if self.points.len() >= 3 => self.step = ComplexStep::Place,
                    _ => {}
                }
                paint_complex_section_path(page, parent_key, &self.points, self.arrow_dir, self.kind, &letter_text, painter, &point, SELECTED);
                return None;
            }
            if let Some(hover) = hover_paper
                && let Some(raw) = inside_parent(hover)
            {
                let snapped = self.snap_point(raw);
                if let Some(&last) = self.points.last()
                    && let (Some(a), Some(b)) = (page.view_local_to_paper(parent_key, last), page.view_local_to_paper(parent_key, snapped))
                {
                    painter.line_segment([point(a), point(b)], Stroke::new(1.4, PREVIEW_SECTION_STROKE));
                }
                if let Some(p) = page.view_local_to_paper(parent_key, snapped) {
                    painter.circle_stroke(point(p), 4.0, Stroke::new(1.4, SELECTED));
                }
            }
            paint_complex_section_path(page, parent_key, &self.points, self.arrow_dir, self.kind, &letter_text, painter, &point, SELECTED);
            return None;
        }

        paint_complex_section_path(page, parent_key, &self.points, self.arrow_dir, self.kind, &letter_text, painter, &point, SELECTED);

        let path = self.build_path()?;
        let cursor = click_paper.or(hover_paper)?;
        let scale = default_scale.unwrap_or(parent.scale);
        let size = self.preview_frame_size(parent.scale, scale);
        let origin = [cursor[0] - size[0] * 0.5, cursor[1] - size[1] * 0.5];
        let valid = rect_fits_sheet(page, origin, size);
        let stroke = super::placement::preview_stroke(valid);

        let rect = egui::Rect::from_two_pos(point(origin), point([origin[0] + size[0], origin[1] + size[1]]));
        painter.rect_filled(rect, 0.0, preview_section_fill());
        painter.rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Middle);
        let label = format!("{letter_text}\u{2014}{letter_text}");
        let label_pos = point([origin[0] + size[0] * 0.5, origin[1] + size[1] + 4.0]);
        painter.text(label_pos, egui::Align2::CENTER_BOTTOM, label, egui::FontId::proportional(13.0), stroke.color);

        if click_paper.is_some() && valid {
            let next_id = super::placement::next_instance(page.views.iter().filter_map(|v| v.id))?;
            let candidate = ModelView {
                support: None,
                plane: None,
                parent: Some(parent_key),
                section: None,
                complex_section: Some(ComplexSection {
                    path,
                    letter: self.resolved_letter(),
                    auto_unhatch_ribs: self.auto_unhatch_ribs,
                    max_rib_thickness_mm: self.max_rib_thickness_mm,
                    unhatched: self.unhatched.clone(),
                }),
                auxiliary: None,
                local: None,
                detail: None,
                crop: None,
                local_sections: Vec::new(),
                breaks: Vec::new(),
                side: None,
                legacy_key: None,
                detached: true,
                id: Some(next_id),
                direction: parent.direction,
                origin,
                scale,
                label_note: None,
                label_offset: None,
                arrow_offset: None,
            };
            return Some(ToolCommit::AddView { sheet: page_index, view: Box::new(candidate) });
        }
        None
    }

    fn panel(&mut self, ui: &mut egui::Ui, lang: &I18n, page: &DrawingPage, view_key: DimensionView) {
        ui.label(lang.t(
            "drawing-view-complex-section-hint",
            "Click cutting-plane vertices on the parent view · Double-click or Enter to place · Esc to cancel",
        ));

        if page.lost_supports.get(&view_key) == Some(&SupportError::InvalidComplexSection) {
            ui.colored_label(
                ui.visuals().error_fg_color,
                lang.t("drawing-complex-section-invalid", "The complex section path or parameters are invalid."),
            );
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-complex-kind", "Section kind"));
            for (kind, key, fallback) in [
                (ComplexKind::Stepped, "drawing-view-param-complex-stepped", "Stepped"),
                (ComplexKind::Broken, "drawing-view-param-complex-broken", "Broken"),
                (ComplexKind::Planar, "drawing-view-param-complex-planar", "Planar"),
            ] {
                let label = lang.t(key, fallback);
                if icons::tile(ui, label, label, self.kind == kind, true, |p, c, col| paint_complex_kind(p, c, kind, col)).clicked()
                    && self.kind != kind
                {
                    self.kind = kind;
                    self.points.clear();
                    self.step = ComplexStep::DrawPath;
                    self.error = None;
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            let undo_label = lang.t("drawing-view-remove", "Undo point");
            if icons::button(ui, Icon::Undo, undo_label, undo_label, !self.points.is_empty()).clicked() {
                self.points.pop();
                if !self.path_ready() {
                    self.step = ComplexStep::DrawPath;
                }
                if self.points.len() >= 2 {
                    self.update_arrow_from_first_segment();
                }
            }
            let clear_label = lang.t("cancel", "Clear path");
            if icons::button(ui, Icon::Remove, clear_label, clear_label, !self.points.is_empty()).clicked() {
                self.points.clear();
                self.step = ComplexStep::DrawPath;
                self.error = None;
            }
            let place_label = lang.t("drawing-view-place", "Place on sheet");
            let ready = self.path_ready();
            if icons::tile(ui, place_label, place_label, self.step == ComplexStep::Place, ready, icons::view_complex_section).clicked() && ready {
                self.step = ComplexStep::Place;
                self.picking_exclusion = false;
            }
        });

        ui.horizontal_wrapped(|ui| {
            let flip_label = lang.t("drawing-view-param-flip-arrows", "Flip arrows");
            if icons::tile(ui, flip_label, flip_label, self.arrow_flipped, true, paint_flip_arrows).clicked() {
                self.flip_arrows();
            }
            ui.label(lang.t("drawing-view-param-letter", "Letter"));
            let resp = ui.add(egui::TextEdit::singleline(&mut self.letter).id_salt("drawing-complex-letter").desired_width(48.0));
            if resp.changed() {
                self.letter_edited = true;
            }
        });

        ui.horizontal_wrapped(|ui| {
            let ribs_label = lang.t("drawing-view-param-auto-unhatch-ribs", "Auto unhatch ribs");
            ui.toggle_value(&mut self.auto_unhatch_ribs, ribs_label);
        });

        if self.auto_unhatch_ribs {
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-view-param-max-rib-thickness", "Max rib thickness, mm"));
                ui.add(egui::DragValue::new(&mut self.max_rib_thickness_mm).speed(0.5).range(0.5..=200.0).max_decimals(1));
            });
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-unhatched-exclusions", "Unhatched exclusions"));
            let pick_label = lang.t("drawing-view-param-depth-reference", "Pick edge/face");
            if icons::tile(ui, pick_label, pick_label, self.picking_exclusion, true, |p, c, col| icons::paint(p, c, Icon::Select, col)).clicked() {
                self.picking_exclusion = !self.picking_exclusion;
            }
        });
        paint_unhatched_list(ui, lang, &mut self.unhatched);

        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        if self.step == ComplexStep::Place {
            ui.weak(lang.t("drawing-view-place", "Click to place · Esc to cancel"));
        } else {
            ui.weak(format!("{} pts", self.points.len()));
        }
    }
}

// ---------------------------------------------------------------------------
// Post-creation edit state for auxiliary, local, detail & complex section views
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct AuxiliaryEditState {
    key: (usize, DimensionView),
    loaded_gen: u64,
    letter: String,
    label_note: String,
    rotation_deg: f64,
    detached: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct LocalEditState {
    key: (usize, DimensionView),
    loaded_gen: u64,
    center: [f64; 2],
    radius: f64,
    boundary: LocalBoundary,
    letter: String,
    label_note: String,
    detached: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct DetailEditState {
    key: (usize, DimensionView),
    loaded_gen: u64,
    center: [f64; 2],
    radius: f64,
    scale: f64,
    letter: String,
    label_note: String,
    custom_shelf: bool,
    shelf_offset: [f64; 2],
    shelf_angle_deg: f64,
    shelf_length_mm: f64,
    callout_radius_mm: f64,
    as_section: bool,
    section_kind: SectionKind,
    section_offset: f64,
    section_supports: SectionSupports,
    section_rotation_deg: f64,
    section_half_side: HalfSectionSide,
}

fn shelf_polar(offset: [f64; 2], radius_mm: f64) -> (f64, f64) {
    let min_len = radius_mm + DETAIL_SHELF_MIN_CLEARANCE_MM;
    let raw_len = libm::hypot(offset[0], offset[1]);
    let angle_deg = if raw_len > 1e-12 { libm::atan2(offset[1], offset[0]).to_degrees() } else { 45.0 };
    (angle_deg, raw_len.max(min_len))
}

fn shelf_offset_from_polar(angle_deg: f64, length_mm: f64, radius_mm: f64) -> [f64; 2] {
    let len = length_mm.max(radius_mm + DETAIL_SHELF_MIN_CLEARANCE_MM);
    let (sin, cos) = libm::sincos(angle_deg.to_radians());
    [len * cos, len * sin]
}

#[derive(Clone, Debug)]
pub(crate) struct ComplexSectionEditState {
    key: (usize, DimensionView),
    loaded_gen: u64,
    path: ComplexSectionPath,
    letter: String,
    label_note: String,
    auto_unhatch_ribs: bool,
    max_rib_thickness_mm: f64,
    unhatched: Vec<UnhatchedExclusion>,
}

// ---------------------------------------------------------------------------
// Crop tool (ViewBreak)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct CropTool {
    loaded_for: Option<(usize, DimensionView)>,
    loaded_gen: u64,
    side: CropSide,
    position: f64,
    style: BreakLineStyle,
    tilt_deg: f64,
    has_existing: bool,
}

impl Default for CropTool {
    fn default() -> Self {
        Self {
            loaded_for: None,
            loaded_gen: 0,
            side: CropSide::Right,
            position: 0.0,
            style: BreakLineStyle::Wavy,
            tilt_deg: 0.0,
            has_existing: false,
        }
    }
}

impl CropTool {
    fn sync_from(&mut self, page_index: usize, page: &DrawingPage, view: &ModelView, generation: u64) {
        let key = view.key();
        if self.loaded_for == Some((page_index, key)) && self.loaded_gen == generation {
            return;
        }
        self.loaded_for = Some((page_index, key));
        self.loaded_gen = generation;
        if let Some(crop) = &view.crop {
            self.side = crop.side;
            self.position = crop.position;
            self.style = crop.style;
            self.tilt_deg = crop.tilt_deg;
            self.has_existing = true;
        } else {
            self.side = CropSide::Right;
            self.position = page.view_local_bounds(key).map_or(0.0, |(lo, hi)| f64::midpoint(lo[0], hi[0]));
            self.style = BreakLineStyle::Wavy;
            self.tilt_deg = 0.0;
            self.has_existing = false;
        }
    }

    fn axis_of(side: CropSide) -> usize {
        match side {
            CropSide::Left | CropSide::Right => 0,
            CropSide::Top | CropSide::Bottom => 1,
        }
    }

    fn next_side(side: CropSide) -> CropSide {
        match side {
            CropSide::Right => CropSide::Left,
            CropSide::Left => CropSide::Top,
            CropSide::Top => CropSide::Bottom,
            CropSide::Bottom => CropSide::Right,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn preview_and_interact(
        &mut self,
        page: &DrawingPage,
        view_key: DimensionView,
        painter: &Painter,
        point: impl Fn([f64; 2]) -> Pos2,
        hover_paper: Option<[f64; 2]>,
        click_paper: Option<[f64; 2]>,
        enter_pressed: bool,
        tab_pressed: bool,
    ) -> Option<ToolCommit> {
        let (lo, hi) = page.view_local_bounds(view_key)?;
        if tab_pressed {
            let old_axis = Self::axis_of(self.side);
            self.side = Self::next_side(self.side);
            let new_axis = Self::axis_of(self.side);
            if old_axis != new_axis {
                self.position = f64::midpoint(lo[new_axis], hi[new_axis]);
            }
        }
        let axis = Self::axis_of(self.side);

        let inside = |paper: [f64; 2]| -> Option<[f64; 2]> {
            let local = page.view_paper_to_local(view_key, paper)?;
            (local[0] >= lo[0] && local[0] <= hi[0] && local[1] >= lo[1] && local[1] <= hi[1]).then_some(local)
        };

        if let Some(local) = click_paper.and_then(inside) {
            self.position = local[axis];
            return Some(ToolCommit::SetCrop {
                sheet: 0,
                view: view_key,
                crop: Some(ViewBreak { side: self.side, position: self.position, style: self.style, tilt_deg: self.tilt_deg }),
            });
        }

        let preview_pos = hover_paper.and_then(inside).map_or(self.position, |local| local[axis]);
        if enter_pressed {
            self.position = preview_pos;
            return Some(ToolCommit::SetCrop {
                sheet: 0,
                view: view_key,
                crop: Some(ViewBreak { side: self.side, position: self.position, style: self.style, tilt_deg: self.tilt_deg }),
            });
        }

        let (start, end, cut_quad) = crop_cut_segment(lo, hi, self.side, preview_pos, self.tilt_deg);

        let paper_quad: Vec<Pos2> = cut_quad.iter().filter_map(|&p| page.view_local_to_paper(view_key, p)).map(&point).collect();
        if paper_quad.len() >= 3 {
            painter.add(egui::Shape::convex_polygon(paper_quad.clone(), preview_cut_fill(), Stroke::NONE));
            painter.add(egui::Shape::closed_line(paper_quad, Stroke::new(1.0, SELECTED)));
        }

        let scale = page.views.iter().find(|v| v.key() == view_key).map_or(1.0, |v| v.scale);
        let pts = break_line_points(start, end, self.style, scale);
        let screen_pts: Vec<Pos2> = pts.iter().filter_map(|&p| page.view_local_to_paper(view_key, p)).map(&point).collect();
        if screen_pts.len() >= 2 {
            painter.add(egui::Shape::line(screen_pts, Stroke::new(1.8, SELECTED)));
        }
        None
    }

    fn panel(
        &mut self,
        ui: &mut egui::Ui,
        lang: &I18n,
        sheet: usize,
        view_key: DimensionView,
        bounds: Option<([f64; 2], [f64; 2])>,
    ) -> Option<ToolCommit> {
        let mut commit = None;
        ui.label(lang.t("drawing-view-crop-hint", "Click on the view to crop · Tab to cycle side · Enter to apply · Esc to cancel"));

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-crop-side", "Crop side"));
            for (side, label) in [
                (CropSide::Left, lang.t("drawing-view-param-crop-left", "Left")),
                (CropSide::Right, lang.t("drawing-view-param-crop-right", "Right")),
                (CropSide::Top, lang.t("drawing-view-param-crop-top", "Top")),
                (CropSide::Bottom, lang.t("drawing-view-param-crop-bottom", "Bottom")),
            ] {
                if icons::tile(ui, label, label, self.side == side, true, |p, c, col| paint_crop_side(p, c, side, col)).clicked() && self.side != side
                {
                    let old_axis = Self::axis_of(self.side);
                    let new_axis = Self::axis_of(side);
                    self.side = side;
                    if old_axis != new_axis
                        && let Some((lo, hi)) = bounds
                    {
                        self.position = f64::midpoint(lo[new_axis], hi[new_axis]);
                    }
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-boundary-style", "Boundary"));
            for (style, label) in [
                (BreakLineStyle::Wavy, lang.t("drawing-view-param-boundary-wavy", "Wavy")),
                (BreakLineStyle::Zigzag, lang.t("drawing-view-param-boundary-zigzag", "Zigzag")),
            ] {
                if icons::tile(ui, label, label, self.style == style, true, |p, c, col| paint_break_line_style(p, c, style, col)).clicked() {
                    self.style = style;
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-position", "Position, mm"));
            let mut drag = egui::DragValue::new(&mut self.position).speed(0.5).max_decimals(2);
            if let Some((lo, hi)) = bounds {
                let axis = Self::axis_of(self.side);
                if hi[axis] > lo[axis] {
                    drag = drag.range(lo[axis]..=hi[axis]);
                }
            }
            ui.add(drag);
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-tilt", "Tilt, °"));
            ui.add(egui::DragValue::new(&mut self.tilt_deg).speed(0.5).range(-45.0..=45.0).max_decimals(1));
        });

        ui.horizontal_wrapped(|ui| {
            let apply_label = lang.t("drawing-view-apply", "Apply");
            if icons::button(ui, Icon::Done, apply_label, apply_label, true).clicked() {
                commit = Some(ToolCommit::SetCrop {
                    sheet,
                    view: view_key,
                    crop: Some(ViewBreak { side: self.side, position: self.position, style: self.style, tilt_deg: self.tilt_deg }),
                });
            }
            if self.has_existing {
                let remove_label = lang.t("drawing-view-remove", "Remove");
                if icons::button(ui, Icon::Remove, remove_label, remove_label, true).clicked() {
                    commit = Some(ToolCommit::SetCrop { sheet, view: view_key, crop: None });
                }
            }
        });
        commit
    }
}

// ---------------------------------------------------------------------------
// Part break tool (PartBreak + PartBreakImpact)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct PartBreakTool {
    loaded_for: Option<(usize, DimensionView)>,
    loaded_gen: u64,
    breaks: Vec<PartBreak>,
    editing: Option<usize>,
    axis: BreakAxis,
    pick_first: Option<f64>,
    start: f64,
    end: f64,
    gap_override: Option<f64>,
    style: Option<PartBreakStyle>,
    tilt_deg: f64,
    error: Option<String>,
}

impl Default for PartBreakTool {
    fn default() -> Self {
        Self {
            loaded_for: None,
            loaded_gen: 0,
            breaks: Vec::new(),
            editing: None,
            axis: BreakAxis::Horizontal,
            pick_first: None,
            start: 0.0,
            end: 0.0,
            gap_override: None,
            style: None,
            tilt_deg: 0.0,
            error: None,
        }
    }
}

pub(super) fn view_bounds_for_break(page: &DrawingPage, view_key: DimensionView) -> Option<([f64; 2], [f64; 2])> {
    if view_key == DimensionView::Flat {
        let [x, y, w, h] = page.flat_rect()?;
        let a = page.view_paper_to_local(DimensionView::Flat, [x, y])?;
        let b = page.view_paper_to_local(DimensionView::Flat, [x + w, y + h])?;
        return Some(([a[0].min(b[0]), a[1].min(b[1])], [a[0].max(b[0]), a[1].max(b[1])]));
    }
    page.view_local_bounds(view_key)
}

pub(super) fn view_scale_for_break(page: &DrawingPage, view_key: DimensionView, lo: [f64; 2], hi: [f64; 2]) -> f64 {
    if let Some(view) = page.views.iter().find(|v| v.key() == view_key) {
        return view.scale;
    }
    let dx = hi[0] - lo[0];
    if dx > 0.0 {
        let step = dx / 16.0;
        let mut best: Option<f64> = None;
        for i in 0..16 {
            let x0 = lo[0] + i as f64 * step;
            let x1 = x0 + step;
            if let (Some(p0), Some(p1)) = (page.view_local_to_paper(view_key, [x0, lo[1]]), page.view_local_to_paper(view_key, [x1, lo[1]])) {
                let dp = p1[0] - p0[0];
                if dp > 1e-6 {
                    let s = step / dp;
                    best = Some(best.map_or(s, |b| b.min(s)));
                }
            }
        }
        if let Some(s) = best
            && s.is_finite()
            && s > 0.0
        {
            return s;
        }
    }
    1.0
}

impl PartBreakTool {
    fn axis_index(axis: BreakAxis) -> usize {
        match axis {
            BreakAxis::Horizontal => 0,
            BreakAxis::Vertical => 1,
        }
    }

    fn reset_interval_from_bounds(&mut self, bounds: Option<([f64; 2], [f64; 2])>) {
        if let Some((lo, hi)) = bounds {
            let a = Self::axis_index(self.axis);
            let mid = f64::midpoint(lo[a], hi[a]);
            let half = (hi[a] - lo[a]) * 0.15;
            self.start = mid - half;
            self.end = mid + half;
        } else {
            self.start = -10.0;
            self.end = 10.0;
        }
        self.pick_first = None;
    }

    pub(super) fn sync_from_breaks(&mut self, page_index: usize, page: &DrawingPage, key: DimensionView, breaks: &[PartBreak], generation: u64) {
        if self.loaded_for == Some((page_index, key)) && self.loaded_gen == generation {
            return;
        }
        self.loaded_for = Some((page_index, key));
        self.loaded_gen = generation;
        self.breaks = breaks.to_vec();
        self.editing = None;
        self.error = None;
        self.gap_override = None;
        self.style = None;
        self.tilt_deg = 0.0;
        self.reset_interval_from_bounds(view_bounds_for_break(page, key));
    }

    pub(super) fn sync_from(&mut self, page_index: usize, page: &DrawingPage, view: &ModelView, generation: u64) {
        self.sync_from_breaks(page_index, page, view.key(), &view.breaks, generation);
    }

    fn draft_break(&self) -> Option<PartBreak> {
        let (s, e) = if self.start <= self.end { (self.start, self.end) } else { (self.end, self.start) };
        if !(s.is_finite() && e.is_finite() && e > s) {
            return None;
        }
        if let Some(gap) = self.gap_override
            && !(gap.is_finite() && (0.5..=20.0).contains(&gap))
        {
            return None;
        }
        Some(PartBreak { axis: self.axis, start: s, end: e, gap_mm: self.gap_override, style: self.style, tilt_deg: self.tilt_deg })
    }

    fn candidate_breaks(&self) -> Vec<PartBreak> {
        let mut list = self.breaks.clone();
        if let Some(draft) = self.draft_break() {
            if let Some(idx) = self.editing.filter(|&i| i < list.len()) {
                list[idx] = draft;
            } else {
                list.push(draft);
            }
        }
        list
    }

    pub(super) fn load_for_edit(&mut self, index: usize) {
        let Some(b) = self.breaks.get(index) else { return };
        self.editing = Some(index);
        self.axis = b.axis;
        self.start = b.start;
        self.end = b.end;
        self.gap_override = b.gap_mm;
        self.style = b.style;
        self.tilt_deg = b.tilt_deg;
        self.pick_first = None;
        self.error = None;
    }

    #[allow(clippy::too_many_arguments)]
    fn preview_and_interact(
        &mut self,
        page: &DrawingPage,
        view_key: DimensionView,
        painter: &Painter,
        point: impl Fn([f64; 2]) -> Pos2,
        hover_paper: Option<[f64; 2]>,
        click_paper: Option<[f64; 2]>,
        enter_pressed: bool,
        tab_pressed: bool,
    ) -> Option<ToolCommit> {
        let (lo, hi) = view_bounds_for_break(page, view_key)?;
        if tab_pressed {
            self.axis = match self.axis {
                BreakAxis::Horizontal => BreakAxis::Vertical,
                BreakAxis::Vertical => BreakAxis::Horizontal,
            };
            self.reset_interval_from_bounds(Some((lo, hi)));
        }
        let a = Self::axis_index(self.axis);
        let inside = |paper: [f64; 2]| -> Option<[f64; 2]> {
            let local = page.view_paper_to_local(view_key, paper)?;
            (local[0] >= lo[0] && local[0] <= hi[0] && local[1] >= lo[1] && local[1] <= hi[1]).then_some(local)
        };

        if let Some(local) = click_paper.and_then(inside) {
            let coord = local[a];
            if let Some(first) = self.pick_first.take() {
                self.start = first.min(coord);
                self.end = first.max(coord);
                self.error = None;
                if self.draft_break().is_some() {
                    return Some(ToolCommit::SetPartBreaks { sheet: 0, view: view_key, breaks: self.candidate_breaks(), close: true });
                }
            } else {
                self.pick_first = Some(coord);
                self.start = coord;
                self.end = coord;
            }
        }

        if enter_pressed {
            if let Some(first) = self.pick_first
                && let Some(local) = hover_paper.and_then(inside)
            {
                self.start = first.min(local[a]);
                self.end = first.max(local[a]);
                self.pick_first = None;
            }
            if self.pick_first.is_none() && self.draft_break().is_some() {
                self.error = None;
                return Some(ToolCommit::SetPartBreaks { sheet: 0, view: view_key, breaks: self.candidate_breaks(), close: true });
            }
        }

        let scale = view_scale_for_break(page, view_key, lo, hi);

        for (i, b) in self.breaks.iter().enumerate() {
            if self.editing == Some(i) {
                continue;
            }
            paint_part_break_preview(page, view_key, lo, hi, b.axis, b.start, b.end, b.style, b.tilt_deg, scale, painter, &point, false);
        }

        let (ps, pe) = match (self.pick_first, hover_paper.and_then(inside)) {
            (Some(first), Some(local)) => (first.min(local[a]), first.max(local[a])),
            (Some(first), None) => (first, first),
            (None, _) => (self.start.min(self.end), self.start.max(self.end)),
        };
        paint_part_break_preview(page, view_key, lo, hi, self.axis, ps, pe, self.style, self.tilt_deg, scale, painter, &point, true);
        None
    }

    fn panel(
        &mut self,
        ui: &mut egui::Ui,
        lang: &I18n,
        page: &DrawingPage,
        sheet: usize,
        view_key: DimensionView,
        bounds: Option<([f64; 2], [f64; 2])>,
    ) -> Option<ToolCommit> {
        let mut commit = None;
        ui.label(lang.t("drawing-view-part-break-hint", "Click start and end of the break · Tab to switch axis · Enter to apply · Esc to cancel"));

        if !self.breaks.is_empty() {
            let mut edit_idx = None;
            let mut delete_idx = None;
            for (i, b) in self.breaks.iter().enumerate() {
                let axis_label = match b.axis {
                    BreakAxis::Horizontal => lang.t("drawing-view-param-axis-horizontal", "Horizontal"),
                    BreakAxis::Vertical => lang.t("drawing-view-param-axis-vertical", "Vertical"),
                };
                ui.horizontal_wrapped(|ui| {
                    let text = format!("{}. {axis_label} [{:.1} .. {:.1}]", i + 1, b.start, b.end);
                    let selected = self.editing == Some(i);
                    if selected {
                        ui.strong(text);
                    } else {
                        ui.label(text);
                    }
                    if icons::button(ui, Icon::Edit, "Edit", "Edit", true).clicked() {
                        edit_idx = Some(i);
                    }
                    let remove_label = lang.t("drawing-view-remove", "Remove");
                    if icons::button(ui, Icon::Remove, remove_label, remove_label, true).clicked() {
                        delete_idx = Some(i);
                    }
                });
            }
            if let Some(i) = edit_idx {
                self.load_for_edit(i);
            }
            if let Some(i) = delete_idx {
                let mut next = self.breaks.clone();
                next.remove(i);
                return Some(ToolCommit::SetPartBreaks { sheet, view: view_key, breaks: next, close: false });
            }
            let restore_label = lang.t("drawing-view-restore-full-length", "Restore full length");
            if ui.button(restore_label).clicked() {
                return Some(ToolCommit::SetPartBreaks { sheet, view: view_key, breaks: Vec::new(), close: true });
            }
            ui.separator();
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-axis", "Axis"));
            for (axis, key, fallback) in [
                (BreakAxis::Horizontal, "drawing-view-param-axis-horizontal", "Horizontal"),
                (BreakAxis::Vertical, "drawing-view-param-axis-vertical", "Vertical"),
            ] {
                let label = lang.t(key, fallback);
                if icons::tile(ui, label, label, self.axis == axis, true, |p, c, col| paint_break_axis(p, c, axis, col)).clicked()
                    && self.axis != axis
                {
                    self.axis = axis;
                    self.reset_interval_from_bounds(bounds);
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-start", "Start, mm"));
            ui.add(egui::DragValue::new(&mut self.start).speed(0.5).max_decimals(2));
            ui.label(lang.t("drawing-view-param-end", "End, mm"));
            ui.add(egui::DragValue::new(&mut self.end).speed(0.5).max_decimals(2));
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-gap", "Gap, mm"));
            let stp_label = lang.t("drawing-view-param-gap-stp", "STP default");
            let custom_label = lang.t("drawing-view-param-gap-override", "Custom");
            if ui.selectable_label(self.gap_override.is_none(), stp_label).clicked() {
                self.gap_override = None;
            }
            if ui.selectable_label(self.gap_override.is_some(), custom_label).clicked() && self.gap_override.is_none() {
                self.gap_override = Some(4.0);
            }
            if let Some(gap) = &mut self.gap_override {
                ui.add(egui::DragValue::new(gap).speed(0.2).range(0.5..=20.0).max_decimals(1));
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-boundary-style", "Boundary"));
            let stp_label = lang.t("drawing-view-param-gap-stp", "STP default");
            if ui.selectable_label(self.style.is_none(), stp_label).clicked() {
                self.style = None;
            }
            for (style, label) in [
                (PartBreakStyle::Wavy, lang.t("drawing-view-param-boundary-wavy", "Wavy")),
                (PartBreakStyle::Zigzag, lang.t("drawing-view-param-boundary-zigzag", "Zigzag")),
                (PartBreakStyle::Hatch, lang.t("drawing-view-param-boundary-hatch", "Hatch")),
            ] {
                if icons::tile(ui, label, label, self.style == Some(style), true, |p, c, col| paint_part_break_style(p, c, style, col)).clicked() {
                    self.style = Some(style);
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-tilt", "Tilt, °"));
            ui.add(egui::DragValue::new(&mut self.tilt_deg).speed(0.5).range(-45.0..=45.0).max_decimals(1));
        });

        let candidate = self.candidate_breaks();
        if let Some(impact) = page.part_break_impact(view_key, &candidate) {
            let warn = ui.visuals().warn_fg_color;
            if !impact.hidden_holes.is_empty() {
                let count = impact.hidden_holes.len().to_string();
                ui.colored_label(warn, lang.f("drawing-part-break-impact-hidden-holes", "Hidden holes: { $count }", &[("count", &count)]));
            }
            if !impact.partial_holes.is_empty() {
                let count = impact.partial_holes.len().to_string();
                ui.colored_label(warn, lang.f("drawing-part-break-impact-partial-holes", "Partially cut holes: { $count }", &[("count", &count)]));
            }
            if impact.lost_dimensions > 0 {
                let count = impact.lost_dimensions.to_string();
                ui.colored_label(warn, lang.f("drawing-part-break-impact-lost-dimensions", "Lost dimensions: { $count }", &[("count", &count)]));
            }
        }

        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }

        ui.horizontal_wrapped(|ui| {
            let apply_label = lang.t("drawing-view-apply", "Apply");
            if icons::button(ui, Icon::Done, apply_label, apply_label, true).clicked() {
                if self.draft_break().is_some() {
                    self.error = None;
                    commit = Some(ToolCommit::SetPartBreaks { sheet, view: view_key, breaks: candidate, close: true });
                } else {
                    self.error = Some(lang.t("drawing-part-break-invalid", "Invalid part break parameters.").to_owned());
                }
            }
            if self.editing.is_some() {
                let cancel_label = lang.t("cancel", "Cancel");
                if icons::button(ui, Icon::Remove, cancel_label, cancel_label, true).clicked() {
                    self.editing = None;
                    self.error = None;
                    self.reset_interval_from_bounds(bounds);
                }
            }
        });
        commit
    }
}

// ---------------------------------------------------------------------------
// Local section tool (LocalSection)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct LocalSectionTool {
    loaded_for: Option<(usize, DimensionView)>,
    loaded_gen: u64,
    local_sections: Vec<LocalSection>,
    editing: Option<usize>,
    boundary: Vec<[f64; 2]>,
    closed: bool,
    style: BreakLineStyle,
    depth_is_ref: bool,
    depth_offset: f64,
    depth_ref: Option<ViewReference>,
    picking_ref: bool,
    error: Option<String>,
}

impl Default for LocalSectionTool {
    fn default() -> Self {
        Self {
            loaded_for: None,
            loaded_gen: 0,
            local_sections: Vec::new(),
            editing: None,
            boundary: Vec::new(),
            closed: false,
            style: BreakLineStyle::Wavy,
            depth_is_ref: false,
            depth_offset: 0.0,
            depth_ref: None,
            picking_ref: false,
            error: None,
        }
    }
}

impl LocalSectionTool {
    pub(super) fn sync_from(&mut self, page_index: usize, view: &ModelView, generation: u64) {
        let key = view.key();
        if self.loaded_for == Some((page_index, key)) && self.loaded_gen == generation {
            return;
        }
        self.loaded_for = Some((page_index, key));
        self.loaded_gen = generation;
        self.local_sections = view.local_sections.clone();
        self.editing = None;
        self.boundary.clear();
        self.closed = false;
        self.style = BreakLineStyle::Wavy;
        self.depth_is_ref = false;
        self.depth_offset = 0.0;
        self.depth_ref = None;
        self.picking_ref = false;
        self.error = None;
    }

    pub(super) fn load_for_edit(&mut self, index: usize) {
        let Some(ls) = self.local_sections.get(index) else { return };
        self.editing = Some(index);
        self.boundary = ls.boundary.clone();
        self.closed = self.boundary.len() >= 3;
        self.style = ls.style;
        match &ls.depth {
            LocalSectionDepth::Offset { value } => {
                self.depth_is_ref = false;
                self.depth_offset = *value;
                self.depth_ref = None;
            }
            LocalSectionDepth::Reference { id } => {
                self.depth_is_ref = true;
                self.depth_ref = Some(*id);
            }
        }
        self.picking_ref = false;
        self.error = None;
    }

    fn commit_current(&mut self, sheet: usize, view_key: DimensionView, missing_ref: &str) -> Option<ToolCommit> {
        if self.boundary.len() < 3 {
            return None;
        }
        let depth = if self.depth_is_ref {
            match &self.depth_ref {
                Some(id) => LocalSectionDepth::Reference { id: *id },
                None => {
                    self.closed = true;
                    self.error = Some(missing_ref.to_owned());
                    return None;
                }
            }
        } else {
            LocalSectionDepth::Offset { value: self.depth_offset }
        };
        self.error = None;
        self.picking_ref = false;
        self.closed = true;
        let item = LocalSection { boundary: self.boundary.clone(), style: self.style, depth };
        let mut next = self.local_sections.clone();
        if let Some(idx) = self.editing.filter(|&i| i < next.len()) {
            next[idx] = item;
        } else {
            next.push(item);
        }
        Some(ToolCommit::SetLocalSections { sheet, view: view_key, local_sections: next, close: true })
    }

    #[allow(clippy::too_many_arguments)]
    fn preview_and_interact(
        &mut self,
        page: &DrawingPage,
        view_key: DimensionView,
        painter: &Painter,
        point: impl Fn([f64; 2]) -> Pos2,
        hover_paper: Option<[f64; 2]>,
        click_paper: Option<[f64; 2]>,
        enter_pressed: bool,
        double_clicked: bool,
    ) -> Option<ToolCommit> {
        let scale = page.views.iter().find(|v| v.key() == view_key).map_or(1.0, |v| v.scale);

        for (i, ls) in self.local_sections.iter().enumerate() {
            if self.editing == Some(i) {
                continue;
            }
            paint_local_section_polygon(page, view_key, &ls.boundary, ls.style, true, scale, painter, &point, preview_existing_stroke(), None);
        }

        if enter_pressed
            && self.boundary.len() >= 3
            && let Some(commit) = self.commit_current(0, view_key, "Pick a reference edge on the view.")
        {
            return Some(commit);
        }

        if self.picking_ref {
            let cursor = click_paper.or(hover_paper);
            if let Some(paper_pos) = cursor
                && let Some((id, seg)) = hit_edge_target(page, view_key, point(paper_pos), &point)
            {
                painter.line_segment(seg.map(&point), Stroke::new(2.4, SELECTED));
                if click_paper.is_some() {
                    self.depth_ref = Some(ViewReference(id));
                    self.picking_ref = false;
                    self.error = None;
                }
            }
        } else {
            let bounds = page.view_local_bounds(view_key);
            let inside = |paper: [f64; 2]| -> Option<[f64; 2]> {
                let local = page.view_paper_to_local(view_key, paper)?;
                if let Some((lo, hi)) = bounds {
                    (local[0] >= lo[0] && local[0] <= hi[0] && local[1] >= lo[1] && local[1] <= hi[1]).then_some(local)
                } else {
                    Some(local)
                }
            };

            let is_near_first = |boundary: &[[f64; 2]], paper: [f64; 2]| -> bool {
                if boundary.len() < 3 {
                    return false;
                }
                let Some(first_paper) = page.view_local_to_paper(view_key, boundary[0]) else {
                    return false;
                };
                let paper_dist = libm::hypot(paper[0] - first_paper[0], paper[1] - first_paper[1]);
                paper_dist <= 5.0 || point(paper).distance(point(first_paper)) <= 10.0
            };

            if double_clicked && self.boundary.len() >= 3 {
                if let Some(commit) = self.commit_current(0, view_key, "Pick a reference edge on the view.") {
                    return Some(commit);
                }
            } else if !self.closed
                && !double_clicked
                && let Some(paper) = click_paper
                && let Some(local) = inside(paper)
            {
                if is_near_first(&self.boundary, paper) {
                    if let Some(commit) = self.commit_current(0, view_key, "Pick a reference edge on the view.") {
                        return Some(commit);
                    }
                } else {
                    self.boundary.push(local);
                    self.error = None;
                }
            }

            if !self.closed
                && let Some(hover) = hover_paper
                && let Some(local) = inside(hover)
                && let Some(&last) = self.boundary.last()
                && let (Some(a), Some(b)) = (page.view_local_to_paper(view_key, last), page.view_local_to_paper(view_key, local))
            {
                painter.line_segment([point(a), point(b)], Stroke::new(1.2, PREVIEW_SECTION_STROKE));
                if is_near_first(&self.boundary, hover)
                    && let Some(first_paper) = page.view_local_to_paper(view_key, self.boundary[0])
                {
                    painter.circle_stroke(point(first_paper), 7.0, Stroke::new(1.6, SELECTED));
                }
            }
        }

        let draw_closed = self.closed && self.boundary.len() >= 3;
        let fill = (self.boundary.len() >= 3).then(preview_section_fill);
        paint_local_section_polygon(page, view_key, &self.boundary, self.style, draw_closed, scale, painter, &point, PREVIEW_SECTION_STROKE, fill);
        for &v in &self.boundary {
            if let Some(p) = page.view_local_to_paper(view_key, v) {
                painter.circle_filled(point(p), 3.0, PREVIEW_SECTION_STROKE);
            }
        }
        None
    }

    fn panel(&mut self, ui: &mut egui::Ui, lang: &I18n, page: &DrawingPage, sheet: usize, view_key: DimensionView) -> Option<ToolCommit> {
        let mut commit = None;
        ui.label(lang.t("drawing-view-local-section-hint", "Click ≥3 vertices: click first point, double-click, or Enter to apply · Esc to cancel"));

        if page.lost_supports.get(&view_key) == Some(&SupportError::MissingLocalSectionReference) {
            ui.colored_label(
                ui.visuals().error_fg_color,
                lang.t("drawing-local-section-missing-ref", "Local section depth reference is missing. Pick a new edge."),
            );
        }

        if !self.local_sections.is_empty() {
            let mut edit_idx = None;
            let mut delete_idx = None;
            for (i, ls) in self.local_sections.iter().enumerate() {
                let depth_desc = match &ls.depth {
                    LocalSectionDepth::Offset { value } => format!("{value:.1} mm"),
                    LocalSectionDepth::Reference { .. } => lang.t("drawing-view-param-depth-reference", "Reference").to_owned(),
                };
                ui.horizontal_wrapped(|ui| {
                    let text = format!("{}. {} pts · {depth_desc}", i + 1, ls.boundary.len());
                    if self.editing == Some(i) {
                        ui.strong(text);
                    } else {
                        ui.label(text);
                    }
                    if icons::button(ui, Icon::Edit, "Edit", "Edit", true).clicked() {
                        edit_idx = Some(i);
                    }
                    let remove_label = lang.t("drawing-view-remove", "Remove");
                    if icons::button(ui, Icon::Remove, remove_label, remove_label, true).clicked() {
                        delete_idx = Some(i);
                    }
                });
            }
            if let Some(i) = edit_idx {
                self.load_for_edit(i);
            }
            if let Some(i) = delete_idx {
                let mut next = self.local_sections.clone();
                next.remove(i);
                return Some(ToolCommit::SetLocalSections { sheet, view: view_key, local_sections: next, close: false });
            }
            ui.separator();
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(format!("pts: {}", self.boundary.len()));
            if icons::button(ui, Icon::Undo, lang.t("act-edit-undo", "Undo"), lang.t("act-edit-undo", "Undo"), !self.boundary.is_empty()).clicked() {
                self.boundary.pop();
                if self.boundary.len() < 3 {
                    self.closed = false;
                }
            }
            if ui.add_enabled(!self.boundary.is_empty(), egui::Button::new(lang.t("lesson-editor-clear", "Clear"))).clicked() {
                self.boundary.clear();
                self.closed = false;
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-boundary-style", "Boundary"));
            for (style, label) in [
                (BreakLineStyle::Wavy, lang.t("drawing-view-param-boundary-wavy", "Wavy")),
                (BreakLineStyle::Zigzag, lang.t("drawing-view-param-boundary-zigzag", "Zigzag")),
            ] {
                if icons::tile(ui, label, label, self.style == style, true, |p, c, col| paint_break_line_style(p, c, style, col)).clicked() {
                    self.style = style;
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("drawing-view-param-depth", "Depth"));
            let offset_label = lang.t("drawing-view-param-depth-offset", "Offset, mm");
            let ref_label = lang.t("drawing-view-param-depth-reference", "Reference");
            if ui.selectable_label(!self.depth_is_ref, offset_label).clicked() {
                self.depth_is_ref = false;
                self.picking_ref = false;
            }
            if ui.selectable_label(self.depth_is_ref, ref_label).clicked() {
                self.depth_is_ref = true;
            }
        });

        if self.depth_is_ref {
            ui.horizontal_wrapped(|ui| {
                let pick_label = lang.t("drawing-view-param-depth-reference", "Pick edge");
                if icons::tile(ui, pick_label, pick_label, self.picking_ref, true, |p, c, col| icons::paint(p, c, Icon::Select, col)).clicked() {
                    self.picking_ref = !self.picking_ref;
                }
                if let Some(ViewReference(id)) = &self.depth_ref {
                    ui.label(format!("{id:?}"));
                } else {
                    ui.colored_label(ui.visuals().warn_fg_color, lang.t("drawing-local-section-missing-ref", "Pick a reference edge on the view."));
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.label(lang.t("drawing-view-param-depth-offset", "Offset, mm"));
                ui.add(egui::DragValue::new(&mut self.depth_offset).speed(0.5).max_decimals(2));
            });
        }

        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }

        ui.horizontal_wrapped(|ui| {
            let apply_label = lang.t("drawing-view-apply", "Apply");
            if icons::button(ui, Icon::Done, apply_label, apply_label, true).clicked() {
                if self.boundary.len() < 3 {
                    self.error = Some(lang.t("drawing-local-section-invalid", "Local section boundary requires at least 3 vertices.").to_owned());
                } else {
                    commit = self.commit_current(sheet, view_key, lang.t("drawing-local-section-missing-ref", "Pick a reference edge on the view."));
                }
            }
            if self.editing.is_some() {
                let cancel_label = lang.t("cancel", "Cancel");
                if icons::button(ui, Icon::Remove, cancel_label, cancel_label, true).clicked() {
                    self.editing = None;
                    self.boundary.clear();
                    self.closed = false;
                    self.picking_ref = false;
                    self.error = None;
                }
            }
        });
        commit
    }
}

// ---------------------------------------------------------------------------
// Standalone integration: toolbar, panel, action helpers
// ---------------------------------------------------------------------------

impl super::Standalone {
    pub(crate) fn view_tool_ready(&self) -> bool {
        self.preview_ready() && self.session.is_some() && self.pages().iter().any(|p| !p.views.is_empty())
    }

    pub(crate) fn part_break_tool_ready(&self) -> bool {
        self.preview_ready() && self.session.is_some() && self.pages().iter().any(|p| !p.views.is_empty() || p.has_flat_view)
    }

    pub(super) fn sync_flat_part_break_tool(&mut self) {
        if !matches!(self.view.view_tool, Some(ViewTool::PartBreak(_))) {
            return;
        }
        let Some((page_index, DimensionView::Flat)) = self.selection() else {
            return;
        };
        let pages_generation = self.pages_generation;
        let Some(breaks) = (|| {
            let page = self.pages().get(page_index)?;
            let sheet = self.doc()?.sheets().iter().position(|s| s["name"] == page.name)?;
            let flat = self.doc()?.sheet_flat(sheet).ok().flatten()?;
            Some(flat.breaks)
        })() else {
            return;
        };
        let Some(page) = self.loaded.as_ref().and_then(|l| l.as_ref().ok()).and_then(|l| l.preview.pages.get(page_index)) else {
            return;
        };
        if let Some(ViewTool::PartBreak(tool)) = &mut self.view.view_tool {
            tool.sync_from_breaks(page_index, page, DimensionView::Flat, &breaks, pages_generation);
        }
    }

    pub(crate) fn flat_tool_ready(&self) -> bool {
        self.preview_ready() && self.session.is_some() && !self.pages().is_empty()
    }

    pub(crate) fn view_tool_active(&self, kind: ViewToolKind) -> bool {
        self.view.view_tool.as_ref().is_some_and(|tool| tool.kind() == kind)
    }

    pub(crate) fn toggle_view_tool(&mut self, kind: ViewToolKind) {
        let already = self.view_tool_active(kind);
        self.cancel_command();
        if !already {
            self.view.view_tool = Some(ViewTool::new(kind));
        }
    }

    pub(crate) fn apply_view_tool_commit(&mut self, commit: ToolCommit) {
        let added_key = match &commit {
            ToolCommit::AddView { view, .. } => Some(view.key()),
            _ => None,
        };
        let deleted_key = match &commit {
            ToolCommit::DeleteView { view, .. } => Some(*view),
            _ => None,
        };
        let prev_page = self.selection().map(|(page, _)| page);
        let close_tool = match &commit {
            ToolCommit::AddView { .. } | ToolCommit::SetSheetFlat { .. } | ToolCommit::SetCrop { .. } => true,
            ToolCommit::SetPartBreaks { close, .. } | ToolCommit::SetLocalSections { close, .. } => *close,
            _ => false,
        };
        let flat_target_sheet = match &commit {
            ToolCommit::SetSheetFlat { sheet, flat: Some(_) } => Some(*sheet),
            _ => None,
        };
        let result = match commit {
            ToolCommit::AddView { sheet, view } => self.session_edit(|session| session.add_view(sheet, *view, None)),
            ToolCommit::SetAuxiliary { sheet, view, auxiliary, detached } => {
                self.session_edit(|session| session.set_view_auxiliary(sheet, view, auxiliary, detached))
            }
            ToolCommit::SetLocal { sheet, view, local, detached } => {
                self.session_edit(|session| session.set_view_local(sheet, view, local, detached))
            }
            ToolCommit::SetDetail { sheet, view, detail, scale } => self.session_edit(|session| session.set_view_detail(sheet, view, detail, scale)),
            ToolCommit::SetComplexSection { sheet, view, complex_section } => {
                self.session_edit(|session| session.set_view_complex_section(sheet, view, complex_section))
            }
            ToolCommit::SetViewCallout { sheet, view, label_note, label_offset, arrow_offset } => {
                self.session_edit(|session| session.set_view_callout(sheet, view, label_note, label_offset, arrow_offset))
            }
            ToolCommit::DeleteView { sheet, view } => self.session_edit(|session| session.delete_view(sheet, view)),
            ToolCommit::SetCrop { sheet, view, crop } => self.session_edit(|session| session.set_view_crop(sheet, view, crop)),
            ToolCommit::SetPartBreaks { sheet, view, breaks, .. } => {
                if view == DimensionView::Flat {
                    let Some(mut flat) = self.doc().and_then(|doc| doc.sheet_flat(sheet).ok().flatten()) else {
                        return;
                    };
                    flat.breaks = breaks;
                    self.session_edit(|session| session.set_sheet_flat(sheet, Some(flat)))
                } else {
                    self.session_edit(|session| session.set_view_breaks(sheet, view, breaks))
                }
            }
            ToolCommit::SetLocalSections { sheet, view, local_sections, .. } => {
                self.session_edit(|session| session.set_view_local_sections(sheet, view, local_sections))
            }
            ToolCommit::SetSheetFlat { sheet, flat } => self.session_edit(|session| session.set_sheet_flat(sheet, flat)),
        };
        if result.is_ok() {
            if let Some(sheet) = flat_target_sheet {
                self.selected_sheet = sheet;
                self.clamp_selected_sheet();
            }
            if close_tool {
                self.view.view_tool = None;
                if let Some(new_key) = added_key
                    && let Some(page_index) = prev_page
                {
                    self.view.selected_view = Some((page_index, new_key));
                }
            } else if deleted_key.is_some() {
                self.view.selected_view = None;
                self.view.selected_modifier = None;
                self.view.aux_edit = None;
                self.view.local_edit = None;
                self.view.detail_edit = None;
                self.view.complex_edit = None;
            } else if let Some(tool) = &mut self.view.view_tool {
                match tool {
                    ViewTool::Auxiliary(t) => t.loaded_gen = u64::MAX,
                    ViewTool::Local(t) => t.loaded_gen = u64::MAX,
                    ViewTool::Detail(t) => t.loaded_gen = u64::MAX,
                    ViewTool::Crop(t) => t.loaded_gen = u64::MAX,
                    ViewTool::PartBreak(t) => t.loaded_gen = u64::MAX,
                    ViewTool::LocalSection(t) => t.loaded_gen = u64::MAX,
                    ViewTool::ComplexSection(t) => t.loaded_gen = u64::MAX,
                    ViewTool::Flat(_) => {}
                }
            }
        }
    }

    pub(super) fn view_tools_toolbar(&mut self, ui: &mut egui::Ui, lang: &I18n) {
        let enabled = self.view_tool_ready();
        for (kind, name_key, name_en, hint_key, hint_en, paint_fn) in [
            (
                ViewToolKind::Auxiliary,
                "act-drawing-view-auxiliary",
                "Auxiliary view",
                "act-drawing-view-auxiliary-about",
                "Create an auxiliary view along a chosen direction",
                icons::view_auxiliary as fn(&Painter, Pos2, Color32),
            ),
            (
                ViewToolKind::Local,
                "act-drawing-view-local",
                "Local view",
                "act-drawing-view-local-about",
                "Create a local view of a circular region on the parent view",
                icons::view_local as fn(&Painter, Pos2, Color32),
            ),
            (
                ViewToolKind::Detail,
                "act-drawing-view-detail",
                "Detail view",
                "act-drawing-view-detail-about",
                "Create an enlarged detail element of a circular region on the parent view",
                icons::view_detail as fn(&Painter, Pos2, Color32),
            ),
            (
                ViewToolKind::Crop,
                "act-drawing-view-crop",
                "Crop view",
                "act-drawing-view-crop-about",
                "Crop a drawing view with a wavy or zigzag line",
                icons::view_crop as fn(&Painter, Pos2, Color32),
            ),
            (
                ViewToolKind::PartBreak,
                "act-drawing-view-part-break",
                "Part break",
                "act-drawing-view-part-break-about",
                "Shorten a long view by removing a middle interval",
                icons::view_part_break as fn(&Painter, Pos2, Color32),
            ),
            (
                ViewToolKind::LocalSection,
                "act-drawing-view-local-section",
                "Local section",
                "act-drawing-view-local-section-about",
                "Cut a local section inside a closed boundary on the view",
                icons::view_local_section as fn(&Painter, Pos2, Color32),
            ),
            (
                ViewToolKind::ComplexSection,
                "act-drawing-view-complex-section",
                "Complex section",
                "act-drawing-view-complex-section-about",
                "Create a stepped, broken, or planar section along a cutting path",
                icons::view_complex_section as fn(&Painter, Pos2, Color32),
            ),
            (
                ViewToolKind::Flat,
                "act-drawing-view-flat",
                "Flat pattern view",
                "act-drawing-view-flat-about",
                "Place an unfold flat pattern on the active sheet",
                icons::view_flat as fn(&Painter, Pos2, Color32),
            ),
        ] {
            let active = self.view_tool_active(kind);
            let tile_enabled = match kind {
                ViewToolKind::Flat => self.flat_tool_ready(),
                ViewToolKind::PartBreak => self.part_break_tool_ready(),
                _ => enabled,
            };
            let name = lang.t(name_key, name_en);
            let hint = lang.t(hint_key, hint_en);
            let resp = icons::tile(ui, name, hint, active, tile_enabled, paint_fn);
            if resp.clicked() {
                self.toggle_view_tool(kind);
                if self.view_tool_active(kind) {
                    resp.surrender_focus();
                }
            }
        }
    }

    pub(super) fn view_tools_panel(
        &mut self,
        ui: &mut egui::Ui,
        lang: &I18n,
        pick: &mut impl FnMut(Option<PathBuf>) -> Option<PathBuf>,
        sources: &mut impl FnMut() -> super::OpenModels,
    ) {
        let Some(tool_kind) = self.view.view_tool.as_ref().map(ViewTool::kind) else {
            return;
        };
        let title = match tool_kind {
            ViewToolKind::Auxiliary => lang.t("drawing-view-auxiliary-title", "Auxiliary view"),
            ViewToolKind::Local => lang.t("drawing-view-local-title", "Local view"),
            ViewToolKind::Detail => lang.t("drawing-view-detail-title", "Detail view"),
            ViewToolKind::Crop => lang.t("drawing-view-crop-title", "Crop view"),
            ViewToolKind::PartBreak => lang.t("drawing-view-part-break-title", "Part break"),
            ViewToolKind::LocalSection => lang.t("drawing-view-local-section-title", "Local section"),
            ViewToolKind::ComplexSection => lang.t("drawing-view-complex-section-title", "Complex section"),
            ViewToolKind::Flat => lang.t("drawing-view-flat-title", "Flat pattern view"),
        };
        if tool_kind == ViewToolKind::Flat {
            let sheet = self.selected_sheet();
            let existing = self.doc().and_then(|d| d.sheet_flat(sheet).ok().flatten());
            let drawing = self.path.clone();
            let mut commit = None;
            egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
                if let Some(ViewTool::Flat(tool)) = &mut self.view.view_tool {
                    commit = tool.panel(ui, lang, &drawing, sheet, existing.as_ref(), pick, sources);
                }
            });
            if let Some(commit) = commit {
                self.apply_view_tool_commit(commit);
            }
            return;
        }
        if tool_kind == ViewToolKind::PartBreak
            && let Some((page_index, DimensionView::Flat)) = self.selection()
        {
            let pages_generation = self.pages_generation;
            let flat_info = (|| {
                let page = self.pages().get(page_index)?;
                let sheet = self.doc()?.sheets().iter().position(|s| s["name"] == page.name)?;
                let flat = self.doc()?.sheet_flat(sheet).ok().flatten()?;
                let bounds = view_bounds_for_break(page, DimensionView::Flat);
                Some((page_index, sheet, flat.breaks, bounds))
            })();
            let mut commit = None;
            egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
                let Some((page_index, sheet, breaks, bounds)) = flat_info else {
                    ui.weak(lang.t("drawing-view-select", "Select a view on the sheet"));
                    return;
                };
                let Some(page) = self.loaded.as_ref().and_then(|l| l.as_ref().ok()).and_then(|l| l.preview.pages.get(page_index)) else {
                    return;
                };
                if let Some(ViewTool::PartBreak(t)) = &mut self.view.view_tool {
                    t.sync_from_breaks(page_index, page, DimensionView::Flat, &breaks, pages_generation);
                    commit = t.panel(ui, lang, page, sheet, DimensionView::Flat, bounds);
                }
            });
            if let Some(commit) = commit {
                self.apply_view_tool_commit(commit);
            }
            return;
        }
        let pages_generation = self.pages_generation;
        let selection = self.selection();
        let sheet_and_bounds = selection.and_then(|(page_index, key)| {
            let page = self.pages().get(page_index)?;
            let model_view = page.views.iter().find(|v| v.key() == key)?.clone();
            let sheet = self.doc()?.sheets().iter().position(|s| s["name"] == page.name)?;
            let bounds = page.view_local_bounds(key);
            let auto_letter = self.doc()?.next_section_letter(sheet).ok();
            Some((page_index, sheet, key, model_view, bounds, auto_letter))
        });

        let mut commit = None;
        egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
            let Some((page_index, sheet, view_key, model_view, bounds, auto_letter)) = sheet_and_bounds else {
                ui.weak(lang.t("drawing-view-select", "Select a view on the sheet"));
                return;
            };
            let Some(page) = self.loaded.as_ref().and_then(|l| l.as_ref().ok()).and_then(|l| l.preview.pages.get(page_index)) else {
                return;
            };
            if let Some(tool) = &mut self.view.view_tool {
                commit = match tool {
                    ViewTool::Auxiliary(t) => {
                        t.sync_from(page_index, &model_view, pages_generation, auto_letter);
                        t.panel(ui, lang);
                        None
                    }
                    ViewTool::Local(t) => {
                        t.sync_from(page_index, page, &model_view, pages_generation, auto_letter);
                        t.panel(ui, lang);
                        None
                    }
                    ViewTool::Detail(t) => {
                        t.sync_from(page_index, page, &model_view, pages_generation, auto_letter);
                        t.panel(ui, lang);
                        None
                    }
                    ViewTool::Crop(t) => {
                        t.sync_from(page_index, page, &model_view, pages_generation);
                        t.panel(ui, lang, sheet, view_key, bounds)
                    }
                    ViewTool::PartBreak(t) => {
                        t.sync_from(page_index, page, &model_view, pages_generation);
                        t.panel(ui, lang, page, sheet, view_key, bounds)
                    }
                    ViewTool::LocalSection(t) => {
                        t.sync_from(page_index, &model_view, pages_generation);
                        t.panel(ui, lang, page, sheet, view_key)
                    }
                    ViewTool::ComplexSection(t) => {
                        t.sync_from(page_index, &model_view, pages_generation, auto_letter);
                        t.panel(ui, lang, page, view_key);
                        None
                    }
                    ViewTool::Flat(_) => None,
                };
            }
        });
        if let Some(commit) = commit {
            self.apply_view_tool_commit(commit);
        }
    }

    pub(super) fn auxiliary_local_edit_panel(&mut self, ui: &mut egui::Ui, lang: &I18n) {
        if self.view.creation.is_some()
            || self.view.dimension.is_some()
            || self.view.view_tool.is_some()
            || self.view.smart_view.is_some()
            || self.sketch_tool.is_active()
        {
            return;
        }
        let Some((page_index, key)) = self.selection() else { return };
        let Some((sheet, view, callout_info)) = (|| {
            let page = self.pages().get(page_index)?;
            let view = page.views.iter().find(|v| v.key() == key)?.clone();
            let sheet = self.doc()?.sheets().iter().position(|s| s["name"] == page.name)?;
            let callout_info = page.detail_callout(key).map(|c| (c.radius_mm, [c.knee[0] - c.center[0], c.knee[1] - c.center[1]]));
            Some((sheet, view, callout_info))
        })() else {
            return;
        };
        let generation = self.pages_generation;
        let mut commits: Vec<ToolCommit> = Vec::new();

        if let Some(aux) = &view.auxiliary {
            let state = self.view.aux_edit.get_or_insert_with(|| AuxiliaryEditState {
                key: (page_index, key),
                loaded_gen: generation,
                letter: aux.letter.clone().unwrap_or_default(),
                label_note: view.label_note.clone().unwrap_or_default(),
                rotation_deg: aux.rotation_deg,
                detached: view.detached,
            });
            if state.key != (page_index, key) || state.loaded_gen != generation {
                *state = AuxiliaryEditState {
                    key: (page_index, key),
                    loaded_gen: generation,
                    letter: aux.letter.clone().unwrap_or_default(),
                    label_note: view.label_note.clone().unwrap_or_default(),
                    rotation_deg: aux.rotation_deg,
                    detached: view.detached,
                };
            }
            let title = lang.t("drawing-view-auxiliary-title", "Auxiliary view");
            egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let linked_label = lang.t("drawing-view-param-linked", "Linked to parent");
                    if icons::tile(ui, linked_label, linked_label, !state.detached, true, |p, c, col| paint_link_mode(p, c, false, col)).clicked() {
                        state.detached = false;
                    }
                    let detached_label = lang.t("drawing-view-param-detached", "Detached");
                    if icons::tile(ui, detached_label, detached_label, state.detached, true, |p, c, col| paint_link_mode(p, c, true, col)).clicked() {
                        state.detached = true;
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-view-param-letter", "Letter"));
                    ui.add(egui::TextEdit::singleline(&mut state.letter).id_salt("drawing-aux-edit-letter").desired_width(48.0));
                });
                view_callout_note_ui(ui, lang, "drawing-aux-edit-label-note", sheet, &view, &mut state.label_note, &mut commits);
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-view-param-rotation", "Rotation, °"));
                    ui.add(egui::DragValue::new(&mut state.rotation_deg).speed(1.0).range(-180.0..=180.0).max_decimals(1));
                    if ui.small_button("0°").clicked() {
                        state.rotation_deg = 0.0;
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let apply_label = lang.t("drawing-view-apply", "Apply");
                    if icons::button(ui, Icon::Done, apply_label, apply_label, true).clicked() {
                        let trimmed = state.letter.trim();
                        let letter = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                        commits.push(ToolCommit::SetAuxiliary {
                            sheet,
                            view: key,
                            auxiliary: Some(AuxiliaryView { letter, rotation_deg: state.rotation_deg }),
                            detached: Some(state.detached),
                        });
                    }
                    let delete_label = lang.t("drawing-view-delete", "Delete");
                    if icons::button(ui, Icon::Remove, delete_label, delete_label, true).clicked() {
                        commits.push(ToolCommit::DeleteView { sheet, view: key });
                    }
                });
            });
        } else if let Some(local) = &view.local {
            let state = self.view.local_edit.get_or_insert_with(|| LocalEditState {
                key: (page_index, key),
                loaded_gen: generation,
                center: local.center,
                radius: local.radius,
                boundary: local.boundary,
                letter: local.letter.clone().unwrap_or_default(),
                label_note: view.label_note.clone().unwrap_or_default(),
                detached: view.detached,
            });
            if state.key != (page_index, key) || state.loaded_gen != generation {
                *state = LocalEditState {
                    key: (page_index, key),
                    loaded_gen: generation,
                    center: local.center,
                    radius: local.radius,
                    boundary: local.boundary,
                    letter: local.letter.clone().unwrap_or_default(),
                    label_note: view.label_note.clone().unwrap_or_default(),
                    detached: view.detached,
                };
            }
            let title = lang.t("drawing-view-local-title", "Local view");
            egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-view-param-boundary-style", "Boundary"));
                    for (boundary, label) in [
                        (LocalBoundary::Natural, lang.t("drawing-view-param-boundary-natural", "Natural")),
                        (LocalBoundary::Wavy, lang.t("drawing-view-param-boundary-wavy", "Wavy")),
                    ] {
                        if icons::tile(ui, label, label, state.boundary == boundary, true, |p, c, col| paint_local_boundary(p, c, boundary, col))
                            .clicked()
                        {
                            state.boundary = boundary;
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let linked_label = lang.t("drawing-view-param-linked", "Linked to parent");
                    if icons::tile(ui, linked_label, linked_label, !state.detached, true, |p, c, col| paint_link_mode(p, c, false, col)).clicked() {
                        state.detached = false;
                    }
                    let detached_label = lang.t("drawing-view-param-detached", "Detached");
                    if icons::tile(ui, detached_label, detached_label, state.detached, true, |p, c, col| paint_link_mode(p, c, true, col)).clicked() {
                        state.detached = true;
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-view-param-center", "Center"));
                    ui.label("X");
                    ui.add(egui::DragValue::new(&mut state.center[0]).speed(0.5).max_decimals(2));
                    ui.label("Y");
                    ui.add(egui::DragValue::new(&mut state.center[1]).speed(0.5).max_decimals(2));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-view-param-radius", "Radius, mm"));
                    ui.add(egui::DragValue::new(&mut state.radius).speed(0.5).range(0.5..=500.0).max_decimals(2));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-view-param-letter", "Letter"));
                    ui.add(egui::TextEdit::singleline(&mut state.letter).id_salt("drawing-local-edit-letter").desired_width(48.0));
                });
                view_callout_note_ui(ui, lang, "drawing-local-edit-label-note", sheet, &view, &mut state.label_note, &mut commits);
                ui.horizontal_wrapped(|ui| {
                    let apply_label = lang.t("drawing-view-apply", "Apply");
                    if icons::button(ui, Icon::Done, apply_label, apply_label, true).clicked() {
                        let trimmed = state.letter.trim();
                        let letter = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                        commits.push(ToolCommit::SetLocal {
                            sheet,
                            view: key,
                            local: Some(LocalView { center: state.center, radius: state.radius, boundary: state.boundary, letter }),
                            detached: Some(state.detached),
                        });
                    }
                    let delete_label = lang.t("drawing-view-delete", "Delete");
                    if icons::button(ui, Icon::Remove, delete_label, delete_label, true).clicked() {
                        commits.push(ToolCommit::DeleteView { sheet, view: key });
                    }
                });
            });
        } else if let Some(detail) = &view.detail {
            let make_detail_state = || {
                let callout_radius_mm = callout_info.map_or(detail.radius, |(r, _)| r);
                let raw_offset = detail
                    .shelf_offset
                    .or_else(|| callout_info.map(|(_, offset)| offset))
                    .unwrap_or([callout_radius_mm + 8.0, callout_radius_mm + 8.0]);
                let (_, _, shelf_offset) = detail_callout_leader([0.0, 0.0], callout_radius_mm, raw_offset);
                let (shelf_angle_deg, shelf_length_mm) = shelf_polar(shelf_offset, callout_radius_mm);
                DetailEditState {
                    key: (page_index, key),
                    loaded_gen: generation,
                    center: detail.center,
                    radius: detail.radius,
                    scale: view.scale,
                    letter: detail.letter.clone().unwrap_or_default(),
                    label_note: view.label_note.clone().unwrap_or_default(),
                    custom_shelf: detail.shelf_offset.is_some(),
                    shelf_offset,
                    shelf_angle_deg,
                    shelf_length_mm,
                    callout_radius_mm,
                    as_section: detail.as_section.is_some(),
                    section_kind: detail.as_section.as_ref().map_or(SectionKind::Full, |s| s.kind),
                    section_offset: detail.as_section.as_ref().map_or(0.0, |s| s.offset),
                    section_supports: detail.as_section.as_ref().map_or(SectionSupports::Axis, |s| s.supports.clone()),
                    section_rotation_deg: detail.as_section.as_ref().map_or(0.0, |s| s.rotation_deg),
                    section_half_side: detail.as_section.as_ref().map_or(HalfSectionSide::Right, |s| s.half_side),
                }
            };
            let state = self.view.detail_edit.get_or_insert_with(make_detail_state);
            if state.key != (page_index, key) || state.loaded_gen != generation {
                *state = make_detail_state();
            }
            let title = lang.t("drawing-view-detail-title", "Detail view");
            egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-view-param-scale", "Scale"));
                    for &(val, label) in DRAWING_SCALES.iter().take(5) {
                        let selected = (state.scale - val).abs() < 1e-6;
                        if ui.selectable_label(selected, label).clicked() {
                            state.scale = val;
                        }
                    }
                    ui.add(egui::DragValue::new(&mut state.scale).speed(0.05).range(0.01..=10.0).max_decimals(3));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-view-param-center", "Center"));
                    ui.label("X");
                    ui.add(egui::DragValue::new(&mut state.center[0]).speed(0.5).max_decimals(2));
                    ui.label("Y");
                    ui.add(egui::DragValue::new(&mut state.center[1]).speed(0.5).max_decimals(2));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-view-param-radius", "Radius, mm"));
                    ui.add(egui::DragValue::new(&mut state.radius).speed(0.5).range(0.5..=500.0).max_decimals(2));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(lang.t("drawing-view-param-letter", "Letter"));
                    ui.add(egui::TextEdit::singleline(&mut state.letter).id_salt("drawing-detail-edit-letter").desired_width(48.0));
                });
                view_callout_note_ui(ui, lang, "drawing-detail-edit-label-note", sheet, &view, &mut state.label_note, &mut commits);
                let min_len = state.callout_radius_mm + DETAIL_SHELF_MIN_CLEARANCE_MM;
                ui.horizontal_wrapped(|ui| {
                    let auto_label = lang.t("drawing-view-param-callout-auto", "Auto");
                    if ui.selectable_label(!state.custom_shelf, auto_label).clicked() && state.custom_shelf {
                        state.custom_shelf = false;
                        let mut next = detail.clone();
                        next.shelf_offset = None;
                        commits.push(ToolCommit::SetDetail { sheet, view: key, detail: Some(next), scale: None });
                    }
                    ui.label(lang.t("drawing-view-param-callout-angle", "Callout angle, °"));
                    let angle_resp = ui.add(egui::DragValue::new(&mut state.shelf_angle_deg).speed(5.0).range(-180.0..=180.0).max_decimals(1));
                    ui.label(lang.t("drawing-view-param-callout-length", "Callout length, mm"));
                    let len_resp = ui.add(egui::DragValue::new(&mut state.shelf_length_mm).speed(0.5).range(min_len..=200.0).max_decimals(1));
                    if angle_resp.changed() || len_resp.changed() {
                        state.custom_shelf = true;
                        state.shelf_offset = shelf_offset_from_polar(state.shelf_angle_deg, state.shelf_length_mm, state.callout_radius_mm);
                    }
                    let should_commit_shelf = angle_resp.drag_stopped()
                        || len_resp.drag_stopped()
                        || (angle_resp.changed() && !angle_resp.dragged())
                        || (len_resp.changed() && !len_resp.dragged());
                    if should_commit_shelf {
                        state.custom_shelf = true;
                        state.shelf_offset = shelf_offset_from_polar(state.shelf_angle_deg, state.shelf_length_mm, state.callout_radius_mm);
                        let mut next = detail.clone();
                        next.shelf_offset = Some(state.shelf_offset);
                        commits.push(ToolCommit::SetDetail { sheet, view: key, detail: Some(next), scale: None });
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let as_sec_label = lang.t("drawing-view-param-as-section", "As section");
                    if icons::tile(ui, as_sec_label, as_sec_label, state.as_section, true, |p, c, col| {
                        super::creation::paint_section_kind(p, c, state.section_kind, col)
                    })
                    .clicked()
                    {
                        state.as_section = !state.as_section;
                    }
                });
                if state.as_section {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(lang.t("drawing-section-kind", "Mode"));
                        for (kind, key, fallback) in [
                            (SectionKind::Full, "drawing-section-kind-full", "Full section"),
                            (SectionKind::Removed, "drawing-section-kind-removed", "Removed section"),
                            (SectionKind::HalfView, "drawing-section-kind-half-view", "Half view / section"),
                        ] {
                            let label = lang.t(key, fallback);
                            if icons::tile(ui, label, label, state.section_kind == kind, true, |p, c, col| {
                                super::creation::paint_section_kind(p, c, kind, col)
                            })
                            .clicked()
                            {
                                state.section_kind = kind;
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(lang.t("drawing-section-offset", "Offset, mm"));
                        ui.add(egui::DragValue::new(&mut state.section_offset).speed(0.5).max_decimals(2));
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    let apply_label = lang.t("drawing-view-apply", "Apply");
                    if icons::button(ui, Icon::Done, apply_label, apply_label, state.scale > 0.0 && state.radius > 0.0).clicked() {
                        let trimmed = state.letter.trim();
                        let letter = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                        let as_section = state.as_section.then(|| SectionView {
                            supports: state.section_supports.clone(),
                            offset: state.section_offset,
                            letter: None,
                            kind: state.section_kind,
                            rotation_deg: state.section_rotation_deg,
                            half_side: state.section_half_side,
                        });
                        commits.push(ToolCommit::SetDetail {
                            sheet,
                            view: key,
                            detail: Some(DetailView {
                                center: state.center,
                                radius: state.radius,
                                letter,
                                shelf_offset: state.custom_shelf.then_some(state.shelf_offset),
                                as_section,
                            }),
                            scale: Some(state.scale),
                        });
                    }
                    let delete_label = lang.t("drawing-view-delete", "Delete");
                    if icons::button(ui, Icon::Remove, delete_label, delete_label, true).clicked() {
                        commits.push(ToolCommit::DeleteView { sheet, view: key });
                    }
                });
            });
        } else if let Some(cs) = &view.complex_section {
            let state = self.view.complex_edit.get_or_insert_with(|| ComplexSectionEditState {
                key: (page_index, key),
                loaded_gen: generation,
                path: cs.path.clone(),
                letter: cs.letter.clone().unwrap_or_default(),
                label_note: view.label_note.clone().unwrap_or_default(),
                auto_unhatch_ribs: cs.auto_unhatch_ribs,
                max_rib_thickness_mm: cs.max_rib_thickness_mm,
                unhatched: cs.unhatched.clone(),
            });
            if state.key != (page_index, key) || state.loaded_gen != generation {
                *state = ComplexSectionEditState {
                    key: (page_index, key),
                    loaded_gen: generation,
                    path: cs.path.clone(),
                    letter: cs.letter.clone().unwrap_or_default(),
                    label_note: view.label_note.clone().unwrap_or_default(),
                    auto_unhatch_ribs: cs.auto_unhatch_ribs,
                    max_rib_thickness_mm: cs.max_rib_thickness_mm,
                    unhatched: cs.unhatched.clone(),
                };
            }
            let title = lang.t("drawing-view-complex-section-title", "Complex section");
            egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
                let kind_label = match &state.path {
                    ComplexSectionPath::Stepped { .. } => lang.t("drawing-view-param-complex-stepped", "Stepped"),
                    ComplexSectionPath::Broken { .. } => lang.t("drawing-view-param-complex-broken", "Broken"),
                    ComplexSectionPath::Planar { .. } => lang.t("drawing-view-param-complex-planar", "Planar"),
                };
                ui.label(kind_label);
                ui.horizontal_wrapped(|ui| {
                    let flip_label = lang.t("drawing-view-param-flip-arrows", "Flip arrows");
                    if icons::tile(ui, flip_label, flip_label, false, true, paint_flip_arrows).clicked() {
                        flip_complex_path_arrows(&mut state.path);
                    }
                    ui.label(lang.t("drawing-view-param-letter", "Letter"));
                    ui.add(egui::TextEdit::singleline(&mut state.letter).id_salt("drawing-complex-edit-letter").desired_width(48.0));
                });
                view_callout_note_ui(ui, lang, "drawing-complex-edit-label-note", sheet, &view, &mut state.label_note, &mut commits);
                ui.horizontal_wrapped(|ui| {
                    let ribs_label = lang.t("drawing-view-param-auto-unhatch-ribs", "Auto unhatch ribs");
                    ui.toggle_value(&mut state.auto_unhatch_ribs, ribs_label);
                });
                if state.auto_unhatch_ribs {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(lang.t("drawing-view-param-max-rib-thickness", "Max rib thickness, mm"));
                        ui.add(egui::DragValue::new(&mut state.max_rib_thickness_mm).speed(0.5).range(0.5..=200.0).max_decimals(1));
                    });
                }
                ui.label(lang.t("drawing-view-param-unhatched-exclusions", "Unhatched exclusions"));
                paint_unhatched_list(ui, lang, &mut state.unhatched);
                ui.horizontal_wrapped(|ui| {
                    let apply_label = lang.t("drawing-view-apply", "Apply");
                    if icons::button(ui, Icon::Done, apply_label, apply_label, true).clicked() {
                        let trimmed = state.letter.trim();
                        let letter = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                        commits.push(ToolCommit::SetComplexSection {
                            sheet,
                            view: key,
                            complex_section: Some(ComplexSection {
                                path: state.path.clone(),
                                letter,
                                auto_unhatch_ribs: state.auto_unhatch_ribs,
                                max_rib_thickness_mm: state.max_rib_thickness_mm,
                                unhatched: state.unhatched.clone(),
                            }),
                        });
                    }
                    let delete_label = lang.t("drawing-view-delete", "Delete");
                    if icons::button(ui, Icon::Remove, delete_label, delete_label, true).clicked() {
                        commits.push(ToolCommit::DeleteView { sheet, view: key });
                    }
                });
            });
        }

        for commit in commits {
            self.apply_view_tool_commit(commit);
        }
    }
}

/// Shared UI row for editing a view's extra label note (e.g. "2 места") and resetting moved arrow/label offsets.
fn view_callout_note_ui(
    ui: &mut egui::Ui,
    lang: &I18n,
    id_salt: &str,
    sheet: usize,
    view: &ModelView,
    note: &mut String,
    commits: &mut Vec<ToolCommit>,
) {
    let has_offset = view.label_offset.is_some() || view.arrow_offset.is_some();
    ui.horizontal_wrapped(|ui| {
        ui.label(lang.t("drawing-view-param-label-note", "Label note"));
        let resp = ui.add(
            egui::TextEdit::singleline(note).id_salt(id_salt).hint_text(lang.t("drawing-view-param-label-note-hint", "2 places")).desired_width(96.0),
        );
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let changed_on_blur = resp.lost_focus() && note.trim() != view.label_note.as_deref().unwrap_or("");
        if enter || changed_on_blur {
            let trimmed = note.trim();
            let label_note = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            if label_note != view.label_note {
                commits.push(ToolCommit::SetViewCallout {
                    sheet,
                    view: view.key(),
                    label_note,
                    label_offset: view.label_offset,
                    arrow_offset: view.arrow_offset,
                });
            }
        }
        if has_offset && ui.small_button(lang.t("drawing-view-param-reset-positions", "Reset positions")).clicked() {
            commits.push(ToolCommit::SetViewCallout {
                sheet,
                view: view.key(),
                label_note: view.label_note.clone(),
                label_offset: None,
                arrow_offset: None,
            });
        }
    });
}

// ---------------------------------------------------------------------------
// Shared geometry & icon drawing helpers
// ---------------------------------------------------------------------------

pub(super) fn crop_cut_segment(lo: [f64; 2], hi: [f64; 2], side: CropSide, position: f64, tilt_deg: f64) -> ([f64; 2], [f64; 2], Vec<[f64; 2]>) {
    let tan_t = libm::tan(tilt_deg.clamp(-45.0, 45.0).to_radians());
    match side {
        CropSide::Right => {
            let cy = f64::midpoint(lo[1], hi[1]);
            let x_bot = position + (lo[1] - cy) * tan_t;
            let x_top = position + (hi[1] - cy) * tan_t;
            ([x_bot, lo[1]], [x_top, hi[1]], vec![[x_bot, lo[1]], [hi[0], lo[1]], [hi[0], hi[1]], [x_top, hi[1]]])
        }
        CropSide::Left => {
            let cy = f64::midpoint(lo[1], hi[1]);
            let x_bot = position + (lo[1] - cy) * tan_t;
            let x_top = position + (hi[1] - cy) * tan_t;
            ([x_top, hi[1]], [x_bot, lo[1]], vec![[lo[0], lo[1]], [x_bot, lo[1]], [x_top, hi[1]], [lo[0], hi[1]]])
        }
        CropSide::Top => {
            let cx = f64::midpoint(lo[0], hi[0]);
            let y_left = position + (lo[0] - cx) * tan_t;
            let y_right = position + (hi[0] - cx) * tan_t;
            ([lo[0], y_left], [hi[0], y_right], vec![[lo[0], y_left], [hi[0], y_right], [hi[0], hi[1]], [lo[0], hi[1]]])
        }
        CropSide::Bottom => {
            let cx = f64::midpoint(lo[0], hi[0]);
            let y_left = position + (lo[0] - cx) * tan_t;
            let y_right = position + (hi[0] - cx) * tan_t;
            ([hi[0], y_right], [lo[0], y_left], vec![[lo[0], lo[1]], [hi[0], lo[1]], [hi[0], y_right], [lo[0], y_left]])
        }
    }
}

fn wavy_points(start: [f64; 2], end: [f64; 2], scale: f64) -> Vec<[f64; 2]> {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let len = libm::hypot(dx, dy);
    if !(len.is_finite() && len > 1e-9) {
        return vec![start, end];
    }
    let dir = [dx / len, dy / len];
    let normal = [-dir[1], dir[0]];
    let len_mm = len / scale.max(1e-6);
    let waves = (len_mm / 12.0).round().max(2.0) as usize;
    let amp = (1.1_f64.min(len_mm * 0.04)).max(0.35) * scale;
    let steps = waves * 12;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let offset = amp * libm::sin(t * waves as f64 * std::f64::consts::TAU);
        pts.push([start[0] + dx * t + normal[0] * offset, start[1] + dy * t + normal[1] * offset]);
    }
    pts
}

fn zigzag_points(start: [f64; 2], end: [f64; 2], overhang: f64, scale: f64) -> Vec<[f64; 2]> {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let len = libm::hypot(dx, dy);
    if !(len.is_finite() && len > 1e-9) {
        return vec![start, end];
    }
    let dir = [dx / len, dy / len];
    let normal = [-dir[1], dir[0]];
    let p0 = [start[0] - dir[0] * overhang, start[1] - dir[1] * overhang];
    let p1 = [end[0] + dir[0] * overhang, end[1] + dir[1] * overhang];
    let len_mm = len / scale.max(1e-6);
    let count = if len_mm >= 90.0 {
        3
    } else if len_mm >= 45.0 {
        2
    } else {
        1
    };
    let half_w = 1.6 * scale;
    let amp = 2.6 * scale;
    let mut pts = Vec::with_capacity(count * 4 + 2);
    pts.push(p0);
    for k in 0..count {
        let ct = (k as f64 + 0.5) / count as f64;
        let c = [start[0] + dx * ct, start[1] + dy * ct];
        pts.push([c[0] - dir[0] * half_w, c[1] - dir[1] * half_w]);
        pts.push([c[0] - dir[0] * half_w * 0.35 + normal[0] * amp, c[1] - dir[1] * half_w * 0.35 + normal[1] * amp]);
        pts.push([c[0] + dir[0] * half_w * 0.35 - normal[0] * amp, c[1] + dir[1] * half_w * 0.35 - normal[1] * amp]);
        pts.push([c[0] + dir[0] * half_w, c[1] + dir[1] * half_w]);
    }
    pts.push(p1);
    pts
}

fn break_line_points(start: [f64; 2], end: [f64; 2], style: BreakLineStyle, scale: f64) -> Vec<[f64; 2]> {
    match style {
        BreakLineStyle::Wavy => wavy_points(start, end, scale),
        BreakLineStyle::Zigzag => zigzag_points(start, end, 2.5 * scale, scale),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_part_break_preview(
    page: &DrawingPage,
    view_key: DimensionView,
    lo: [f64; 2],
    hi: [f64; 2],
    axis: BreakAxis,
    start: f64,
    end: f64,
    style: Option<PartBreakStyle>,
    tilt_deg: f64,
    scale: f64,
    painter: &Painter,
    point: &impl Fn([f64; 2]) -> Pos2,
    active: bool,
) {
    let resolved = style.unwrap_or(PartBreakStyle::Wavy);
    let tan_t = if resolved == PartBreakStyle::Zigzag { libm::tan(tilt_deg.clamp(-45.0, 45.0).to_radians()) } else { 0.0 };
    let (seg_a, seg_b, quad) = match axis {
        BreakAxis::Horizontal => {
            let cy = f64::midpoint(lo[1], hi[1]);
            let d_bot = (lo[1] - cy) * tan_t;
            let d_top = (hi[1] - cy) * tan_t;
            let a = ([start + d_bot, lo[1]], [start + d_top, hi[1]]);
            let b = ([end + d_bot, lo[1]], [end + d_top, hi[1]]);
            let q = vec![a.0, b.0, b.1, a.1];
            (a, b, q)
        }
        BreakAxis::Vertical => {
            let cx = f64::midpoint(lo[0], hi[0]);
            let d_l = (lo[0] - cx) * tan_t;
            let d_r = (hi[0] - cx) * tan_t;
            let a = ([lo[0], start + d_l], [hi[0], start + d_r]);
            let b = ([lo[0], end + d_l], [hi[0], end + d_r]);
            let q = vec![a.0, a.1, b.1, b.0];
            (a, b, q)
        }
    };

    if end > start {
        let paper_quad: Vec<Pos2> = quad.iter().filter_map(|&p| page.view_local_to_paper(view_key, p)).map(point).collect();
        if paper_quad.len() >= 3 {
            let fill = if active { preview_removed_fill() } else { Color32::from_rgba_unmultiplied(120, 120, 130, 26) };
            painter.add(egui::Shape::convex_polygon(paper_quad, fill, Stroke::NONE));
        }
    }

    let stroke = Stroke::new(if active { 1.8 } else { 1.1 }, if active { SELECTED } else { preview_existing_stroke() });
    for (p0, p1) in [seg_a, seg_b] {
        match resolved {
            PartBreakStyle::Wavy => {
                let pts: Vec<Pos2> = wavy_points(p0, p1, scale).iter().filter_map(|&p| page.view_local_to_paper(view_key, p)).map(point).collect();
                if pts.len() >= 2 {
                    painter.add(egui::Shape::line(pts, stroke));
                }
            }
            PartBreakStyle::Zigzag => {
                let pts: Vec<Pos2> =
                    zigzag_points(p0, p1, 2.5 * scale, scale).iter().filter_map(|&p| page.view_local_to_paper(view_key, p)).map(point).collect();
                if pts.len() >= 2 {
                    painter.add(egui::Shape::line(pts, stroke));
                }
            }
            PartBreakStyle::Hatch => {
                if let (Some(a), Some(b)) = (page.view_local_to_paper(view_key, p0), page.view_local_to_paper(view_key, p1)) {
                    painter.add(egui::Shape::dashed_line(&[point(a), point(b)], stroke, 4.0, 3.0));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_local_section_polygon(
    page: &DrawingPage,
    view_key: DimensionView,
    boundary: &[[f64; 2]],
    style: BreakLineStyle,
    closed: bool,
    scale: f64,
    painter: &Painter,
    point: &impl Fn([f64; 2]) -> Pos2,
    color: Color32,
    fill: Option<Color32>,
) {
    if boundary.is_empty() {
        return;
    }
    if let Some(fill_color) = fill
        && boundary.len() >= 3
    {
        let poly: Vec<Pos2> = boundary.iter().filter_map(|&p| page.view_local_to_paper(view_key, p)).map(point).collect();
        if poly.len() >= 3 {
            painter.add(egui::Shape::convex_polygon(poly, fill_color, Stroke::NONE));
        }
    }
    let stroke = Stroke::new(1.5, color);
    let edges = if closed { boundary.len() } else { boundary.len().saturating_sub(1) };
    for i in 0..edges {
        let a = boundary[i];
        let b = boundary[(i + 1) % boundary.len()];
        let pts: Vec<Pos2> = break_line_points(a, b, style, scale).iter().filter_map(|&p| page.view_local_to_paper(view_key, p)).map(point).collect();
        if pts.len() >= 2 {
            painter.add(egui::Shape::line(pts, stroke));
        }
    }
}

fn hit_edge_target(
    page: &DrawingPage,
    view_key: DimensionView,
    screen_pos: Pos2,
    point: &impl Fn([f64; 2]) -> Pos2,
) -> Option<(TopoId, [[f64; 2]; 2])> {
    let geom = page.dimension_views.get(&view_key)?;
    let mut best: Option<(f32, TopoId, [[f64; 2]; 2])> = None;
    for (id, seg) in geom.edge_targets() {
        let a = point(seg[0]);
        let b = point(seg[1]);
        let ab = b - a;
        let len_sq = ab.length_sq();
        let t = if len_sq > 1e-6 { ((screen_pos - a).dot(ab) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
        let dist = screen_pos.distance(a + ab * t);
        if dist <= 8.0 && best.is_none_or(|(best_d, _, _)| dist < best_d) {
            best = Some((dist, id, seg));
        }
    }
    best.map(|(_, id, seg)| (id, seg))
}

fn paint_crop_side(painter: &Painter, c: Pos2, side: CropSide, col: Color32) {
    let s = icons::scale(painter.ctx());
    let stroke = Stroke::new(1.5 * s, col);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.rect_stroke(egui::Rect::from_center_size(c, vec2(11.0 * s, 9.0 * s)), 0.0, Stroke::new(1.0 * s, col), egui::StrokeKind::Middle);
    let cut = match side {
        CropSide::Left => [at(-2.5, -5.5), at(-2.5, 5.5)],
        CropSide::Right => [at(2.5, -5.5), at(2.5, 5.5)],
        CropSide::Top => [at(-6.5, -2.0), at(6.5, -2.0)],
        CropSide::Bottom => [at(-6.5, 2.0), at(6.5, 2.0)],
    };
    painter.line_segment(cut, stroke);
}

fn paint_break_line_style(painter: &Painter, c: Pos2, style: BreakLineStyle, col: Color32) {
    let s = icons::scale(painter.ctx());
    let stroke = Stroke::new(1.5 * s, col);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    let pts = match style {
        BreakLineStyle::Wavy => vec![at(-6.0, 0.0), at(-3.0, -2.5), at(0.0, 0.0), at(3.0, 2.5), at(6.0, 0.0)],
        BreakLineStyle::Zigzag => vec![at(-6.0, 0.0), at(-2.0, 0.0), at(-0.8, -3.5), at(0.8, 3.5), at(2.0, 0.0), at(6.0, 0.0)],
    };
    painter.add(egui::Shape::line(pts, stroke));
}

fn paint_part_break_style(painter: &Painter, c: Pos2, style: PartBreakStyle, col: Color32) {
    match style {
        PartBreakStyle::Wavy => paint_break_line_style(painter, c, BreakLineStyle::Wavy, col),
        PartBreakStyle::Zigzag => paint_break_line_style(painter, c, BreakLineStyle::Zigzag, col),
        PartBreakStyle::Hatch => {
            let s = icons::scale(painter.ctx());
            let stroke = Stroke::new(1.4 * s, col);
            let at = |x: f32, y: f32| c + vec2(x * s, y * s);
            painter.line_segment([at(-5.0, 3.0), at(0.0, -2.0)], stroke);
            painter.line_segment([at(-1.0, 3.0), at(4.0, -2.0)], stroke);
        }
    }
}

fn paint_break_axis(painter: &Painter, c: Pos2, axis: BreakAxis, col: Color32) {
    let s = icons::scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, col);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    match axis {
        BreakAxis::Horizontal => {
            painter.line_segment([at(-2.5, -5.0), at(-2.5, 5.0)], stroke);
            painter.line_segment([at(2.5, -5.0), at(2.5, 5.0)], stroke);
        }
        BreakAxis::Vertical => {
            painter.line_segment([at(-5.0, -2.5), at(5.0, -2.5)], stroke);
            painter.line_segment([at(-5.0, 2.5), at(5.0, 2.5)], stroke);
        }
    }
}

fn rotate_2d(p: [f64; 2], center: [f64; 2], sin_a: f64, cos_a: f64) -> [f64; 2] {
    let dx = p[0] - center[0];
    let dy = p[1] - center[1];
    [center[0] + dx * cos_a - dy * sin_a, center[1] + dx * sin_a + dy * cos_a]
}

fn arc_polyline(center: [f64; 2], radius: f64, start: f64, sweep: f64, to_screen: impl Fn([f64; 2]) -> Pos2) -> Vec<Pos2> {
    let steps = ((sweep.abs() / (std::f64::consts::TAU / 32.0)).ceil() as usize).clamp(4, 64);
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let angle = start + sweep * (i as f64 / steps as f64);
        let (sin, cos) = libm::sincos(angle);
        pts.push(to_screen([center[0] + radius * cos, center[1] + radius * sin]));
    }
    pts
}

pub(super) fn circle_points(center: [f64; 2], radius: f64) -> Vec<[f64; 2]> {
    let steps = 48usize;
    let mut out = Vec::with_capacity(steps);
    for i in 0..steps {
        let angle = i as f64 / steps as f64 * std::f64::consts::TAU;
        let (sin, cos) = libm::sincos(angle);
        out.push([center[0] + radius * cos, center[1] + radius * sin]);
    }
    out
}

pub(super) fn circular_wavy_points(center: [f64; 2], radius: f64) -> Vec<[f64; 2]> {
    if !(radius.is_finite() && radius > 0.0) {
        return Vec::new();
    }
    let waves = 8usize;
    let steps = 64usize;
    let amp = (radius * 0.04).clamp(0.3, 1.0);
    let mut out = Vec::with_capacity(steps);
    for i in 0..steps {
        let angle = i as f64 / steps as f64 * std::f64::consts::TAU;
        let r = radius + amp * libm::sin(angle * waves as f64);
        let (sin, cos) = libm::sincos(angle);
        out.push([center[0] + r * cos, center[1] + r * sin]);
    }
    out
}

pub(super) fn local_view_fits(page: &DrawingPage, origin: [f64; 2], diameter_mm: f64) -> bool {
    let [sheet_w, _] = page.sheet.size_mm;
    origin[0] >= 0.0 && origin[1] >= 0.0 && origin[0] + diameter_mm <= sheet_w
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_local_boundary_on_parent(
    page: &DrawingPage,
    parent_key: DimensionView,
    center: [f64; 2],
    radius: f64,
    boundary: LocalBoundary,
    painter: &Painter,
    point: &impl Fn([f64; 2]) -> Pos2,
    color: Color32,
) {
    let local_pts = if boundary == LocalBoundary::Wavy { circular_wavy_points(center, radius) } else { circle_points(center, radius) };
    let screen_pts: Vec<Pos2> = local_pts.into_iter().filter_map(|p| page.view_local_to_paper(parent_key, p)).map(point).collect();
    if screen_pts.len() >= 3 {
        painter.add(egui::Shape::convex_polygon(screen_pts.clone(), preview_section_fill(), Stroke::NONE));
        painter.add(egui::Shape::closed_line(screen_pts, Stroke::new(1.5, color)));
    }
}

fn paint_arrow_on_parent(painter: &Painter, parent_view: &ModelView, letter: &str, slot: usize, point: &impl Fn([f64; 2]) -> Pos2, color: Color32) {
    let tip = [parent_view.origin[0], parent_view.origin[1] + 20.0 + slot as f64 * 16.0];
    let tail = [tip[0] - 12.0, tip[1]];
    let base = [tip[0] - 4.0, tip[1]];
    painter.line_segment([point(tail), point(base)], Stroke::new(1.6, color));
    let head = vec![point(tip), point([base[0], base[1] + 1.5]), point([base[0], base[1] - 1.5])];
    painter.add(egui::Shape::convex_polygon(head, color, Stroke::NONE));
    painter.text(point([tail[0] - 2.0, tail[1]]), egui::Align2::RIGHT_CENTER, letter, egui::FontId::proportional(13.0), color);
}

fn paint_link_mode(painter: &Painter, c: Pos2, detached: bool, col: Color32) {
    let s = icons::scale(painter.ctx());
    let stroke = Stroke::new(1.4 * s, col);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.rect_stroke(egui::Rect::from_center_size(at(-3.5, 0.0), vec2(5.0 * s, 5.0 * s)), 0.0, stroke, egui::StrokeKind::Middle);
    painter.rect_stroke(
        egui::Rect::from_center_size(at(3.5, if detached { -2.0 } else { 0.0 }), vec2(5.0 * s, 5.0 * s)),
        0.0,
        stroke,
        egui::StrokeKind::Middle,
    );
    if !detached {
        painter.line_segment([at(-1.0, 0.0), at(1.0, 0.0)], stroke);
    }
}

fn paint_projection_side(painter: &Painter, c: Pos2, side: ProjectionSide, col: Color32) {
    let s = icons::scale(painter.ctx());
    let stroke = Stroke::new(1.2 * s, col);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.rect_stroke(egui::Rect::from_center_size(c, vec2(5.5 * s, 5.5 * s)), 0.0, stroke, egui::StrokeKind::Middle);
    let arrow = match side {
        ProjectionSide::Left => [at(-3.5, 0.0), at(-6.5, 0.0)],
        ProjectionSide::Right => [at(3.5, 0.0), at(6.5, 0.0)],
        ProjectionSide::Above => [at(0.0, -3.5), at(0.0, -6.5)],
        ProjectionSide::Below => [at(0.0, 3.5), at(0.0, 6.5)],
    };
    painter.line_segment(arrow, Stroke::new(2.0 * s, col));
}

fn paint_local_boundary(painter: &Painter, c: Pos2, boundary: LocalBoundary, col: Color32) {
    let s = icons::scale(painter.ctx());
    let stroke = Stroke::new(1.4 * s, col);
    let pts = match boundary {
        LocalBoundary::Natural => circle_points([0.0, 0.0], 5.0),
        LocalBoundary::Wavy => circular_wavy_points([0.0, 0.0], 5.0),
    };
    let screen: Vec<Pos2> = pts.into_iter().map(|[x, y]| c + vec2(x as f32 * s, y as f32 * s)).collect();
    painter.add(egui::Shape::closed_line(screen, stroke));
}

pub(super) fn unit_2d(v: [f64; 2]) -> Option<[f64; 2]> {
    let len = libm::hypot(v[0], v[1]);
    (len.is_finite() && len > 1e-9).then_some([v[0] / len, v[1] / len])
}

fn unit_3d(v: mcadr_math::Vec3) -> Option<mcadr_math::Vec3> {
    let len = libm::sqrt(v.dot(v));
    (len.is_finite() && len > 1e-9).then_some(v * (1.0 / len))
}

pub(super) fn perp_unit(p0: [f64; 2], p1: [f64; 2]) -> Option<[f64; 2]> {
    unit_2d([-(p1[1] - p0[1]), p1[0] - p0[0]])
}

const AUX_EDGE_PICK_MM: f64 = 6.0;
const AUX_EDGE_REPICK_MM: f64 = 4.0;

fn same_edge(a0: [f64; 2], a1: [f64; 2], b0: [f64; 2], b1: [f64; 2]) -> bool {
    let near = |p: [f64; 2], q: [f64; 2]| libm::hypot(p[0] - q[0], p[1] - q[1]) < 0.1;
    (near(a0, b0) && near(a1, b1)) || (near(a0, b1) && near(a1, b0))
}

pub(super) fn point_to_segment_distance(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let len_sq = ab[0] * ab[0] + ab[1] * ab[1];
    if len_sq <= 1e-12 {
        return libm::hypot(p[0] - a[0], p[1] - a[1]);
    }
    let t = (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / len_sq).clamp(0.0, 1.0);
    libm::hypot(p[0] - (a[0] + ab[0] * t), p[1] - (a[1] + ab[1] * t))
}

fn pick_parent_edge_within(page: &DrawingPage, parent: &ModelView, cursor: [f64; 2], max_dist_mm: f64) -> Option<([f64; 2], [f64; 2], [f64; 2])> {
    let parent_center = page.view_center(parent)?;
    let mut best: Option<(f64, [f64; 2], [f64; 2])> = None;
    page.for_each_view_segment(parent, |[p0, p1]| {
        if libm::hypot(p1[0] - p0[0], p1[1] - p0[1]) < 0.5 {
            return;
        }
        let dist = point_to_segment_distance(cursor, p0, p1);
        if dist <= max_dist_mm && best.is_none_or(|(best_d, _, _)| dist < best_d) {
            best = Some((dist, p0, p1));
        }
    });
    let (_, p0, p1) = best?;
    let mut n2d = perp_unit(p0, p1)?;
    let mid = [f64::midpoint(p0[0], p1[0]), f64::midpoint(p0[1], p1[1])];
    let out_dot = (mid[0] - parent_center[0]) * n2d[0] + (mid[1] - parent_center[1]) * n2d[1];
    if out_dot < 0.0 {
        n2d = [-n2d[0], -n2d[1]];
    }
    Some((p0, p1, n2d))
}

pub(super) fn direction_from_edge(parent: &ModelView, p0: [f64; 2], p1: [f64; 2], n2d: [f64; 2]) -> Option<ProjectionDirection> {
    let mut d2d = unit_2d([p1[0] - p0[0], p1[1] - p0[1]])?;
    if !(d2d[0] > 1e-6 || (d2d[0].abs() <= 1e-6 && d2d[1] > 0.0)) {
        d2d = [-d2d[0], -d2d[1]];
    }
    let n2d = unit_2d(n2d)?;
    let [right, up] = parent.direction.camera_frame().ok()?;
    let aux_normal = unit_3d(right * n2d[0] + up * n2d[1])?;
    let x_axis = unit_3d(right * d2d[0] + up * d2d[1])?;
    let y_axis = unit_3d(aux_normal.cross(x_axis))?;
    Some(ProjectionDirection::from_frame([x_axis, y_axis, aux_normal]))
}

pub(super) fn paint_edge_normal_arrow(
    painter: &Painter,
    p0: [f64; 2],
    p1: [f64; 2],
    n2d: [f64; 2],
    point: &impl Fn([f64; 2]) -> Pos2,
    color: Color32,
) {
    painter.line_segment([point(p0), point(p1)], Stroke::new(3.0, color));
    let mid = [f64::midpoint(p0[0], p1[0]), f64::midpoint(p0[1], p1[1])];
    let tail = mid;
    let tip = [mid[0] + n2d[0] * 12.0, mid[1] + n2d[1] * 12.0];
    let base = [mid[0] + n2d[0] * 8.0, mid[1] + n2d[1] * 8.0];
    let perp = [-n2d[1], n2d[0]];
    painter.line_segment([point(tail), point(base)], Stroke::new(1.8, color));
    let head = vec![point(tip), point([base[0] + perp[0] * 1.6, base[1] + perp[1] * 1.6]), point([base[0] - perp[0] * 1.6, base[1] - perp[1] * 1.6])];
    painter.add(egui::Shape::convex_polygon(head, color, Stroke::NONE));
}

pub(super) fn rect_fits_sheet(page: &DrawingPage, origin: [f64; 2], size: [f64; 2]) -> bool {
    let [sheet_w, _] = page.sheet.size_mm;
    origin[0] >= 0.0 && origin[1] >= 0.0 && origin[0] + size[0] <= sheet_w
}

pub(super) fn format_scale_badge(scale: f64) -> String {
    for &(val, label) in &DRAWING_SCALES {
        if (scale - val).abs() < 1e-6 {
            return label.to_owned();
        }
    }
    if scale < 1.0 && scale > 0.0 { format!("{:.1}:1", 1.0 / scale) } else { format!("1:{scale:.1}") }
}

fn flip_complex_path_arrows(path: &mut ComplexSectionPath) {
    match path {
        ComplexSectionPath::Stepped { arrow_dir, .. }
        | ComplexSectionPath::Broken { arrow_dir, .. }
        | ComplexSectionPath::Planar { arrow_dir, .. } => {
            *arrow_dir = [-arrow_dir[0], -arrow_dir[1]];
        }
    }
}

fn paint_unhatched_list(ui: &mut egui::Ui, lang: &I18n, unhatched: &mut Vec<UnhatchedExclusion>) {
    let mut remove_idx = None;
    for (i, ex) in unhatched.iter().enumerate() {
        ui.horizontal_wrapped(|ui| {
            let desc = match ex {
                UnhatchedExclusion::Face { id } => format!("{}. {:?}", i + 1, id.0),
                UnhatchedExclusion::Polygon { vertices } => format!("{}. {} pts", i + 1, vertices.len()),
            };
            ui.label(desc);
            let remove_label = lang.t("drawing-view-remove", "Remove");
            if icons::button(ui, Icon::Remove, remove_label, remove_label, true).clicked() {
                remove_idx = Some(i);
            }
        });
    }
    if let Some(i) = remove_idx {
        unhatched.remove(i);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_detail_callout_on_parent(
    page: &DrawingPage,
    parent_key: DimensionView,
    parent_scale: f64,
    center: [f64; 2],
    radius: f64,
    shelf_offset: Option<[f64; 2]>,
    letter: &str,
    painter: &Painter,
    point: &impl Fn([f64; 2]) -> Pos2,
    color: Color32,
) {
    let local_pts = circle_points(center, radius);
    let screen_pts: Vec<Pos2> = local_pts.into_iter().filter_map(|p| page.view_local_to_paper(parent_key, p)).map(point).collect();
    if screen_pts.len() >= 3 {
        painter.add(egui::Shape::convex_polygon(screen_pts.clone(), preview_section_fill(), Stroke::NONE));
        painter.add(egui::Shape::closed_line(screen_pts, Stroke::new(1.5, color)));
    }
    let Some(p_center) = page.view_local_to_paper(parent_key, center) else {
        return;
    };
    let r_mm = radius / parent_scale.max(1e-6);
    let offset = shelf_offset.unwrap_or([r_mm * 0.9, r_mm * 0.9]);
    let (start, knee, _) = detail_callout_leader(p_center, r_mm, offset);
    let dir_x = if knee[0] >= p_center[0] { 1.0 } else { -1.0 };
    let shelf_end = [knee[0] + dir_x * 9.0, knee[1]];
    let stroke = Stroke::new(1.4, color);
    painter.line_segment([point(start), point(knee)], stroke);
    painter.line_segment([point(knee), point(shelf_end)], stroke);
    let text_pos = point([knee[0].min(shelf_end[0]) + 4.5, knee[1] + 0.8]);
    painter.text(text_pos, egui::Align2::CENTER_BOTTOM, letter, egui::FontId::proportional(13.0), color);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_complex_section_path(
    page: &DrawingPage,
    parent_key: DimensionView,
    points: &[[f64; 2]],
    arrow_dir: [f64; 2],
    kind: ComplexKind,
    letter: &str,
    painter: &Painter,
    point: &impl Fn([f64; 2]) -> Pos2,
    color: Color32,
) {
    if points.is_empty() {
        return;
    }
    let paper_pts: Vec<[f64; 2]> = points.iter().filter_map(|&p| page.view_local_to_paper(parent_key, p)).collect();
    if paper_pts.is_empty() {
        return;
    }
    let thick = Stroke::new(2.4, color);
    let thin = Stroke::new(1.4, color);
    let screen_pts: Vec<Pos2> = paper_pts.iter().copied().map(point).collect();

    if kind == ComplexKind::Stepped {
        // Draw each cutting pair as a thick segment, and thin connectors between pairs.
        for i in 0..screen_pts.len().saturating_sub(1) {
            if i % 2 == 0 {
                painter.line_segment([screen_pts[i], screen_pts[i + 1]], thick);
            } else {
                painter.line_segment([screen_pts[i], screen_pts[i + 1]], thin);
            }
        }
    } else if screen_pts.len() >= 2 {
        painter.add(egui::Shape::line(screen_pts.clone(), thick));
    }

    for &sp in &screen_pts {
        painter.circle_filled(sp, 3.0, color);
    }

    if paper_pts.len() >= 2
        && let Some(a) = unit_2d(arrow_dir)
    {
        let perp = [-a[1], a[0]];
        let n = paper_pts.len();
        for &(tip, out_dir) in &[
            (paper_pts[0], unit_2d([paper_pts[0][0] - paper_pts[1][0], paper_pts[0][1] - paper_pts[1][1]]).unwrap_or([-1.0, 0.0])),
            (paper_pts[n - 1], unit_2d([paper_pts[n - 1][0] - paper_pts[n - 2][0], paper_pts[n - 1][1] - paper_pts[n - 2][1]]).unwrap_or([1.0, 0.0])),
        ] {
            let s_inner = [tip[0] + out_dir[0] * 2.0, tip[1] + out_dir[1] * 2.0];
            let s_outer = [s_inner[0] + out_dir[0] * 8.0, s_inner[1] + out_dir[1] * 8.0];
            painter.line_segment([point(s_inner), point(s_outer)], thick);
            let tail = [s_outer[0] - a[0] * 6.0, s_outer[1] - a[1] * 6.0];
            let base = [s_outer[0] - a[0] * 2.0, s_outer[1] - a[1] * 2.0];
            painter.line_segment([point(tail), point(base)], thin);
            let head = vec![
                point(s_outer),
                point([base[0] + perp[0] * 1.2, base[1] + perp[1] * 1.2]),
                point([base[0] - perp[0] * 1.2, base[1] - perp[1] * 1.2]),
            ];
            painter.add(egui::Shape::convex_polygon(head, color, Stroke::NONE));
            let text_pos = point([tail[0] - a[0] * 2.5, tail[1] - a[1] * 2.5]);
            painter.text(text_pos, egui::Align2::CENTER_CENTER, letter, egui::FontId::proportional(13.0), color);
        }
    }
}

fn paint_complex_kind(painter: &Painter, c: Pos2, kind: ComplexKind, col: Color32) {
    let s = icons::scale(painter.ctx());
    let stroke = Stroke::new(1.6 * s, col);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    match kind {
        ComplexKind::Stepped => {
            painter.add(egui::Shape::line(vec![at(-6.0, -3.0), at(-1.0, -3.0), at(-1.0, 3.0), at(6.0, 3.0)], stroke));
        }
        ComplexKind::Broken => {
            painter.add(egui::Shape::line(vec![at(-6.0, 0.0), at(0.0, 0.0), at(5.5, -4.5)], stroke));
        }
        ComplexKind::Planar => {
            painter.line_segment([at(-6.0, 4.0), at(6.0, -4.0)], stroke);
        }
    }
}

fn paint_flip_arrows(painter: &Painter, c: Pos2, col: Color32) {
    let s = icons::scale(painter.ctx());
    let stroke = Stroke::new(1.5 * s, col);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    painter.line_segment([at(0.0, -5.0), at(0.0, 5.0)], stroke);
    painter.add(egui::Shape::convex_polygon(vec![at(0.0, -6.5), at(-2.5, -3.5), at(2.5, -3.5)], col, Stroke::NONE));
    painter.add(egui::Shape::convex_polygon(vec![at(0.0, 6.5), at(-2.5, 3.5), at(2.5, 3.5)], col, Stroke::NONE));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use egui::{Event, Key, Modifiers, PointerButton, Rect};
    use egui_kittest::kittest::Queryable;
    use mcadr_model::drawing::{DrawingDocument, DrawingPreview, VIEWS_KEY};

    use crate::drawing::{OpenModels, Standalone};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("mcadr-view-tools-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn flange_drawing(dir: &Path, name: &str, views: serde_json::Value) -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings");
        std::fs::copy(root.join("flange-drill.json"), dir.join("flange-drill.json")).unwrap();
        let doc = serde_json::json!({
            "format": "mcadr-drawing/1",
            "source": "flange-drill.json",
            "sheets": [{
                "name": "sheet",
                "op": "drawing_sheet",
                "inputs": ["drill"],
                "standard": "ESKD",
                "format": "A4",
                "orientation": "landscape",
                "metadata": { VIEWS_KEY: views }
            }]
        });
        let path = dir.join(format!("{name}.drawing.json"));
        std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
        path
    }

    fn drawing_harness(path: PathBuf) -> egui_kittest::Harness<'static, Standalone> {
        let mut drawing = Standalone::open(path, egui::Context::default(), OpenModels::default());
        drawing.wait_preview();
        assert!(drawing.error_text().is_none(), "{:?}", drawing.error_text());
        let lang = I18n::of("en");
        let mut h = egui_kittest::Harness::builder().with_size([1360., 960.]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                drawing.show_with_sections(ui, &BTreeMap::new(), &lang, |_| None, OpenModels::default);
            },
            drawing,
        );
        h.run();
        h
    }

    fn paper_rect(h: &egui_kittest::Harness<'_, Standalone>, index: usize) -> Rect {
        let mut papers: Vec<Rect> = h
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) if crate::drawing::is_paper_rect(rect) && rect.rect.width() > 100.0 => Some(rect.rect),
                _ => None,
            })
            .collect();
        papers.sort_by(|a, b| a.left().total_cmp(&b.left()));
        papers.get(index).copied().unwrap_or_else(|| panic!("sheet paper {index} was not drawn"))
    }

    fn screen_on(h: &egui_kittest::Harness<'_, Standalone>, index: usize, size: [f64; 2], [x, y]: [f64; 2]) -> Pos2 {
        let paper = paper_rect(h, index);
        egui::pos2(paper.left() + (x / size[0]) as f32 * paper.width(), paper.bottom() - (y / size[1]) as f32 * paper.height())
    }

    fn click_at(h: &mut egui_kittest::Harness<'_, Standalone>, pos: Pos2) {
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE });
            h.step();
        }
        h.run();
    }

    fn hover_at(h: &mut egui_kittest::Harness<'_, Standalone>, pos: Pos2) {
        h.hover_at(pos);
        h.run();
    }

    fn drag_between(h: &mut egui_kittest::Harness<'_, Standalone>, from: Pos2, to: Pos2) {
        h.hover_at(from);
        h.run();
        h.event(Event::PointerButton { pos: from, pressed: true, button: PointerButton::Primary, modifiers: Modifiers::NONE });
        h.step();
        let mid = egui::pos2(f32::midpoint(from.x, to.x), f32::midpoint(from.y, to.y));
        h.event(Event::PointerMoved(mid));
        h.step();
        h.event(Event::PointerMoved(to));
        h.step();
        h.event(Event::PointerButton { pos: to, pressed: false, button: PointerButton::Primary, modifiers: Modifiers::NONE });
        h.step();
        h.run();
    }

    fn wait_ready(h: &mut egui_kittest::Harness<'_, Standalone>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            h.step();
            if h.state().preview_ready() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "preview did not finish");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run();
    }

    fn color_shapes_count(h: &egui_kittest::Harness<'_, Standalone>, color: Color32) -> usize {
        fn count(shape: &egui::Shape, color: Color32) -> usize {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().map(|s| count(s, color)).sum(),
                egui::Shape::LineSegment { stroke, .. } if stroke.color == color => 1,
                egui::Shape::Path(path) => {
                    let stroke_match = matches!(&path.stroke.color, egui::epaint::ColorMode::Solid(c) if *c == color);
                    let fill_match = path.fill == color;
                    usize::from(stroke_match || fill_match)
                }
                egui::Shape::Rect(rect) => usize::from(rect.stroke.color == color || rect.fill == color),
                _ => 0,
            }
        }
        h.output().shapes.iter().map(|clipped| count(&clipped.shape, color)).sum()
    }

    fn screen_texts(h: &egui_kittest::Harness<'_, Standalone>) -> Vec<String> {
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &h.output().shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    fn assert_page_clean(page: &DrawingPage) {
        assert!(page.lost_supports.is_empty(), "unexpected lost_supports on `{}`: {:?}", page.name, page.lost_supports);
    }

    fn assert_no_render_errors(h: &egui_kittest::Harness<'_, Standalone>) {
        assert!(h.state().error_text().is_none(), "unexpected error: {:?}", h.state().error_text());
        for page in h.state().pages() {
            assert_page_clean(page);
        }
    }

    fn reopen_rendered_page(path: &Path) -> DrawingPage {
        let doc = DrawingDocument::open(path).unwrap();
        let rendered = DrawingPreview::default().render(&doc).unwrap();
        assert!(rendered.unavailable.is_empty(), "unavailable views after reopen: {:?}", rendered.unavailable);
        let page = rendered.pages.into_iter().next().expect("reopened drawing has no pages");
        assert_page_clean(&page);
        page
    }

    fn bottom_edge_mid(page: &DrawingPage, key: DimensionView) -> [f64; 2] {
        let parent = page.views.iter().find(|v| v.key() == key).unwrap();
        let mut best: Option<(f64, [f64; 2])> = None;
        page.for_each_view_segment(parent, |[p0, p1]| {
            if (p1[1] - p0[1]).abs() < 0.5 && (p1[0] - p0[0]).abs() > 0.5 {
                let y = f64::midpoint(p0[1], p1[1]);
                if best.is_none_or(|(best_y, _)| y < best_y) {
                    best = Some((y, [f64::midpoint(p0[0], p1[0]), y]));
                }
            }
        });
        best.expect("expected horizontal bottom edge on parent view").1
    }

    fn view_center_paper(page: &DrawingPage, key: DimensionView) -> [f64; 2] {
        let view = page.views.iter().find(|v| v.key() == key).expect("view missing on page");
        if let Some(c) = page.view_center(view) {
            return c;
        }
        if let Some((lo, hi)) = page.view_local_bounds(key)
            && let Some(c) = page.view_local_to_paper(key, [f64::midpoint(lo[0], hi[0]), f64::midpoint(lo[1], hi[1])])
        {
            return c;
        }
        [view.origin[0] + 10.0, view.origin[1] + 10.0]
    }

    fn select_view_by_click(h: &mut egui_kittest::Harness<'_, Standalone>, key: DimensionView) {
        let page = &h.state().pages()[0];
        let size = page.sheet.size_mm;
        let center = view_center_paper(page, key);
        let pos = screen_on(h, 0, size, center);
        click_at(h, pos);
        assert_eq!(h.state().selection(), Some((0, key)), "failed to select view {key:?}");
    }

    fn click_tile(h: &mut egui_kittest::Harness<'_, Standalone>, label: &str) {
        h.get_by_label(label).click();
        h.run();
    }

    fn export_pdf_bytes_with_threads(path: &Path, threads: usize) -> Vec<u8> {
        let pdf_path = path.with_extension(format!("t{threads}.pdf"));
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        pool.install(|| {
            mcadr_model::drawing::write_pdf_files([path], None, None, &pdf_path, Default::default()).unwrap();
        });
        let bytes = std::fs::read(&pdf_path).unwrap();
        let _ = std::fs::remove_file(&pdf_path);
        bytes
    }

    #[test]
    fn view_tools_toolbar_tiles_and_esc_cancel() {
        let dir = TempDir::new("toolbar-esc");
        let path = flange_drawing(
            dir.path(),
            "toolbar",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [60.0, 120.0], "scale": 2.0}
            ]),
        );
        let mut h = drawing_harness(path);
        select_view_by_click(&mut h, DimensionView::Instance(1));

        let tools = [
            ("Auxiliary view", ViewToolKind::Auxiliary),
            ("Local view", ViewToolKind::Local),
            ("Detail view", ViewToolKind::Detail),
            ("Crop view", ViewToolKind::Crop),
            ("Part break", ViewToolKind::PartBreak),
            ("Local section", ViewToolKind::LocalSection),
            ("Complex section", ViewToolKind::ComplexSection),
            ("Flat pattern view", ViewToolKind::Flat),
        ];
        for (label, kind) in tools {
            assert!(h.query_by_label(label).is_some(), "missing toolbar tile `{label}`");
            click_tile(&mut h, label);
            assert!(h.state().command_active(), "tool `{label}` should activate command");
            assert!(h.state().view_tool_active(kind), "expected active kind {kind:?}");
            h.key_press(Key::Escape);
            h.run();
            assert!(!h.state().command_active(), "Esc should cancel `{label}`");
            assert!(!h.state().can_undo(), "cancelling `{label}` must not modify document");
            assert!(!h.state().is_modified(), "cancelling `{label}` must not mark document modified");
        }
    }

    #[test]
    fn crop_tool_preview_apply_edit_undo_redo_save_remove() {
        let dir = TempDir::new("crop");
        let path = flange_drawing(
            dir.path(),
            "crop",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [70.0, 110.0], "scale": 2.0}
            ]),
        );
        let mut h = drawing_harness(path.clone());
        let root_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, root_key);
        click_tile(&mut h, "Crop view");

        let page = &h.state().pages()[0];
        let size = page.sheet.size_mm;
        let center = view_center_paper(page, root_key);
        let center_screen = screen_on(&h, 0, size, center);
        hover_at(&mut h, center_screen);
        assert!(color_shapes_count(&h, SELECTED) > 0, "crop preview should draw on canvas");
        assert!(color_shapes_count(&h, preview_cut_fill()) > 0, "crop preview should draw removed region fill");

        if let Some(ViewTool::Crop(tool)) = h.state_mut().view.view_tool.as_mut() {
            tool.side = CropSide::Right;
            tool.style = BreakLineStyle::Wavy;
            tool.tilt_deg = 12.0;
        }
        h.run();
        click_tile(&mut h, "Apply");
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::Crop), "crop tool should close after apply");

        let crop1 = h.state().pages()[0].views[0].crop.clone().expect("crop should be set");
        assert_eq!(crop1.side, CropSide::Right);
        assert_eq!(crop1.style, BreakLineStyle::Wavy);
        assert!((crop1.tilt_deg - 12.0).abs() < 1e-6);

        // Edit to Zigzag (re-open Crop tool since Apply closed it).
        click_tile(&mut h, "Crop view");
        click_tile(&mut h, "Zigzag");
        click_tile(&mut h, "Apply");
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::Crop), "crop tool should close after apply");
        assert_eq!(h.state().pages()[0].views[0].crop.as_ref().unwrap().style, BreakLineStyle::Zigzag);

        // Undo reverts to Wavy; Redo restores Zigzag.
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views[0].crop.as_ref().unwrap().style, BreakLineStyle::Wavy);
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views[0].crop.as_ref().unwrap().style, BreakLineStyle::Zigzag);

        // Save & reopen persists crop.
        h.state_mut().save().unwrap();
        let reopened = reopen_rendered_page(&path);
        let saved_crop = reopened.views[0].crop.as_ref().expect("reopened view missing crop");
        assert_eq!(saved_crop.side, CropSide::Right);
        assert_eq!(saved_crop.style, BreakLineStyle::Zigzag);
        assert!((saved_crop.tilt_deg - 12.0).abs() < 1e-6);

        // Remove crop clears it (re-select root view and re-open Crop after undo/redo cleared selection).
        select_view_by_click(&mut h, root_key);
        click_tile(&mut h, "Crop view");
        click_tile(&mut h, "Remove");
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(h.state().pages()[0].views[0].crop.is_none(), "crop should be removed");
    }

    #[test]
    fn part_break_tool_apply_restore_undo_save_and_impact_warning() {
        let dir = TempDir::new("part-break");
        let path = flange_drawing(
            dir.path(),
            "part-break",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [80.0, 110.0], "scale": 1.0}
            ]),
        );
        let mut h = drawing_harness(path.clone());
        let root_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, root_key);
        click_tile(&mut h, "Part break");

        let (lo, hi) = h.state().pages()[0].view_local_bounds(root_key).expect("top view bounds");
        let mid_x = f64::midpoint(lo[0], hi[0]);
        let start = mid_x - 28.0;
        let end = mid_x + 28.0;
        if let Some(ViewTool::PartBreak(tool)) = h.state_mut().view.view_tool.as_mut() {
            tool.axis = BreakAxis::Horizontal;
            tool.start = start;
            tool.end = end;
            tool.style = Some(PartBreakStyle::Zigzag);
        }
        h.run();

        // Check part_break_impact warning renders in the UI when holes are hidden/cut.
        let impact = h.state().pages()[0]
            .part_break_impact(
                root_key,
                &[PartBreak { axis: BreakAxis::Horizontal, start, end, gap_mm: None, style: Some(PartBreakStyle::Zigzag), tilt_deg: 0.0 }],
            )
            .expect("part_break_impact should be available");
        assert!(!impact.hidden_holes.is_empty() || !impact.partial_holes.is_empty(), "expected flange top view break [{start}..{end}] to hit holes");
        let texts = screen_texts(&h);
        let has_impact_warning = texts.iter().any(|t| t.contains("Hidden holes:") || t.contains("Partially cut holes:"));
        assert!(has_impact_warning, "expected part_break_impact warning in UI texts, got: {texts:?}");

        // Apply break.
        click_tile(&mut h, "Apply");
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::PartBreak), "part break tool should close after apply");
        assert_eq!(h.state().pages()[0].views[0].breaks.len(), 1);
        assert_eq!(h.state().pages()[0].views[0].breaks[0].style, Some(PartBreakStyle::Zigzag));

        // Restore full length clears breaks (re-open Part break tool since Apply closed it); Undo restores the break.
        click_tile(&mut h, "Part break");
        h.get_by_label("Restore full length").click();
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::PartBreak), "part break tool should close after restoring full length");
        assert!(h.state().pages()[0].views[0].breaks.is_empty());

        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views[0].breaks.len(), 1);

        // Save & reopen preserves breaks.
        h.state_mut().save().unwrap();
        let reopened = reopen_rendered_page(&path);
        assert_eq!(reopened.views[0].breaks.len(), 1);
        assert_eq!(reopened.views[0].breaks[0].style, Some(PartBreakStyle::Zigzag));
    }

    #[test]
    fn local_section_tool_click_points_apply_undo_redo_save() {
        let dir = TempDir::new("local-section");
        let path = flange_drawing(
            dir.path(),
            "local-section",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [80.0, 110.0], "scale": 1.0}
            ]),
        );
        let mut h = drawing_harness(path.clone());
        let root_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, root_key);
        click_tile(&mut h, "Local section");

        let page = &h.state().pages()[0];
        let size = page.sheet.size_mm;
        let (lo, hi) = page.view_local_bounds(root_key).unwrap();
        let cx = f64::midpoint(lo[0], hi[0]);
        let cy = f64::midpoint(lo[1], hi[1]);
        let dx = (hi[0] - lo[0]) * 0.2;
        let dy = (hi[1] - lo[1]) * 0.2;
        let poly_local = [[cx - dx, cy - dy], [cx + dx, cy - dy], [cx + dx, cy + dy], [cx - dx, cy + dy]];
        let poly_screen: Vec<Pos2> = poly_local.iter().map(|&p| screen_on(&h, 0, size, page.view_local_to_paper(root_key, p).unwrap())).collect();
        for pt in poly_screen {
            click_at(&mut h, pt);
        }
        assert!(color_shapes_count(&h, preview_section_fill()) > 0, "local section polygon preview should render");

        if let Some(ViewTool::LocalSection(tool)) = h.state_mut().view.view_tool.as_mut() {
            tool.depth_is_ref = false;
            tool.depth_offset = 5.0;
        }
        h.run();
        click_tile(&mut h, "Apply");
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::LocalSection), "local section tool should close after apply");

        let ls = &h.state().pages()[0].views[0].local_sections;
        assert_eq!(ls.len(), 1);
        assert_eq!(ls[0].boundary.len(), 4);
        assert_eq!(ls[0].depth, LocalSectionDepth::Offset { value: 5.0 });

        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert!(h.state().pages()[0].views[0].local_sections.is_empty());
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views[0].local_sections.len(), 1);

        h.state_mut().save().unwrap();
        let reopened = reopen_rendered_page(&path);
        assert_eq!(reopened.views[0].local_sections.len(), 1);
        assert_eq!(reopened.views[0].local_sections[0].depth, LocalSectionDepth::Offset { value: 5.0 });
    }

    #[test]
    fn auxiliary_view_tool_preview_place_edit_move_undo_save_delete() {
        let dir = TempDir::new("auxiliary");
        let path = flange_drawing(
            dir.path(),
            "auxiliary",
            serde_json::json!([
                {"id": 1, "direction": "top", "origin": [60.0, 120.0], "scale": 2.0}
            ]),
        );
        let mut h = drawing_harness(path.clone());
        let parent_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Auxiliary view");

        let size = h.state().pages()[0].sheet.size_mm;
        let edge_mid = bottom_edge_mid(&h.state().pages()[0], parent_key);
        let edge_screen = screen_on(&h, 0, size, edge_mid);
        hover_at(&mut h, edge_screen);
        click_at(&mut h, edge_screen);
        h.run();

        let place_paper = [edge_mid[0], 50.0];
        let place_screen = screen_on(&h, 0, size, place_paper);
        hover_at(&mut h, place_screen);
        assert!(color_shapes_count(&h, preview_section_fill()) > 0, "auxiliary preview should render on hover");

        click_at(&mut h, place_screen);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().command_active(), "placing auxiliary view should close tool");

        let aux_view = h.state().pages()[0].views.iter().find(|v| v.auxiliary.is_some()).cloned().expect("auxiliary view not added");
        let aux_key = aux_view.key();
        assert!(!aux_view.detached);
        assert_eq!(aux_view.auxiliary.as_ref().unwrap().rotation_deg, 0.0);
        assert_eq!(h.state().selection(), Some((0, aux_key)));

        // Edit via post-creation edit panel: detached=true, rotation_deg=30.0, letter="К".
        click_tile(&mut h, "Detached");
        if let Some(state) = h.state_mut().view.aux_edit.as_mut() {
            state.rotation_deg = 30.0;
            state.letter = "К".to_owned();
        }
        h.run();
        click_tile(&mut h, "Apply");
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let edited = h.state().pages()[0].views.iter().find(|v| v.key() == aux_key).unwrap().clone();
        assert!(edited.detached);
        assert!((edited.auxiliary.as_ref().unwrap().rotation_deg - 30.0).abs() < 1e-6);
        assert_eq!(edited.auxiliary.as_ref().unwrap().letter.as_deref(), Some("К"));

        // Move the detached auxiliary view on the sheet.
        let origin_before = edited.origin;
        let from = screen_on(&h, 0, size, view_center_paper(&h.state().pages()[0], aux_key));
        let to = screen_on(
            &h,
            0,
            size,
            [view_center_paper(&h.state().pages()[0], aux_key)[0] + 60.0, view_center_paper(&h.state().pages()[0], aux_key)[1] + 20.0],
        );
        drag_between(&mut h, from, to);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        let moved = h.state().pages()[0].views.iter().find(|v| v.key() == aux_key).unwrap().origin;
        assert!((moved[0] - origin_before[0]).abs() > 10.0, "auxiliary view did not move: {origin_before:?} -> {moved:?}");

        // Undo move & Redo move.
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        let undone_origin = h.state().pages()[0].views.iter().find(|v| v.key() == aux_key).unwrap().origin;
        assert!((undone_origin[0] - origin_before[0]).abs() < 1e-6);
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);

        // Save & reopen.
        h.state_mut().save().unwrap();
        let reopened = reopen_rendered_page(&path);
        let saved_aux = reopened.views.iter().find(|v| v.key() == aux_key).expect("reopened auxiliary view missing");
        assert!(saved_aux.detached);
        assert!((saved_aux.auxiliary.as_ref().unwrap().rotation_deg - 30.0).abs() < 1e-6);
        assert_eq!(saved_aux.auxiliary.as_ref().unwrap().letter.as_deref(), Some("К"));

        // Delete via edit panel & Undo restores it.
        select_view_by_click(&mut h, aux_key);
        click_tile(&mut h, "Delete");
        wait_ready(&mut h);
        assert!(h.state().pages()[0].views.iter().all(|v| v.key() != aux_key));
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert!(h.state().pages()[0].views.iter().any(|v| v.key() == aux_key));
    }

    #[test]
    fn auxiliary_view_tool_picks_inclined_edge_and_places_normal_view() {
        let dir = TempDir::new("auxiliary-edge-pick");
        let model = serde_json::json!({
            "format": "mcadr/1",
            "features": [
                {
                    "name": "profile",
                    "op": "sketch",
                    "plane": {"origin": [0, 0, 0], "x_axis": [1, 0, 0], "normal": [0, -1, 0]},
                    "sketch": {
                        "points": {
                            "a": [0, 0],
                            "b": [80, 0],
                            "c": [80, 20],
                            "d": [40, 50],
                            "e": [0, 50]
                        },
                        "lines": {
                            "bottom": {"from": "a", "to": "b"},
                            "right": {"from": "b", "to": "c"},
                            "slope": {"from": "c", "to": "d"},
                            "top": {"from": "d", "to": "e"},
                            "left": {"from": "e", "to": "a"}
                        }
                    }
                },
                {
                    "name": "bevel",
                    "op": "extrude",
                    "inputs": ["profile"],
                    "z0": 0,
                    "z1": 40
                }
            ]
        });
        std::fs::write(dir.path().join("bevel.json"), serde_json::to_string_pretty(&model).unwrap()).unwrap();
        let doc = serde_json::json!({
            "format": "mcadr-drawing/1",
            "source": "bevel.json",
            "sheets": [{
                "name": "sheet",
                "op": "drawing_sheet",
                "inputs": ["bevel"],
                "standard": "ESKD",
                "format": "A4",
                "orientation": "landscape",
                "metadata": {
                    VIEWS_KEY: [
                        {"id": 1, "direction": "front", "origin": [60.0, 60.0], "scale": 1.0}
                    ]
                }
            }]
        });
        let path = dir.path().join("bevel.drawing.json");
        std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();

        let mut h = drawing_harness(path);
        let parent_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Auxiliary view");

        let size = h.state().pages()[0].sheet.size_mm;
        let slope_mid = {
            let page = &h.state().pages()[0];
            let parent = page.views.iter().find(|v| v.key() == parent_key).unwrap();
            let mut found = None;
            page.for_each_view_segment(parent, |[p0, p1]| {
                let dx = p1[0] - p0[0];
                let dy = p1[1] - p0[1];
                if dx.abs() > 10.0 && dy.abs() > 10.0 {
                    found = Some([f64::midpoint(p0[0], p1[0]), f64::midpoint(p0[1], p1[1])]);
                }
            });
            found.expect("expected inclined 3-4-5 edge on front view")
        };

        // Step 1: click directly on the inclined edge -> picks edge, enters Step 2, does NOT add view.
        let edge_screen = screen_on(&h, 0, size, slope_mid);
        hover_at(&mut h, edge_screen);
        click_at(&mut h, edge_screen);
        h.run();
        assert_eq!(h.state().pages()[0].views.len(), 1, "edge-pick click must not immediately place a view");
        assert!(h.state().view_tool_active(ViewToolKind::Auxiliary), "tool must remain active for Step 2");

        let picked_dir = match h.state().view.view_tool.as_ref() {
            Some(ViewTool::Auxiliary(tool)) => {
                assert!(tool.picked_edge.is_some(), "expected picked_edge to be populated");
                tool.direction
            }
            other => panic!("expected AuxiliaryTool, got {other:?}"),
        };
        let ProjectionDirection::Inclined { x_axis, normal } = picked_dir else {
            panic!("expected Inclined direction for 3-4-5 edge, got {picked_dir:?}");
        };
        assert!((normal[0] - 0.6).abs() < 1e-4 && normal[1].abs() < 1e-4 && (normal[2] - 0.8).abs() < 1e-4, "unexpected inclined normal: {normal:?}");
        assert!(x_axis[0] > 0.5, "expected x_axis oriented left-to-right, got {x_axis:?}");

        // Step 2: click out along the outward normal to place the auxiliary view.
        let place_paper = [slope_mid[0] + 0.6 * 75.0, slope_mid[1] + 0.8 * 75.0];
        let place_screen = screen_on(&h, 0, size, place_paper);
        hover_at(&mut h, place_screen);
        assert!(color_shapes_count(&h, preview_section_fill()) > 0, "auxiliary preview should render in Step 2");
        click_at(&mut h, place_screen);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().command_active(), "placing auxiliary view should close tool");

        let page = &h.state().pages()[0];
        let aux = page.views.iter().find(|v| v.auxiliary.is_some()).expect("auxiliary view should be added");
        assert!(matches!(aux.direction, ProjectionDirection::Inclined { .. }), "expected Inclined direction on placed view: {:?}", aux.direction);
        assert!(aux.side.is_none(), "inclined auxiliary view must not claim an orthogonal ProjectionSide");
        let texts: Vec<&str> = page.sheet.texts.iter().map(|t| t.text.as_str()).collect();
        assert!(texts.iter().any(|t| t.contains('\u{21BA}') && t.contains('А')), "expected ESKD rotated auxiliary label А ↺, got {texts:?}");
        assert!(texts.contains(&"А"), "expected ESKD viewing arrow letter А on parent, got {texts:?}");
        assert!(
            page.strokes.iter().any(|s| matches!(s.geometry, mcadr_drawing::pdf::Geometry::Triangle { .. })),
            "expected viewing arrow head triangle on parent view"
        );
    }

    #[test]
    fn local_view_tool_place_edit_move_undo_save_delete() {
        let dir = TempDir::new("local");
        let path = flange_drawing(
            dir.path(),
            "local",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [60.0, 120.0], "scale": 2.0}
            ]),
        );
        let mut h = drawing_harness(path.clone());
        let parent_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Local view");
        click_tile(&mut h, "Wavy");
        click_tile(&mut h, "Place on sheet");

        let size = h.state().pages()[0].sheet.size_mm;
        let place_screen = screen_on(&h, 0, size, [180.0, 120.0]);
        hover_at(&mut h, place_screen);
        assert!(color_shapes_count(&h, preview_section_fill()) > 0, "local view preview should render on sheet");
        click_at(&mut h, place_screen);
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let local_view = h.state().pages()[0].views.iter().find(|v| v.local.is_some()).cloned().expect("local view not added");
        let local_key = local_view.key();
        assert_eq!(local_view.local.as_ref().unwrap().boundary, LocalBoundary::Wavy);
        assert!(local_view.detached);

        // Edit boundary to Natural and detached to false.
        click_tile(&mut h, "Natural");
        click_tile(&mut h, "Linked to parent");
        click_tile(&mut h, "Apply");
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let edited = h.state().pages()[0].views.iter().find(|v| v.key() == local_key).unwrap().clone();
        assert_eq!(edited.local.as_ref().unwrap().boundary, LocalBoundary::Natural);
        assert!(!edited.detached);

        // Move the local view on the sheet.
        let origin_before = edited.origin;
        let c = view_center_paper(&h.state().pages()[0], local_key);
        let from = screen_on(&h, 0, size, c);
        let to = screen_on(&h, 0, size, [c[0] + 25.0, c[1] - 20.0]);
        drag_between(&mut h, from, to);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        let moved = h.state().pages()[0].views.iter().find(|v| v.key() == local_key).unwrap().origin;
        assert!((moved[0] - origin_before[0]).abs() > 5.0 || (moved[1] - origin_before[1]).abs() > 5.0, "local view did not move");

        // Undo & Redo.
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        let undone = h.state().pages()[0].views.iter().find(|v| v.key() == local_key).unwrap().origin;
        assert!((undone[0] - origin_before[0]).abs() < 1e-6 && (undone[1] - origin_before[1]).abs() < 1e-6);
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);

        // Save & reopen.
        h.state_mut().save().unwrap();
        let reopened = reopen_rendered_page(&path);
        let saved_local = reopened.views.iter().find(|v| v.key() == local_key).expect("reopened local view missing");
        assert_eq!(saved_local.local.as_ref().unwrap().boundary, LocalBoundary::Natural);

        // Delete via edit panel.
        select_view_by_click(&mut h, local_key);
        click_tile(&mut h, "Delete");
        wait_ready(&mut h);
        assert!(h.state().pages()[0].views.iter().all(|v| v.key() != local_key));
    }

    #[test]
    fn detail_view_tool_two_details_same_zone_edit_move_undo_save_delete() {
        let dir = TempDir::new("detail");
        let path = flange_drawing(
            dir.path(),
            "detail",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [50.0, 120.0], "scale": 2.0}
            ]),
        );
        let mut h = drawing_harness(path.clone());
        let parent_key = DimensionView::Instance(1);
        let size = h.state().pages()[0].sheet.size_mm;

        // First detail view at scale 2:1 (0.5).
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Detail view");
        h.get_by_label("2:1").click();
        h.run();
        click_tile(&mut h, "Place on sheet");
        let (zone_center, zone_radius) = match h.state().view.view_tool.as_ref().unwrap() {
            ViewTool::Detail(t) => (t.center, t.radius),
            _ => unreachable!(),
        };
        let p1 = screen_on(&h, 0, size, [150.0, 140.0]);
        hover_at(&mut h, p1);
        assert!(color_shapes_count(&h, preview_section_fill()) > 0, "detail preview should render");
        click_at(&mut h, p1);
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let d1 = h.state().pages()[0].views.iter().find(|v| v.detail.is_some()).cloned().expect("first detail missing");
        let d1_key = d1.key();
        assert!((d1.scale - 0.5).abs() < 1e-6);

        // Second detail view on the exact same zone.
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Detail view");
        if let Some(ViewTool::Detail(t)) = h.state_mut().view.view_tool.as_mut() {
            t.center = zone_center;
            t.radius = zone_radius;
            t.scale = 0.5;
            t.step = LocalStep::Place;
        }
        h.run();
        let p2 = screen_on(&h, 0, size, [220.0, 140.0]);
        click_at(&mut h, p2);
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let details: Vec<_> = h.state().pages()[0].views.iter().filter(|v| v.detail.is_some()).cloned().collect();
        assert_eq!(details.len(), 2, "expected two detail views");
        assert_ne!(details[0].id, details[1].id, "two detail views must have distinct ids");
        let l1 = details[0].detail.as_ref().unwrap().letter.clone();
        let l2 = details[1].detail.as_ref().unwrap().letter.clone();
        assert_ne!(l1, l2, "two detail views must have distinct letters, got {l1:?} and {l2:?}");

        // Edit first detail via edit panel: scale 1:1 (via DragValue state) + as_section=true.
        select_view_by_click(&mut h, d1_key);
        if let Some(state) = h.state_mut().view.detail_edit.as_mut() {
            state.scale = 1.0;
        }
        h.run();
        click_tile(&mut h, "As section");
        click_tile(&mut h, "Apply");
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let edited = h.state().pages()[0].views.iter().find(|v| v.key() == d1_key).unwrap().clone();
        assert!((edited.scale - 1.0).abs() < 1e-6);
        assert!(edited.detail.as_ref().unwrap().as_section.is_some(), "as_section should be enabled");

        // Move first detail view.
        let origin_before = edited.origin;
        let c = view_center_paper(&h.state().pages()[0], d1_key);
        let from = screen_on(&h, 0, size, c);
        let to = screen_on(&h, 0, size, [c[0], c[1] - 40.0]);
        drag_between(&mut h, from, to);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        let moved = h.state().pages()[0].views.iter().find(|v| v.key() == d1_key).unwrap().origin;
        assert!((moved[1] - origin_before[1]).abs() > 10.0, "detail view did not move");

        // Undo & Redo.
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert!((h.state().pages()[0].views.iter().find(|v| v.key() == d1_key).unwrap().origin[1] - origin_before[1]).abs() < 1e-6);
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);

        // Save & reopen.
        h.state_mut().save().unwrap();
        let reopened = reopen_rendered_page(&path);
        assert_eq!(reopened.views.iter().filter(|v| v.detail.is_some()).count(), 2);
        let saved_d1 = reopened.views.iter().find(|v| v.key() == d1_key).unwrap();
        assert!(saved_d1.detail.as_ref().unwrap().as_section.is_some());

        // Delete first detail view.
        select_view_by_click(&mut h, d1_key);
        click_tile(&mut h, "Delete");
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.iter().filter(|v| v.detail.is_some()).count(), 1);
    }

    #[test]
    fn detail_callout_shelf_drag_and_auto_reset_with_undo_redo() {
        let dir = TempDir::new("detail-shelf");
        let path = flange_drawing(
            dir.path(),
            "detail-shelf",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [80.0, 120.0], "scale": 1.0},
                {"id": 2, "direction": "front", "parent": {"instance": 1}, "detached": true, "origin": [180.0, 150.0], "scale": 0.5,
                 "detail": {"center": [0.0, 0.0], "radius": 9.0, "letter": "А"}}
            ]),
        );
        let mut h = drawing_harness(path);
        let detail_key = DimensionView::Instance(2);
        let size = h.state().pages()[0].sheet.size_mm;

        let initial = h.state().pages()[0].views.iter().find(|v| v.key() == detail_key).unwrap().detail.clone().unwrap();
        assert_eq!(initial.shelf_offset, None);
        let callout = h.state().pages()[0].detail_callout(detail_key).cloned().expect("expected rendered detail callout");

        // Select detail view and drag its callout shelf handle into the bottom-left quadrant.
        select_view_by_click(&mut h, detail_key);
        let handle_screen = screen_on(&h, 0, size, callout.knee);
        let target_paper = [callout.center[0] - 20.0, callout.center[1] - 18.0];
        let target_screen = screen_on(&h, 0, size, target_paper);
        drag_between(&mut h, handle_screen, target_screen);
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let dragged = h.state().pages()[0]
            .views
            .iter()
            .find(|v| v.key() == detail_key)
            .unwrap()
            .detail
            .as_ref()
            .unwrap()
            .shelf_offset
            .expect("dragging shelf handle must commit explicit shelf_offset");
        assert!(dragged[0] < -10.0 && dragged[1] < -10.0, "expected bottom-left dragged offset, got {dragged:?}");
        let dragged_callout = h.state().pages()[0].detail_callout(detail_key).cloned().unwrap();
        assert!(
            dragged_callout.knee[0] < dragged_callout.center[0] && dragged_callout.knee[1] < dragged_callout.center[1],
            "expected rendered knee in bottom-left quadrant, got {dragged_callout:?}"
        );

        // Undo restores Auto (None), Redo restores the dragged offset.
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.iter().find(|v| v.key() == detail_key).unwrap().detail.as_ref().unwrap().shelf_offset, None);
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.iter().find(|v| v.key() == detail_key).unwrap().detail.as_ref().unwrap().shelf_offset, Some(dragged));

        // Clicking Auto in the panel resets shelf_offset to None with Undo support.
        select_view_by_click(&mut h, detail_key);
        h.get_by_label("Auto").click();
        h.run();
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert_eq!(h.state().pages()[0].views.iter().find(|v| v.key() == detail_key).unwrap().detail.as_ref().unwrap().shelf_offset, None);
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.iter().find(|v| v.key() == detail_key).unwrap().detail.as_ref().unwrap().shelf_offset, Some(dragged));
    }

    #[test]
    fn complex_section_tool_planar_and_stepped_edit_move_undo_save_delete() {
        let dir = TempDir::new("complex-section");
        let path = flange_drawing(
            dir.path(),
            "complex-section",
            serde_json::json!([
                {"id": 1, "direction": "top", "origin": [40.0, 100.0], "scale": 1.0}
            ]),
        );
        let mut h = drawing_harness(path.clone());
        let parent_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Complex section");
        click_tile(&mut h, "Planar");

        let page = &h.state().pages()[0];
        let size = page.sheet.size_mm;
        let (lo, hi) = page.view_local_bounds(parent_key).unwrap();
        let cy = f64::midpoint(lo[1], hi[1]);
        let pts_screen: Vec<Pos2> = [[lo[0] + 5.0, cy], [hi[0] - 5.0, cy]]
            .into_iter()
            .map(|p| screen_on(&h, 0, size, page.view_local_to_paper(parent_key, p).unwrap()))
            .collect();
        for pos in pts_screen {
            click_at(&mut h, pos);
        }
        // Planar transitions to Place after 2 clicks; place on sheet right side.
        let place_pos = screen_on(&h, 0, size, [200.0, 130.0]);
        hover_at(&mut h, place_pos);
        assert!(color_shapes_count(&h, preview_section_fill()) > 0, "complex section preview should render");
        click_at(&mut h, place_pos);
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let cs = h.state().pages()[0].views.iter().find(|v| v.complex_section.is_some()).cloned().expect("complex section not added");
        let cs_key = cs.key();
        let orig_arrow = match &cs.complex_section.as_ref().unwrap().path {
            ComplexSectionPath::Planar { arrow_dir, .. } => *arrow_dir,
            other => panic!("expected planar path, got {other:?}"),
        };

        // Edit via edit panel: flip arrows, toggle auto_unhatch_ribs off then set max_rib_thickness_mm while on.
        click_tile(&mut h, "Flip arrows");
        if let Some(state) = h.state_mut().view.complex_edit.as_mut() {
            state.max_rib_thickness_mm = 8.5;
        }
        h.run();
        click_tile(&mut h, "Apply");
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let edited = h.state().pages()[0].views.iter().find(|v| v.key() == cs_key).unwrap().clone();
        let edited_cs = edited.complex_section.as_ref().unwrap();
        let flipped_arrow = match &edited_cs.path {
            ComplexSectionPath::Planar { arrow_dir, .. } => *arrow_dir,
            other => panic!("expected planar path, got {other:?}"),
        };
        assert!((flipped_arrow[0] + orig_arrow[0]).abs() < 1e-6 && (flipped_arrow[1] + orig_arrow[1]).abs() < 1e-6);
        assert!((edited_cs.max_rib_thickness_mm - 8.5).abs() < 1e-6);

        // Toggle auto_unhatch_ribs off via UI toggle and apply.
        h.get_by_label("Auto unhatch ribs").click();
        h.run();
        click_tile(&mut h, "Apply");
        wait_ready(&mut h);
        assert!(!h.state().pages()[0].views.iter().find(|v| v.key() == cs_key).unwrap().complex_section.as_ref().unwrap().auto_unhatch_ribs);

        // Move the complex section view.
        let origin_before = h.state().pages()[0].views.iter().find(|v| v.key() == cs_key).unwrap().origin;
        let c = view_center_paper(&h.state().pages()[0], cs_key);
        let from = screen_on(&h, 0, size, c);
        let to = screen_on(&h, 0, size, [c[0], c[1] - 45.0]);
        drag_between(&mut h, from, to);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        let moved = h.state().pages()[0].views.iter().find(|v| v.key() == cs_key).unwrap().origin;
        assert!((moved[1] - origin_before[1]).abs() > 10.0, "complex section view did not move");

        // Undo & Redo.
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert!((h.state().pages()[0].views.iter().find(|v| v.key() == cs_key).unwrap().origin[1] - origin_before[1]).abs() < 1e-6);
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);

        // Also create a Stepped (4-point) complex section.
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Complex section");
        click_tile(&mut h, "Stepped");
        let page = &h.state().pages()[0];
        let step_screen: Vec<Pos2> =
            [[lo[0] + 6.0, cy - 8.0], [f64::midpoint(lo[0], hi[0]), cy - 8.0], [f64::midpoint(lo[0], hi[0]), cy + 8.0], [hi[0] - 6.0, cy + 8.0]]
                .into_iter()
                .map(|p| screen_on(&h, 0, size, page.view_local_to_paper(parent_key, p).unwrap()))
                .collect();
        for pos in step_screen {
            click_at(&mut h, pos);
        }
        click_tile(&mut h, "Place on sheet");
        let step_place = screen_on(&h, 0, size, [200.0, 50.0]);
        click_at(&mut h, step_place);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert_eq!(h.state().pages()[0].views.iter().filter(|v| v.complex_section.is_some()).count(), 2);

        // Save & reopen.
        h.state_mut().save().unwrap();
        let reopened = reopen_rendered_page(&path);
        assert_eq!(reopened.views.iter().filter(|v| v.complex_section.is_some()).count(), 2);

        // Delete the planar complex section via edit panel.
        select_view_by_click(&mut h, cs_key);
        click_tile(&mut h, "Delete");
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.iter().filter(|v| v.complex_section.is_some()).count(), 1);
    }

    #[test]
    fn view_tools_pdf_determinism_1_4_16_threads() {
        let dir = TempDir::new("pdf-determinism");
        let path = flange_drawing(
            dir.path(),
            "pdf-det",
            serde_json::json!([
                {"id": 1, "direction": "top", "origin": [45.0, 125.0], "scale": 2.0}
            ]),
        );
        let mut h = drawing_harness(path.clone());
        let parent_key = DimensionView::Instance(1);
        let size = h.state().pages()[0].sheet.size_mm;

        // 1) Add Crop on root view.
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Crop view");
        if let Some(ViewTool::Crop(tool)) = h.state_mut().view.view_tool.as_mut() {
            tool.side = CropSide::Right;
            tool.style = BreakLineStyle::Wavy;
            tool.tilt_deg = 8.0;
        }
        h.run();
        click_tile(&mut h, "Apply");
        wait_ready(&mut h);

        // 2) Add Auxiliary view interactively via bottom edge pick.
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Auxiliary view");
        let edge_mid = bottom_edge_mid(&h.state().pages()[0], parent_key);
        let edge_screen = screen_on(&h, 0, size, edge_mid);
        click_at(&mut h, edge_screen);
        h.run();
        let aux_pos = screen_on(&h, 0, size, [edge_mid[0], 50.0]);
        click_at(&mut h, aux_pos);
        wait_ready(&mut h);

        // 3) Add Local view.
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Local view");
        click_tile(&mut h, "Place on sheet");
        let local_pos = screen_on(&h, 0, size, [145.0, 130.0]);
        click_at(&mut h, local_pos);
        wait_ready(&mut h);

        // 4) Add Detail view.
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Detail view");
        click_tile(&mut h, "Place on sheet");
        let detail_pos = screen_on(&h, 0, size, [215.0, 130.0]);
        click_at(&mut h, detail_pos);
        wait_ready(&mut h);

        assert_no_render_errors(&h);
        h.state_mut().save().unwrap();
        let reopened = reopen_rendered_page(&path);
        assert!(reopened.views.iter().any(|v| v.crop.is_some()));
        assert!(reopened.views.iter().any(|v| v.auxiliary.is_some()));
        assert!(reopened.views.iter().any(|v| v.local.is_some()));
        assert!(reopened.views.iter().any(|v| v.detail.is_some()));

        let mut hashes = Vec::new();
        for threads in [1, 4, 16] {
            let bytes = export_pdf_bytes_with_threads(&path, threads);
            assert!(bytes.starts_with(b"%PDF-"), "invalid PDF on {threads} threads");
            assert!(bytes.len() > 256, "unexpectedly small PDF ({} bytes) on {threads} threads", bytes.len());
            hashes.push((threads, blake3::hash(&bytes)));
        }
        assert_eq!(hashes[0].1, hashes[1].1, "PDF hash mismatch between 1 and 4 threads");
        assert_eq!(hashes[0].1, hashes[2].1, "PDF hash mismatch between 1 and 16 threads");
    }

    #[test]
    fn flat_tool_place_undo_redo_and_remove_on_empty_sheet() {
        let dir = TempDir::new("flat-tool");
        let model_path = dir.path().join("sheet.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_line_cut.json");
        std::fs::copy(&fixture, &model_path).unwrap();
        let doc_json = serde_json::json!({
            "format": "mcadr-drawing/1",
            "sheets": [{
                "op": "drawing_sheet",
                "name": "sheet1",
                "standard": "ESKD",
                "format": "A3",
                "orientation": "landscape"
            }]
        });
        let drawing_path = dir.path().join("flat.drawing.json");
        std::fs::write(&drawing_path, serde_json::to_string_pretty(&doc_json).unwrap()).unwrap();

        let mut drawing = Standalone::open(drawing_path, egui::Context::default(), OpenModels::default());
        drawing.wait_preview();
        assert!(drawing.error_text().is_none(), "{:?}", drawing.error_text());
        assert!(drawing.flat_tool_ready(), "flat tool should be ready even on an empty sheet");
        let lang = I18n::of("en");
        let pick_model = model_path.clone();
        let mut h = egui_kittest::Harness::builder().with_size([1360., 960.]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                let pick = pick_model.clone();
                drawing.show_with_sections(ui, &BTreeMap::new(), &lang, move |_| Some(pick.clone()), OpenModels::default);
            },
            drawing,
        );
        h.run();

        click_tile(&mut h, "Flat pattern view");
        assert!(h.state().view_tool_active(ViewToolKind::Flat));
        h.get_by_label("Choose model file…").click();
        h.run();
        h.get_by_label("Place on sheet").click();
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(h.state().pages()[0].unfold.is_some(), "flat pattern should be placed on sheet");
        assert!(!h.state().view_tool_active(ViewToolKind::Flat), "tool should close after placing");

        // Undo removes the flat pattern in 1 step.
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert!(h.state().pages()[0].unfold.is_none(), "undo should remove flat pattern");

        // Redo restores the flat pattern in 1 step.
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);
        assert!(h.state().pages()[0].unfold.is_some(), "redo should restore flat pattern");

        // Opening the tool again allows removing the flat pattern in 1 step.
        click_tile(&mut h, "Flat pattern view");
        h.get_by_label("Remove flat pattern").click();
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(h.state().pages()[0].unfold.is_none(), "remove button should clear flat pattern");
    }

    #[test]
    fn view_arrow_and_label_drag_and_note_edit_with_undo_redo() {
        let dir = TempDir::new("view-callout-drag");
        let path = flange_drawing(
            dir.path(),
            "callout-drag",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [80.0, 120.0], "scale": 1.0},
                {"id": 2, "direction": "top", "parent": {"instance": 1}, "detached": true, "origin": [180.0, 140.0], "scale": 1.0,
                 "auxiliary": {"letter": "А", "rotation_deg": 15.0}}
            ]),
        );
        let mut h = drawing_harness(path);
        let aux_key = DimensionView::Instance(2);
        let size = h.state().pages()[0].sheet.size_mm;

        let initial_arrow = h.state().pages()[0].view_arrow(aux_key).cloned().expect("expected arrow mark for auxiliary view");
        let initial_label = h.state().pages()[0].view_label(aux_key).cloned().expect("expected label mark for auxiliary view");

        // Select auxiliary view and drag its viewing arrow handle.
        select_view_by_click(&mut h, aux_key);
        let arrow_start = screen_on(&h, 0, size, initial_arrow.tail);
        let arrow_end = screen_on(&h, 0, size, [initial_arrow.tail[0] + 10.0, initial_arrow.tail[1] - 8.0]);
        drag_between(&mut h, arrow_start, arrow_end);
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let moved_arrow = h.state().pages()[0].view_arrow(aux_key).cloned().unwrap();
        let arrow_offset = h.state().pages()[0]
            .views
            .iter()
            .find(|v| v.key() == aux_key)
            .unwrap()
            .arrow_offset
            .expect("dragging arrow handle must commit arrow_offset");
        assert!(arrow_offset[0] > 5.0 && arrow_offset[1] < -4.0, "unexpected arrow offset {arrow_offset:?}");
        assert!(moved_arrow.tail[0] > initial_arrow.tail[0] + 5.0);

        // Drag its label handle/rect and verify arrow_offset is preserved.
        select_view_by_click(&mut h, aux_key);
        let label_center_mm = [initial_label.anchor[0] + initial_label.width_mm * 0.5, initial_label.anchor[1] + initial_label.height_mm * 0.5];
        let label_start = screen_on(&h, 0, size, label_center_mm);
        let label_end = screen_on(&h, 0, size, [label_center_mm[0] + 12.0, label_center_mm[1] + 6.0]);
        drag_between(&mut h, label_start, label_end);
        wait_ready(&mut h);
        assert_no_render_errors(&h);

        let after_label_drag = h.state().pages()[0].views.iter().find(|v| v.key() == aux_key).unwrap().clone();
        assert_eq!(after_label_drag.arrow_offset, Some(arrow_offset), "label drag must preserve arrow_offset");
        let label_offset = after_label_drag.label_offset.expect("dragging label must commit label_offset");
        assert!(label_offset[0] > 6.0 && label_offset[1] > 3.0, "unexpected label offset {label_offset:?}");

        // Set label_note via ToolCommit::SetViewCallout (preserving offsets) and check undo/redo.
        h.state_mut().apply_view_tool_commit(ToolCommit::SetViewCallout {
            sheet: 0,
            view: aux_key,
            label_note: Some("2 места".into()),
            label_offset: Some(label_offset),
            arrow_offset: Some(arrow_offset),
        });
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert_eq!(h.state().pages()[0].view_label(aux_key).unwrap().text, "А \u{21BA} 2 места");

        // Undo clears label_note, Redo restores it.
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.iter().find(|v| v.key() == aux_key).unwrap().label_note, None);
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].views.iter().find(|v| v.key() == aux_key).unwrap().label_note.as_deref(), Some("2 места"));

        // Reset positions button clears both offsets while preserving label_note.
        select_view_by_click(&mut h, aux_key);
        h.get_by_label("Reset positions").click();
        h.run();
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        let reset_view = h.state().pages()[0].views.iter().find(|v| v.key() == aux_key).unwrap();
        assert_eq!(reset_view.label_offset, None);
        assert_eq!(reset_view.arrow_offset, None);
        assert_eq!(reset_view.label_note.as_deref(), Some("2 места"));

        // Undo restores the moved offsets.
        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        let undone_view = h.state().pages()[0].views.iter().find(|v| v.key() == aux_key).unwrap();
        assert_eq!(undone_view.label_offset, Some(label_offset));
        assert_eq!(undone_view.arrow_offset, Some(arrow_offset));
    }

    fn tree_and_canvas_harness(path: PathBuf, lang: I18n) -> egui_kittest::Harness<'static, Standalone> {
        let mut drawing = Standalone::open(path, egui::Context::default(), OpenModels::default());
        drawing.wait_preview();
        assert!(drawing.error_text().is_none(), "{:?}", drawing.error_text());
        let mut h = egui_kittest::Harness::builder().with_size([1360., 960.]).build_ui_state(
            move |ui, drawing: &mut Standalone| {
                let total = ui.available_size();
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(340.0, total.y.max(1.0)), egui::Layout::top_down(egui::Align::Min), |ui| {
                        drawing.show_tree(ui, &lang);
                    });
                    ui.allocate_ui_with_layout(
                        egui::vec2((total.x - 340.0).max(1.0), total.y.max(1.0)),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            drawing.show(ui, &BTreeMap::new(), &lang, OpenModels::default);
                        },
                    );
                });
            },
            drawing,
        );
        h.run();
        h
    }

    fn add_horizontal_dimension(drawing: &mut Standalone, view_key: DimensionView) {
        let page = &drawing.pages()[0];
        let targets: Vec<_> = page.dimension_views[&view_key].targets(mcadr_drawing::dimension::LinearDirection::Horizontal).collect();
        let (a_id, a_kind, a_points) = targets.iter().min_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0])).unwrap();
        let (b_id, b_kind, b_points) = targets.iter().max_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0])).unwrap();
        let mid_x = f64::midpoint(a_points[0][0], b_points[0][0]);
        let min_y = a_points[0][1].min(b_points[0][1]);
        let dim = serde_json::from_value(serde_json::json!({
            "view": view_key,
            "direction": "horizontal",
            "placement": [mid_x, min_y - 18.0],
            "anchors": [
                { "id": format!("{a_id:?}"), "kind": a_kind },
                { "id": format!("{b_id:?}"), "kind": b_kind }
            ]
        }))
        .unwrap();
        let sheet_name = page.name.clone();
        drawing.add_dimension(&sheet_name, dim).unwrap();
    }

    #[test]
    fn tree_shows_specialized_view_labels_callout_subrows_and_clickable_dimensions() {
        let dir = TempDir::new("rich-tree");
        let path = flange_drawing(
            dir.path(),
            "rich-tree",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [80.0, 120.0], "scale": 1.0},
                {"id": 2, "direction": "top", "parent": {"instance": 1}, "detached": true, "origin": [180.0, 140.0], "scale": 1.0,
                 "auxiliary": {"letter": "А", "rotation_deg": 15.0}, "label_note": "справочно"},
                {"id": 3, "direction": "front", "parent": {"instance": 1}, "origin": [220.0, 70.0], "scale": 0.5,
                 "detail": {"center": [0.0, 0.0], "radius": 8.0, "letter": "Б"}}
            ]),
        );
        let mut h = tree_and_canvas_harness(path, I18n::of("ru"));
        add_horizontal_dimension(h.state_mut(), DimensionView::Instance(1));
        wait_ready(&mut h);
        h.run();

        assert!(h.query_by_label_contains("Доп. вид А \u{21BA} справочно").is_some());
        assert!(h.query_by_label_contains("Выносной Б (2:1)").is_some());
        assert!(h.query_by_label("А \u{21BA} справочно").is_some(), "expected view callout sub-row for auxiliary view");
        assert!(h.query_by_label("Б (2:1)").is_some(), "expected view callout sub-row for detail view");
        let dim_mark = h.state().pages()[0].dimension_label(0).unwrap();
        assert!(h.query_by_label_contains(&dim_mark.text).is_some(), "expected clickable dimension row with rendered text {:?}", dim_mark.text);
        // Clicking the view callout sub-row selects the view and highlights its label.
        h.get_by_label("А \u{21BA} справочно").click();
        h.run();
        assert_eq!(h.state().selection(), Some((0, DimensionView::Instance(2))));
        assert_eq!(h.state().view.highlighted_view_label(), Some((0, DimensionView::Instance(2))));
    }

    #[test]
    fn clicking_dimension_in_tree_selects_and_pans_offscreen_dimension_into_view() {
        let dir = TempDir::new("tree-pan");
        let path = flange_drawing(
            dir.path(),
            "tree-pan",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [80.0, 120.0], "scale": 1.0}
            ]),
        );
        let mut h = tree_and_canvas_harness(path, I18n::of("en"));
        add_horizontal_dimension(h.state_mut(), DimensionView::Instance(1));
        wait_ready(&mut h);
        h.run();

        let paper = paper_rect(&h, 0);
        let size = h.state().pages()[0].sheet.size_mm;
        let dim_center_mm = h.state().pages()[0].dimension_label(0).unwrap().center;
        let dim_text = h.state().pages()[0].dimension_label(0).unwrap().text.clone();
        // Zoom in and pan far away so the dimension is off-screen.
        let canvas_rect = Rect::from_min_max(egui::pos2(340.0, 0.0), egui::pos2(1360.0, 960.0));
        let scale_before = h.state().view.canvas.scale;
        h.state_mut().view.canvas.scale = scale_before * 4.0;
        h.state_mut().view.canvas.center_on([500.0, 500.0]);
        h.run();
        let before_screen = h.state().view.canvas.screen(canvas_rect, dim_center_mm);
        assert!(!canvas_rect.contains(before_screen), "precondition: dimension should start off-screen: {before_screen:?}");

        h.get_by_label_contains(&dim_text).click();
        h.run();
        assert_eq!(h.state().view.selected_dimension(), Some((0, 0)));
        assert_eq!(h.state().selection(), None);
        let after_screen = h.state().view.canvas.screen(canvas_rect, dim_center_mm);
        assert!(canvas_rect.shrink(20.0).contains(after_screen), "dimension should pan into view: {after_screen:?}");
        let _ = (paper, size);
    }

    #[test]
    fn double_click_view_and_dimension_labels_edit_note_with_undo_redo_and_pdf() {
        let dir = TempDir::new("inline-note-edit");
        let path = flange_drawing(
            dir.path(),
            "inline-note-edit",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [80.0, 120.0], "scale": 1.0},
                {"id": 2, "direction": "top", "parent": {"instance": 1}, "detached": true, "origin": [180.0, 140.0], "scale": 1.0,
                 "auxiliary": {"letter": "А", "rotation_deg": 15.0}}
            ]),
        );
        let mut h = tree_and_canvas_harness(path, I18n::of("en"));
        add_horizontal_dimension(h.state_mut(), DimensionView::Instance(1));
        wait_ready(&mut h);
        h.run();

        let aux_key = DimensionView::Instance(2);
        let size = h.state().pages()[0].sheet.size_mm;
        let label = h.state().pages()[0].view_label(aux_key).cloned().unwrap();
        let label_pos = screen_on(&h, 0, size, [label.anchor[0] + label.width_mm * 0.5, label.anchor[1] + label.height_mm * 0.5]);

        let dbl_click = |h: &mut egui_kittest::Harness<'_, Standalone>, pos: Pos2| {
            h.input_mut().events.push(egui::Event::PointerMoved(pos));
            for _ in 0..2 {
                h.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                });
                h.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            h.run();
        };

        // 1. Double-click the auxiliary view label on canvas -> type "2 места" + Enter.
        dbl_click(&mut h, label_pos);
        assert!(h.state().view.inline_note_edit.is_some(), "double-click on view label should open inline editor");
        h.input_mut().events.push(egui::Event::Text("2 места".into()));
        h.run();
        h.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
        wait_ready(&mut h);
        h.run();

        assert_eq!(h.state().pages()[0].view_label(aux_key).unwrap().text, "А \u{21BA} 2 места");
        let pdf_view = {
            let preview = &h.state().loaded.as_ref().unwrap().as_ref().unwrap().preview;
            mcadr_drawing::pdf::export(
                &[mcadr_drawing::pdf::Page { sheet: &preview.pages[0].sheet, strokes: &preview.pages[0].strokes }],
                &preview.fonts,
            )
            .unwrap()
        };
        assert!(pdf_view.starts_with(b"%PDF-"));

        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].view_label(aux_key).unwrap().text, "А \u{21BA}");
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].view_label(aux_key).unwrap().text, "А \u{21BA} 2 места");

        // 2. Double-click the dimension label on canvas -> type "2 места" + Enter.
        let dim_mark = h.state().pages()[0].dimension_label(0).cloned().unwrap();
        let dim_pos = screen_on(&h, 0, size, dim_mark.center);
        let base_dim_text = dim_mark.text.clone();
        dbl_click(&mut h, dim_pos);
        assert!(h.state().view.dimension_editor_open(), "double-click on dimension label should open the inline 2-row editor");
        h.input_mut().events.push(egui::Event::Text("2 места".into()));
        h.run();
        h.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
        wait_ready(&mut h);
        h.run();

        let updated_dim = h.state().pages()[0].annotations()[0].clone();
        assert_eq!(updated_dim.note(), Some("2 места"));
        let updated_dim_text = h.state().pages()[0].dimension_label(0).unwrap().text.clone();
        assert!(
            updated_dim_text.contains("2 места"),
            "expected rendered dimension text to contain note: base={base_dim_text:?}, updated={updated_dim_text:?}"
        );
        let pdf_dim = {
            let preview = &h.state().loaded.as_ref().unwrap().as_ref().unwrap().preview;
            mcadr_drawing::pdf::export(
                &[mcadr_drawing::pdf::Page { sheet: &preview.pages[0].sheet, strokes: &preview.pages[0].strokes }],
                &preview.fonts,
            )
            .unwrap()
        };
        assert!(pdf_dim.starts_with(b"%PDF-"));

        h.state_mut().undo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].annotations()[0].note(), None);
        h.state_mut().redo().unwrap();
        wait_ready(&mut h);
        assert_eq!(h.state().pages()[0].annotations()[0].note(), Some("2 места"));
    }

    #[test]
    fn crop_tool_tab_cycles_side_and_click_or_enter_commits_and_closes() {
        let dir = TempDir::new("crop-ux");
        let path = flange_drawing(
            dir.path(),
            "crop-ux",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [70.0, 110.0], "scale": 2.0}
            ]),
        );
        let mut h = drawing_harness(path);
        let root_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, root_key);
        click_tile(&mut h, "Crop view");

        let crop_side = |h: &egui_kittest::Harness<'_, Standalone>| match h.state().view.view_tool.as_ref() {
            Some(ViewTool::Crop(tool)) => tool.side,
            other => panic!("expected Crop tool, got {other:?}"),
        };
        assert_eq!(crop_side(&h), CropSide::Right);
        h.key_press(Key::Tab);
        h.run();
        assert_eq!(crop_side(&h), CropSide::Left);
        h.key_press(Key::Tab);
        h.run();
        assert_eq!(crop_side(&h), CropSide::Top);
        h.key_press(Key::Tab);
        h.run();
        assert_eq!(crop_side(&h), CropSide::Bottom);
        h.key_press(Key::Tab);
        h.run();
        assert_eq!(crop_side(&h), CropSide::Right);

        // Clicking on the view immediately commits and closes CropTool.
        let page = &h.state().pages()[0];
        let size = page.sheet.size_mm;
        let center_screen = screen_on(&h, 0, size, view_center_paper(page, root_key));
        click_at(&mut h, center_screen);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::Crop), "click on view should commit and close CropTool");
        assert_eq!(h.state().pages()[0].views[0].crop.as_ref().unwrap().side, CropSide::Right);

        // Re-open, press Tab to switch to Left, then press Enter to commit and close.
        click_tile(&mut h, "Crop view");
        h.key_press(Key::Tab);
        h.run();
        assert_eq!(crop_side(&h), CropSide::Left);
        h.key_press(Key::Enter);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::Crop), "Enter should commit and close CropTool");
        assert_eq!(h.state().pages()[0].views[0].crop.as_ref().unwrap().side, CropSide::Left);
    }

    #[test]
    fn local_section_tool_close_loop_and_enter_commit_and_close() {
        let dir = TempDir::new("local-section-ux");
        let path = flange_drawing(
            dir.path(),
            "local-section-ux",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [80.0, 110.0], "scale": 1.0}
            ]),
        );
        let mut h = drawing_harness(path);
        let root_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, root_key);
        click_tile(&mut h, "Local section");

        let page = &h.state().pages()[0];
        let size = page.sheet.size_mm;
        let (lo, hi) = page.view_local_bounds(root_key).unwrap();
        let cx = f64::midpoint(lo[0], hi[0]);
        let cy = f64::midpoint(lo[1], hi[1]);
        let dx = (hi[0] - lo[0]) * 0.2;
        let dy = (hi[1] - lo[1]) * 0.2;
        let poly_local = [[cx - dx, cy - dy], [cx + dx, cy - dy], [cx + dx, cy + dy]];
        let poly_screen: Vec<Pos2> = poly_local.iter().map(|&p| screen_on(&h, 0, size, page.view_local_to_paper(root_key, p).unwrap())).collect();
        let near_first_screen = screen_on(&h, 0, size, page.view_local_to_paper(root_key, [poly_local[0][0] + 1.0, poly_local[0][1]]).unwrap());
        for &pt in &poly_screen {
            click_at(&mut h, pt);
        }
        // Pressing Enter with 3+ points immediately commits and closes LocalSectionTool.
        h.key_press(Key::Enter);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::LocalSection), "Enter should commit and close LocalSectionTool");
        assert_eq!(h.state().pages()[0].views[0].local_sections.len(), 1);
        assert_eq!(h.state().pages()[0].views[0].local_sections[0].boundary.len(), 3);

        // Re-open, click 3 points, then click near the first point to close loop, commit, and close tool.
        click_tile(&mut h, "Local section");
        for &pt in &poly_screen {
            click_at(&mut h, pt);
        }
        click_at(&mut h, near_first_screen);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::LocalSection), "closing loop on first point should commit and close LocalSectionTool");
        assert_eq!(h.state().pages()[0].views[0].local_sections.len(), 2);
    }

    #[test]
    fn part_break_tool_tab_switches_axis_and_second_click_or_enter_commits_and_closes() {
        let dir = TempDir::new("part-break-ux");
        let path = flange_drawing(
            dir.path(),
            "part-break-ux",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [80.0, 110.0], "scale": 1.0}
            ]),
        );
        let mut h = drawing_harness(path);
        let root_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, root_key);
        click_tile(&mut h, "Part break");

        let break_axis = |h: &egui_kittest::Harness<'_, Standalone>| match h.state().view.view_tool.as_ref() {
            Some(ViewTool::PartBreak(tool)) => tool.axis,
            other => panic!("expected PartBreak tool, got {other:?}"),
        };
        assert_eq!(break_axis(&h), BreakAxis::Horizontal);
        h.key_press(Key::Tab);
        h.run();
        assert_eq!(break_axis(&h), BreakAxis::Vertical);
        h.key_press(Key::Tab);
        h.run();
        assert_eq!(break_axis(&h), BreakAxis::Horizontal);

        // Two clicks on the view immediately commit and close PartBreakTool.
        let page = &h.state().pages()[0];
        let size = page.sheet.size_mm;
        let (lo, hi) = page.view_local_bounds(root_key).unwrap();
        let cy = f64::midpoint(lo[1], hi[1]);
        let p1 = screen_on(&h, 0, size, page.view_local_to_paper(root_key, [lo[0] + (hi[0] - lo[0]) * 0.3, cy]).unwrap());
        let p2 = screen_on(&h, 0, size, page.view_local_to_paper(root_key, [lo[0] + (hi[0] - lo[0]) * 0.7, cy]).unwrap());
        click_at(&mut h, p1);
        assert!(h.state().view_tool_active(ViewToolKind::PartBreak), "first click should keep tool open");
        click_at(&mut h, p2);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::PartBreak), "second click should commit and close PartBreakTool");
        assert_eq!(h.state().pages()[0].views[0].breaks.len(), 1);
        assert_eq!(h.state().pages()[0].views[0].breaks[0].axis, BreakAxis::Horizontal);

        // Re-open, Tab to Vertical, press Enter to commit and close.
        click_tile(&mut h, "Part break");
        h.key_press(Key::Tab);
        h.run();
        assert_eq!(break_axis(&h), BreakAxis::Vertical);
        h.key_press(Key::Enter);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::PartBreak), "Enter should commit and close PartBreakTool");
        assert_eq!(h.state().pages()[0].views[0].breaks.len(), 2);
        assert_eq!(h.state().pages()[0].views[0].breaks[1].axis, BreakAxis::Vertical);
    }

    #[test]
    fn complex_section_tool_stepped_enter_transitions_to_place() {
        let dir = TempDir::new("complex-section-ux");
        let path = flange_drawing(
            dir.path(),
            "complex-section-ux",
            serde_json::json!([
                {"id": 1, "direction": "top", "origin": [40.0, 100.0], "scale": 1.0}
            ]),
        );
        let mut h = drawing_harness(path);
        let parent_key = DimensionView::Instance(1);
        select_view_by_click(&mut h, parent_key);
        click_tile(&mut h, "Complex section");

        let page = &h.state().pages()[0];
        let size = page.sheet.size_mm;
        let (lo, hi) = page.view_local_bounds(parent_key).unwrap();
        let w = hi[0] - lo[0];
        let ht = hi[1] - lo[1];
        let pts_local = [
            [lo[0] + w * 0.15, lo[1] + ht * 0.3],
            [lo[0] + w * 0.45, lo[1] + ht * 0.3],
            [lo[0] + w * 0.45, lo[1] + ht * 0.7],
            [lo[0] + w * 0.85, lo[1] + ht * 0.7],
        ];
        let pts_screen: Vec<Pos2> = pts_local.into_iter().map(|p| screen_on(&h, 0, size, page.view_local_to_paper(parent_key, p).unwrap())).collect();
        for p in pts_screen {
            click_at(&mut h, p);
        }
        assert!(matches!(h.state().view.view_tool.as_ref(), Some(ViewTool::ComplexSection(t)) if t.step == ComplexStep::DrawPath));
        h.key_press(Key::Enter);
        h.run();
        assert!(matches!(h.state().view.view_tool.as_ref(), Some(ViewTool::ComplexSection(t)) if t.step == ComplexStep::Place));

        let place_pos = screen_on(&h, 0, size, [200.0, 130.0]);
        click_at(&mut h, place_pos);
        wait_ready(&mut h);
        assert_no_render_errors(&h);
        assert!(!h.state().view_tool_active(ViewToolKind::ComplexSection), "placing complex section should close tool");
        assert!(h.state().pages()[0].views.iter().any(|v| v.complex_section.is_some()));
    }

    #[test]
    fn tree_view_modifiers_focus_and_double_click_to_edit() {
        let dir = TempDir::new("tree-modifiers");
        let path = flange_drawing(
            dir.path(),
            "tree-modifiers",
            serde_json::json!([
                {"id": 1, "direction": "front", "origin": [70.0, 110.0], "scale": 2.0}
            ]),
        );
        let mut h = tree_and_canvas_harness(path, I18n::of("en"));
        let root_key = DimensionView::Instance(1);
        let (lo, hi) = h.state().pages()[0].view_local_bounds(root_key).expect("front view bounds");
        let cx = f64::midpoint(lo[0], hi[0]);
        let cy = f64::midpoint(lo[1], hi[1]);
        let w = hi[0] - lo[0];
        let ht = hi[1] - lo[1];

        let crop = ViewBreak { side: CropSide::Right, position: cx, style: BreakLineStyle::Wavy, tilt_deg: 0.0 };
        let brk = PartBreak {
            axis: BreakAxis::Horizontal,
            start: cx - w * 0.15,
            end: cx + w * 0.15,
            gap_mm: None,
            style: Some(PartBreakStyle::Zigzag),
            tilt_deg: 0.0,
        };
        let ls = LocalSection {
            boundary: vec![
                [cx - w * 0.2, cy - ht * 0.2],
                [cx + w * 0.2, cy - ht * 0.2],
                [cx + w * 0.2, cy + ht * 0.2],
                [cx - w * 0.2, cy + ht * 0.2],
            ],
            style: BreakLineStyle::Wavy,
            depth: LocalSectionDepth::Offset { value: 0.0 },
        };
        h.state_mut().session_edit(|s| s.set_view_crop(0, root_key, Some(crop))).unwrap();
        h.state_mut().session_edit(|s| s.set_view_breaks(0, root_key, vec![brk])).unwrap();
        h.state_mut().session_edit(|s| s.set_view_local_sections(0, root_key, vec![ls])).unwrap();
        wait_ready(&mut h);
        h.run();

        // All 3 modifier child rows appear in the drawing tree.
        assert!(h.query_by_label("Crop (Right)").is_some(), "missing Crop modifier row in tree");
        assert!(h.query_by_label("Break #1").is_some(), "missing Break modifier row in tree");
        assert!(h.query_by_label("Local section #1").is_some(), "missing Local section modifier row in tree");

        // Verify Russian labels as well.
        h.state_mut().tree = None;
        let ru_rows = h.state().sheet_tree(&I18n::of("ru"));
        let ru_labels: Vec<&str> = ru_rows[0].views[0].modifiers.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(ru_labels, vec!["Обрыв (справа)", "Разрыв #1", "Местный разрез #1"]);
        h.state_mut().tree = None;
        h.run();

        let dbl_click = |h: &mut egui_kittest::Harness<'_, Standalone>, pos: Pos2| {
            h.input_mut().events.push(egui::Event::PointerMoved(pos));
            for _ in 0..2 {
                h.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                });
                h.input_mut().events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            h.run();
        };

        // Pan canvas far away so single-clicking a modifier row must pan back to show it.
        h.state_mut().view.canvas.adjusted = true;
        h.state_mut().view.canvas.center_on([2000.0, 2000.0]);
        h.run();

        // Single-click Crop row selects view, sets selected_modifier, and pans canvas off [2000, 2000].
        h.get_by_label("Crop (Right)").click();
        h.run();
        assert_eq!(h.state().selection(), Some((0, root_key)));
        assert_eq!(h.state().view.selected_modifier(), Some((0, root_key, crate::drawing::ViewModifierKind::Crop)));
        let sample_rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 100.0));
        let pan_center = h.state().view.canvas.local(sample_rect, sample_rect.center(), [0.0, 0.0]);
        assert!(pan_center[0] < 1000.0 && pan_center[1] < 1000.0, "expected canvas to pan to crop target, got {pan_center:?}");

        // Single-click Break and Local section rows update selected_modifier.
        h.get_by_label("Break #1").click();
        h.run();
        assert_eq!(h.state().view.selected_modifier(), Some((0, root_key, crate::drawing::ViewModifierKind::PartBreak(0))));

        h.get_by_label("Local section #1").click();
        h.run();
        assert_eq!(h.state().view.selected_modifier(), Some((0, root_key, crate::drawing::ViewModifierKind::LocalSection(0))));

        // Double-click each modifier row opens the matching editing tool preloaded for editing.
        let crop_pos = h.get_by_label("Crop (Right)").rect().center();
        dbl_click(&mut h, crop_pos);
        assert!(matches!(h.state().view.view_tool.as_ref(), Some(ViewTool::Crop(_))), "double-click Crop should open Crop tool");

        let break_pos = h.get_by_label("Break #1").rect().center();
        dbl_click(&mut h, break_pos);
        assert!(
            matches!(h.state().view.view_tool.as_ref(), Some(ViewTool::PartBreak(t)) if t.editing == Some(0)),
            "double-click Break #1 should open PartBreak tool editing index 0"
        );

        let ls_pos = h.get_by_label("Local section #1").rect().center();
        dbl_click(&mut h, ls_pos);
        assert!(
            matches!(h.state().view.view_tool.as_ref(), Some(ViewTool::LocalSection(t)) if t.editing == Some(0)),
            "double-click Local section #1 should open LocalSection tool editing index 0"
        );
    }
}
