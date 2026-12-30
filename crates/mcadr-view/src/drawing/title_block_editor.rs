//! Inline title-block editor ("enter into the title block" on double-click + compact top toolbar).

use std::collections::BTreeMap;

use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};
use mcadr_drawing::font::Slant;
use mcadr_drawing::rich_text::SPECIAL_SYMBOLS;
use mcadr_drawing::sheet::{Align, CellTemplate, TableTemplate, TitleCellOverride, parse_title_cell_override_key, title_cell_override_key};
use mcadr_model::drawing::{
    DrawingPage, PropertyOrigin, PropertyTarget, ResolvedProperty, TitleBlockEdit, TitleBlockModelSource, default_property_target,
    single_placeholder_key,
};
use mcadr_table::{Span, Table, layout_merged};

use crate::canvas::Canvas;
use crate::i18n::I18n;
use crate::rich_text_editor::DRAWING_FIELDS;

const TOOLBAR_HEIGHT_PX: f32 = 42.0;
const FONT_HEIGHTS_MM: &[f64] = &[2.5, 3.5, 5.0, 7.0];
const QUICK_SYMBOLS: &[(&str, &str)] = &[("⌀", "Диаметр"), ("±", "Плюс-минус"), ("°", "Градус"), ("×", "Умножение"), ("²", "Квадрат (степень)")];
const SYMBOL_CATEGORIES: &[&str] = &["Все", "Размеры", "Допуски формы", "Математика", "Греческие", "Прочие"];
const ACCENT_COLOR: Color32 = Color32::from_rgb(38, 120, 214);
const DIM_COLOR: Color32 = Color32::from_rgba_premultiplied(11, 13, 16, 115);

/// Result of one UI frame of [`TitleBlockEditor::show`].
pub(crate) enum TitleBlockOutcome {
    Continue,
    Commit(Box<TitleBlockEdit>),
    Cancel,
}

#[derive(Clone)]
struct GridCell {
    row: usize,
    col: usize,
    row_span: usize,
    editable: bool,
    screen_rect: Rect,
    height_mm: f64,
}

/// Interactive inline editor anchored over a drawing page's rendered title block.
pub(crate) struct TitleBlockEditor {
    sheet_name: String,
    tb_rect: [f64; 4],
    sheet_origin_x_mm: f64,
    template: TableTemplate,
    overrides: BTreeMap<String, TitleCellOverride>,
    resolved_props: BTreeMap<String, ResolvedProperty>,
    model_source: Option<TitleBlockModelSource>,
    has_project: bool,
    prop_edits: BTreeMap<String, (String, PropertyTarget)>,
    prop_resets: BTreeMap<String, PropertyTarget>,
    active_cell: Option<(usize, usize)>,
    active_text: String,
    active_initial_text: String,
    active_target: PropertyTarget,
    active_initial_target: PropertyTarget,
    active_dirty: bool,
    focus_requested: bool,
    symbol_category: usize,
    prev_canvas: Option<([f64; 2], f64)>,
    popup_open_prev: bool,
    just_opened: bool,
}

impl TitleBlockEditor {
    /// Opens the inline editor for `page`'s title block, zooms `canvas` onto the title block,
    /// and activates the editable cell under `click_pos` (or the first editable cell).
    pub(crate) fn open(page: &DrawingPage, has_project: bool, canvas: &mut Canvas, viewport: Rect, click_pos: Pos2) -> Option<Self> {
        let tb_rect = page.title_block_rect?;
        let template = page.title_block_template.clone()?;
        let prev_canvas = Some(canvas.view_state());

        let mut editor = Self {
            sheet_name: page.name.clone(),
            tb_rect,
            sheet_origin_x_mm: page.sheet.origin_x_mm,
            template,
            overrides: page.title_block_overrides.clone(),
            resolved_props: page.title_block_properties.clone(),
            model_source: page.title_block_model_source.clone(),
            has_project,
            prop_edits: BTreeMap::new(),
            prop_resets: BTreeMap::new(),
            active_cell: None,
            active_text: String::new(),
            active_initial_text: String::new(),
            active_target: PropertyTarget::Drawing,
            active_initial_target: PropertyTarget::Drawing,
            active_dirty: false,
            focus_requested: false,
            symbol_category: 0,
            prev_canvas,
            popup_open_prev: false,
            just_opened: true,
        };

        // Determine clicked cell BEFORE zooming so we hit the exact cell under the double-click.
        let pre_cells = editor.layout_cells(canvas, viewport);
        let clicked = pre_cells.iter().find(|c| c.editable && c.screen_rect.contains(click_pos)).map(|c| (c.row, c.col));
        let initial = clicked.or_else(|| pre_cells.iter().find(|c| c.editable).map(|c| (c.row, c.col)));

        // Zoom canvas so the title block fills ~78% of viewport width and sits below the top toolbar.
        let abs_rect = [editor.sheet_origin_x_mm + tb_rect[0], tb_rect[1], tb_rect[2], tb_rect[3]];
        canvas.fit_subrect(abs_rect, viewport, 0.78, TOOLBAR_HEIGHT_PX);

        if let Some((r, c)) = initial {
            editor.activate_cell(r, c);
        }
        Some(editor)
    }

    pub(crate) fn prev_canvas(&self) -> Option<([f64; 2], f64)> {
        self.prev_canvas
    }

    #[cfg(test)]
    pub(crate) fn active_cell(&self) -> Option<(usize, usize)> {
        self.active_cell
    }

    #[cfg(test)]
    pub(crate) fn active_text(&self) -> &str {
        &self.active_text
    }

    fn base_cell(&self, row: usize, col: usize) -> Option<&CellTemplate> {
        self.template.cells.iter().find(|c| c.row == row && c.col == col)
    }

    fn base_text(&self, row: usize, col: usize) -> &str {
        self.base_cell(row, col).map_or("", |c| c.text.as_str())
    }

    fn is_cell_editable(cell: Option<&CellTemplate>) -> bool {
        match cell {
            None => true, // Uncovered empty grid cell (e.g. revision rows in ESKD form1).
            Some(c) => {
                if c.text.contains('{') && c.text.contains('}') {
                    return true;
                }
                c.text.trim().is_empty() && c.rich.is_none()
            }
        }
    }

    fn layout_cells(&self, canvas: &Canvas, viewport: Rect) -> Vec<GridCell> {
        let rows_n = self.template.rows_mm.len();
        let cols_n = self.template.columns_mm.len();
        if rows_n == 0 || cols_n == 0 {
            return Vec::new();
        }
        let mut dt = Table::new(self.template.columns_mm.clone(), rows_n);
        for (r, &h) in self.template.rows_mm.iter().enumerate() {
            dt.set_height(r, h);
        }
        let spans: Vec<Span> =
            self.template.cells.iter().map(|c| Span { row: c.row, col: c.col, row_span: c.row_span, col_span: c.col_span }).collect();
        let grid = layout_merged(&dt, &spans);

        let x0 = self.tb_rect[0];
        let y_top = self.tb_rect[1] + self.tb_rect[3];
        let to_screen_rect = |cr: mcadr_table::Rect| {
            let p_tl = canvas.screen(viewport, [self.sheet_origin_x_mm + x0 + cr.x, y_top - cr.y]);
            let p_br = canvas.screen(viewport, [self.sheet_origin_x_mm + x0 + cr.x + cr.w, y_top - (cr.y + cr.h)]);
            Rect::from_two_pos(p_tl, p_br)
        };

        let mut covered = vec![false; rows_n * cols_n];
        let mut out = Vec::new();

        for cell in &self.template.cells {
            if cell.row >= rows_n || cell.col >= cols_n {
                continue;
            }
            let r_end = cell.row.saturating_add(cell.row_span).min(rows_n);
            let c_end = cell.col.saturating_add(cell.col_span).min(cols_n);
            for r in cell.row..r_end {
                for c in cell.col..c_end {
                    covered[r * cols_n + c] = true;
                }
            }
            let span = Span { row: cell.row, col: cell.col, row_span: cell.row_span, col_span: cell.col_span };
            if let Some(cr) = grid.span(span) {
                out.push(GridCell {
                    row: cell.row,
                    col: cell.col,
                    row_span: cell.row_span,
                    editable: Self::is_cell_editable(Some(cell)),
                    screen_rect: to_screen_rect(cr),
                    height_mm: cr.h,
                });
            }
        }

        // Add uncovered empty cells (e.g. revision rows in ESKD form1).
        for r in 0..rows_n {
            for c in 0..cols_n {
                if covered[r * cols_n + c] {
                    continue;
                }
                if let Some(cr) = grid.span(Span { row: r, col: c, row_span: 1, col_span: 1 }) {
                    out.push(GridCell { row: r, col: c, row_span: 1, editable: true, screen_rect: to_screen_rect(cr), height_mm: cr.h });
                }
            }
        }

        out.sort_by_key(|c| (c.row, c.col));
        out
    }

    fn tb_screen_rect(&self, canvas: &Canvas, viewport: Rect) -> Rect {
        let [x, y, w, h] = self.tb_rect;
        let p_tl = canvas.screen(viewport, [self.sheet_origin_x_mm + x, y + h]);
        let p_br = canvas.screen(viewport, [self.sheet_origin_x_mm + x + w, y]);
        Rect::from_two_pos(p_tl, p_br)
    }

    fn current_cell_value(&self, row: usize, col: usize) -> (String, PropertyTarget) {
        let base_text = self.base_text(row, col);
        let key_rc = title_cell_override_key(row, col);
        if let Some(prop_key) = single_placeholder_key(base_text) {
            if let Some((edited, target)) = self.prop_edits.get(prop_key) {
                return (edited.clone(), *target);
            }
            if self.prop_resets.contains_key(prop_key) {
                let inherited = self.resolved_props.get(prop_key).and_then(|p| p.inherited.as_ref().map(|(v, _)| v.clone())).unwrap_or_default();
                let target = self
                    .resolved_props
                    .get(prop_key)
                    .map_or_else(|| default_property_target(prop_key, self.model_source.is_some(), self.has_project), |p| p.default_target);
                return (inherited, target);
            }
            if let Some(prop) = self.resolved_props.get(prop_key) {
                return (prop.value.clone(), prop.default_target);
            }
            let target = default_property_target(prop_key, self.model_source.is_some(), self.has_project);
            return (String::new(), target);
        }
        let text = self.overrides.get(&key_rc).and_then(|ov| ov.text.clone()).unwrap_or_else(|| base_text.to_owned());
        (text, PropertyTarget::Sheet)
    }

    fn flush_active(&mut self) {
        let Some((row, col)) = self.active_cell else { return };
        if !self.active_dirty {
            return;
        }
        let base_text = self.base_text(row, col).to_owned();
        let key_rc = title_cell_override_key(row, col);
        if let Some(prop_key) = single_placeholder_key(&base_text) {
            if self.active_text != self.active_initial_text || self.active_target != self.active_initial_target {
                self.prop_edits.insert(prop_key.to_owned(), (self.active_text.clone(), self.active_target));
                self.prop_resets.remove(prop_key);
                if let Some(ov) = self.overrides.get_mut(&key_rc) {
                    ov.text = None;
                    if ov.is_empty() {
                        self.overrides.remove(&key_rc);
                    }
                }
            }
        } else if self.active_text == base_text {
            if let Some(ov) = self.overrides.get_mut(&key_rc) {
                ov.text = None;
                if ov.is_empty() {
                    self.overrides.remove(&key_rc);
                }
            }
        } else {
            self.overrides.entry(key_rc).or_default().text = Some(self.active_text.clone());
        }
        self.active_dirty = false;
    }

    fn activate_cell(&mut self, row: usize, col: usize) {
        if self.active_cell == Some((row, col)) {
            self.focus_requested = true;
            return;
        }
        self.flush_active();
        let (text, target) = self.current_cell_value(row, col);
        self.active_cell = Some((row, col));
        self.active_text = text.clone();
        self.active_initial_text = text;
        self.active_target = target;
        self.active_initial_target = target;
        self.active_dirty = false;
        self.focus_requested = true;
    }

    fn cycle_cell(&mut self, cells: &[GridCell], reverse: bool) {
        let editable: Vec<(usize, usize)> = cells.iter().filter(|c| c.editable).map(|c| (c.row, c.col)).collect();
        if editable.is_empty() {
            return;
        }
        let next = match self.active_cell.and_then(|cur| editable.iter().position(|&rc| rc == cur)) {
            Some(idx) => {
                if reverse {
                    if idx == 0 { editable.len() - 1 } else { idx - 1 }
                } else {
                    (idx + 1) % editable.len()
                }
            }
            None => 0,
        };
        let (r, c) = editable[next];
        self.activate_cell(r, c);
    }

    fn active_override(&self) -> Option<&TitleCellOverride> {
        let (row, col) = self.active_cell?;
        self.overrides.get(&title_cell_override_key(row, col))
    }

    fn active_override_mut(&mut self) -> Option<&mut TitleCellOverride> {
        let (row, col) = self.active_cell?;
        Some(self.overrides.entry(title_cell_override_key(row, col)).or_default())
    }

    fn prune_active_override(&mut self) {
        let Some((row, col)) = self.active_cell else { return };
        let key = title_cell_override_key(row, col);
        if self.overrides.get(&key).is_some_and(TitleCellOverride::is_empty) {
            self.overrides.remove(&key);
        }
    }

    fn cell_is_modified(&self, row: usize, col: usize) -> bool {
        let key_rc = title_cell_override_key(row, col);
        if self.overrides.get(&key_rc).is_some_and(|ov| !ov.is_empty()) {
            return true;
        }
        if let Some(prop_key) = single_placeholder_key(self.base_text(row, col)) {
            if self.prop_edits.contains_key(prop_key) || self.prop_resets.contains_key(prop_key) {
                return true;
            }
            if self.resolved_props.get(prop_key).is_some_and(|p| p.origin.is_local_override()) {
                return true;
            }
        }
        false
    }

    fn cell_has_draft_text(&self, row: usize, col: usize) -> Option<String> {
        let base_text = self.base_text(row, col);
        if let Some(prop_key) = single_placeholder_key(base_text) {
            if let Some((edited, _)) = self.prop_edits.get(prop_key) {
                return Some(edited.clone());
            }
            if self.prop_resets.contains_key(prop_key) {
                return Some(self.resolved_props.get(prop_key).and_then(|p| p.inherited.as_ref().map(|(v, _)| v.clone())).unwrap_or_default());
            }
            return None;
        }
        let key_rc = title_cell_override_key(row, col);
        self.overrides.get(&key_rc).and_then(|ov| ov.text.clone())
    }

    fn active_prop_key(&self) -> Option<String> {
        let (row, col) = self.active_cell?;
        single_placeholder_key(self.base_text(row, col)).map(str::to_owned)
    }

    fn active_source_origin(&self) -> Option<PropertyOrigin> {
        let key = self.active_prop_key()?;
        if let Some((_, target)) = self.prop_edits.get(&key) {
            return Some(match target {
                PropertyTarget::Project => PropertyOrigin::Project,
                PropertyTarget::Model => PropertyOrigin::Model,
                PropertyTarget::Drawing => PropertyOrigin::Drawing,
                PropertyTarget::Sheet => PropertyOrigin::Sheet,
            });
        }
        let prop = self.resolved_props.get(&key)?;
        if self.prop_resets.contains_key(&key) {
            return prop.inherited.as_ref().map(|(_, origin)| *origin);
        }
        Some(prop.origin)
    }

    fn reset_active_cell(&mut self) {
        let Some((row, col)) = self.active_cell else { return };
        let key_rc = title_cell_override_key(row, col);
        self.overrides.remove(&key_rc);
        let base_text = self.base_text(row, col).to_owned();
        if let Some(prop_key) = single_placeholder_key(&base_text) {
            self.prop_edits.remove(prop_key);
            if let Some(prop) = self.resolved_props.get(prop_key) {
                let clear_target = match prop.origin {
                    PropertyOrigin::Sheet => Some(PropertyTarget::Sheet),
                    PropertyOrigin::Drawing => Some(PropertyTarget::Drawing),
                    PropertyOrigin::Model | PropertyOrigin::ModelLevel => Some(PropertyTarget::Model),
                    PropertyOrigin::Project => Some(PropertyTarget::Project),
                    PropertyOrigin::ComputedModel | PropertyOrigin::AutoSheet => None,
                };
                if let Some(target) = clear_target {
                    self.prop_resets.insert(prop_key.to_owned(), target);
                }
                let inherited = prop.inherited.as_ref().map(|(v, _)| v.clone()).unwrap_or_default();
                self.active_text = inherited.clone();
                self.active_initial_text = inherited;
                self.active_target = prop.default_target;
                self.active_initial_target = prop.default_target;
            } else {
                self.active_text.clear();
                self.active_initial_text.clear();
            }
        } else {
            self.active_text = base_text.clone();
            self.active_initial_text = base_text;
        }
        self.active_dirty = false;
        self.focus_requested = true;
    }

    fn insert_into_active(&mut self, ctx: &egui::Context, snippet: &str) {
        if self.active_cell.is_none() {
            return;
        }
        let id = Self::edit_widget_id();
        let mut inserted = false;
        if let Some(mut state) = egui::TextEdit::load_state(ctx, id)
            && let Some(range) = state.cursor.char_range()
        {
            let start: usize = range.primary.index.min(range.secondary.index).into();
            let end: usize = range.primary.index.max(range.secondary.index).into();
            let byte_start = char_to_byte(&self.active_text, start);
            let byte_end = char_to_byte(&self.active_text, end);
            self.active_text.replace_range(byte_start..byte_end, snippet);
            let new_idx = start + snippet.chars().count();
            let cursor = egui::text::CCursor::new(new_idx);
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(cursor)));
            state.store(ctx, id);
            inserted = true;
        }
        if !inserted {
            self.active_text.push_str(snippet);
        }
        self.active_dirty = true;
        self.focus_requested = true;
    }

    fn edit_widget_id() -> egui::Id {
        egui::Id::new("tb-inline-cell-edit")
    }

    /// Produces the final [`TitleBlockEdit`] payload on commit.
    pub(crate) fn build_edit(&mut self) -> TitleBlockEdit {
        self.flush_active();
        let mut edit = TitleBlockEdit {
            sheet: self.sheet_name.clone(),
            cell_overrides: self
                .overrides
                .iter()
                .filter(|(k, ov)| !ov.is_empty() && parse_title_cell_override_key(k).is_some())
                .map(|(k, ov)| (k.clone(), ov.clone()))
                .collect(),
            ..Default::default()
        };
        for (key, target) in &self.prop_resets {
            match target {
                PropertyTarget::Project => edit.project_remove.push(key.clone()),
                PropertyTarget::Model => edit.model_remove.push(key.clone()),
                PropertyTarget::Drawing => edit.drawing_remove.push(key.clone()),
                PropertyTarget::Sheet => edit.sheet_remove.push(key.clone()),
            }
        }
        for (key, (val, target)) in &self.prop_edits {
            match target {
                PropertyTarget::Project => {
                    edit.project_set.insert(key.clone(), val.clone());
                }
                PropertyTarget::Model => {
                    edit.model_set.insert(key.clone(), val.clone());
                }
                PropertyTarget::Drawing => {
                    edit.drawing_set.insert(key.clone(), val.clone());
                }
                PropertyTarget::Sheet => {
                    edit.sheet_set.insert(key.clone(), val.clone());
                }
            }
        }
        edit
    }

    /// Renders the dimmed overlay, cell grid, inline `TextEdit`, and compact top toolbar.
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, viewport: Rect, canvas: &Canvas, lang: &I18n) -> TitleBlockOutcome {
        let mut commit = false;
        let mut cancel = false;

        // Keyboard shortcuts: Esc cancels, Ctrl+Enter commits, Tab/Shift+Tab cycles cells.
        let (esc, ctrl_enter, tab_next, tab_prev) = ui.input_mut(|i| {
            let esc = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            let ctrl_enter = i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter);
            let tab_prev = i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab);
            let tab_next = !tab_prev && i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
            (esc, ctrl_enter, tab_next, tab_prev)
        });
        if esc {
            cancel = true;
        }
        if ctrl_enter {
            commit = true;
        }

        let tb_rect = self.tb_screen_rect(canvas, viewport);
        let cells = self.layout_cells(canvas, viewport);
        if (tab_next || tab_prev) && !cancel && !commit {
            self.cycle_cell(&cells, tab_prev);
        }

        // 1. Dim the rest of the sheet around the title block using 4 translucent rectangles.
        let painter = ui.painter_at(viewport);
        let clip_tb = tb_rect.intersect(viewport);
        if clip_tb.is_positive() {
            if clip_tb.top() > viewport.top() {
                painter.rect_filled(Rect::from_min_max(viewport.min, Pos2::new(viewport.max.x, clip_tb.top())), 0.0, DIM_COLOR);
            }
            if clip_tb.bottom() < viewport.bottom() {
                painter.rect_filled(Rect::from_min_max(Pos2::new(viewport.left(), clip_tb.bottom()), viewport.max), 0.0, DIM_COLOR);
            }
            if clip_tb.left() > viewport.left() {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(viewport.left(), clip_tb.top()), Pos2::new(clip_tb.left(), clip_tb.bottom())),
                    0.0,
                    DIM_COLOR,
                );
            }
            if clip_tb.right() < viewport.right() {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(clip_tb.right(), clip_tb.top()), Pos2::new(viewport.right(), clip_tb.bottom())),
                    0.0,
                    DIM_COLOR,
                );
            }
        } else {
            painter.rect_filled(viewport, 0.0, DIM_COLOR);
        }

        // Clean accent frame around the title block.
        painter.rect_stroke(tb_rect.expand(1.5), 0.0, Stroke::new(2.0, ACCENT_COLOR), StrokeKind::Outside);

        // 2. Interactive cell grid & draft previews over tb_screen_rect.
        let pointer_pos = ui.input(|i| i.pointer.hover_pos());
        let pointer_clicked = !self.just_opened && ui.input(|i| i.pointer.primary_clicked());
        let click_pos = ui.input(|i| i.pointer.interact_pos());
        let mut clicked_cell: Option<(usize, usize)> = None;
        let popup_open_now = egui::Popup::is_any_open(ui.ctx());

        for cell in &cells {
            if !cell.screen_rect.intersects(viewport) {
                continue;
            }
            let is_active = self.active_cell == Some((cell.row, cell.col));
            let is_modified = self.cell_is_modified(cell.row, cell.col);
            let hovered = cell.editable && pointer_pos.is_some_and(|p| cell.screen_rect.contains(p)) && !popup_open_now;

            if !is_active {
                if hovered {
                    painter.rect_filled(cell.screen_rect, 0.0, Color32::from_rgba_unmultiplied(38, 120, 214, 34));
                    painter.rect_stroke(cell.screen_rect, 0.0, Stroke::new(1.0, ACCENT_COLOR), StrokeKind::Inside);
                }
                if is_modified {
                    // Subtle corner dot indicating overridden / local cell value or style.
                    let corner = Pos2::new(cell.screen_rect.right() - 4.0, cell.screen_rect.top() + 4.0);
                    painter.circle_filled(corner, 2.5, ACCENT_COLOR);
                }
                // Show crisp live preview overlay when draft text differs from underlying render.
                if let Some(draft) = self.cell_has_draft_text(cell.row, cell.col) {
                    let paper = Color32::from_rgb(252, 252, 249);
                    painter.rect_filled(cell.screen_rect.shrink(0.8), 0.0, paper);
                    let font_px = (cell.screen_rect.height() * 0.42).clamp(9.0, 16.0);
                    let ov = self.overrides.get(&title_cell_override_key(cell.row, cell.col));
                    let align = ov.and_then(|o| o.align).or_else(|| self.base_cell(cell.row, cell.col).map(|c| c.align)).unwrap_or(Align::Left);
                    let (pos, anchor) = match align {
                        Align::Left => (Pos2::new(cell.screen_rect.left() + 4.0, cell.screen_rect.center().y), Align2::LEFT_CENTER),
                        Align::Center => (cell.screen_rect.center(), Align2::CENTER_CENTER),
                        Align::Right => (Pos2::new(cell.screen_rect.right() - 4.0, cell.screen_rect.center().y), Align2::RIGHT_CENTER),
                    };
                    painter.text(pos, anchor, draft, FontId::proportional(font_px), Color32::from_rgb(20, 24, 30));
                }
                if pointer_clicked
                    && !self.popup_open_prev
                    && !popup_open_now
                    && cell.editable
                    && click_pos.is_some_and(|p| cell.screen_rect.contains(p))
                {
                    clicked_cell = Some((cell.row, cell.col));
                }
            }
        }

        // 3. Docked compact top toolbar inside the top edge of the drawing rect.
        let (toolbar_rect, tb_commit, tb_cancel) = self.show_toolbar(ui, viewport, lang);
        if tb_commit {
            commit = true;
        }
        if tb_cancel {
            cancel = true;
        }

        // 4. Inline TextEdit for the active cell.
        if !commit && !cancel {
            if let Some((r, c)) = clicked_cell {
                let inside_toolbar = click_pos.is_some_and(|p| toolbar_rect.contains(p));
                if !inside_toolbar {
                    self.activate_cell(r, c);
                }
            }
            if let Some((ar, ac)) = self.active_cell
                && let Some(cell) = cells.iter().find(|c| c.row == ar && c.col == ac)
            {
                self.show_active_cell_editor(ui, cell, canvas);
            }
        }

        // 5. Clicking outside both title block and toolbar commits and exits.
        let any_popup_now = egui::Popup::is_any_open(ui.ctx());
        if !commit
            && !cancel
            && pointer_clicked
            && !self.popup_open_prev
            && !any_popup_now
            && let Some(p) = click_pos
            && viewport.contains(p)
            && !tb_rect.contains(p)
            && !toolbar_rect.contains(p)
        {
            commit = true;
        }
        self.popup_open_prev = any_popup_now;
        self.just_opened = false;

        if cancel {
            TitleBlockOutcome::Cancel
        } else if commit {
            TitleBlockOutcome::Commit(Box::new(self.build_edit()))
        } else {
            TitleBlockOutcome::Continue
        }
    }

    fn show_active_cell_editor(&mut self, ui: &mut egui::Ui, cell: &GridCell, canvas: &Canvas) {
        let cell_rect = Rect::from_min_size(cell.screen_rect.min, cell.screen_rect.size().max(Vec2::new(64.0, 22.0)));
        let multiline = cell.row_span > 1 || cell.height_mm >= 9.0;
        let ov = self.active_override();
        let base = self.base_cell(cell.row, cell.col);
        let height_mm = ov.and_then(|o| o.height_mm).or_else(|| base.and_then(|b| b.height_mm)).unwrap_or(3.5);
        let font_px = (height_mm as f32 * canvas.scale as f32 * 1.15).clamp(11.0, 28.0);
        let align = ov.and_then(|o| o.align).or_else(|| base.map(|b| b.align)).unwrap_or(Align::Left);
        let egui_align = match align {
            Align::Left => egui::Align::LEFT,
            Align::Center => egui::Align::Center,
            Align::Right => egui::Align::RIGHT,
        };

        let area_resp =
            egui::Area::new(egui::Id::new("tb-inline-cell-area")).order(egui::Order::Foreground).fixed_pos(cell_rect.min).show(ui.ctx(), |ui| {
                let frame = egui::Frame::NONE
                    .fill(Color32::from_rgb(255, 255, 252))
                    .stroke(Stroke::new(1.8, ACCENT_COLOR))
                    .inner_margin(egui::Margin::symmetric(4, 2));
                frame.show(ui, |ui| {
                    let inner_size = (cell_rect.size() - Vec2::new(8.0, 4.0)).max(Vec2::new(24.0, 16.0));
                    ui.set_min_size(inner_size);
                    ui.set_max_size(inner_size);
                    let font = FontId::proportional(font_px);
                    let edit = if multiline {
                        egui::TextEdit::multiline(&mut self.active_text)
                            .id(Self::edit_widget_id())
                            .font(font)
                            .text_color(Color32::from_rgb(20, 24, 30))
                            .frame(egui::Frame::NONE)
                            .horizontal_align(egui_align)
                            .desired_width(inner_size.x)
                            .desired_rows((inner_size.y / (font_px * 1.25)).floor().max(1.0) as usize)
                    } else {
                        egui::TextEdit::singleline(&mut self.active_text)
                            .id(Self::edit_widget_id())
                            .font(font)
                            .text_color(Color32::from_rgb(20, 24, 30))
                            .frame(egui::Frame::NONE)
                            .horizontal_align(egui_align)
                            .desired_width(inner_size.x)
                    };
                    let resp = ui.add(edit);
                    if self.focus_requested {
                        resp.request_focus();
                        self.focus_requested = false;
                    }
                    if resp.changed() {
                        self.active_dirty = true;
                    }
                });
            });
        let _ = area_resp;
    }

    fn show_toolbar(&mut self, ui: &mut egui::Ui, viewport: Rect, lang: &I18n) -> (Rect, bool, bool) {
        let mut commit = false;
        let mut cancel = false;
        let has_active = self.active_cell.is_some();
        let active_prop_key = self.active_prop_key();
        let is_prop_cell = active_prop_key.is_some();
        let source_origin = self.active_source_origin();

        let area_resp =
            egui::Area::new(egui::Id::new("tb-editor-toolbar")).order(egui::Order::Foreground).fixed_pos(viewport.min).show(ui.ctx(), |ui| {
                let frame = egui::Frame::NONE
                    .fill(ui.visuals().panel_fill)
                    .stroke(Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
                    .inner_margin(egui::Margin::symmetric(8, 6));
                frame.show(ui, |ui| {
                    ui.set_min_width((viewport.width() - 16.0).max(120.0));
                    ui.set_max_width((viewport.width() - 16.0).max(120.0));
                    ui.horizontal_wrapped(|ui| {
                        // Font height selector.
                        let auto_label = lang.t("tb-edit-height-auto", "Auto");
                        let current_h = self.active_override().and_then(|o| o.height_mm);
                        let h_label = current_h.map_or_else(|| auto_label.to_owned(), |h| format!("{h:.1}"));
                        ui.add_enabled_ui(has_active, |ui| {
                            egui::ComboBox::from_id_salt("tb-edit-height-combo").width(56.0).selected_text(h_label).show_ui(ui, |ui| {
                                if ui.selectable_label(current_h.is_none(), auto_label).clicked()
                                    && let Some(ov) = self.active_override_mut()
                                {
                                    ov.height_mm = None;
                                    self.prune_active_override();
                                    self.focus_requested = true;
                                }
                                for &h in FONT_HEIGHTS_MM {
                                    let selected = current_h.is_some_and(|ch| (ch - h).abs() < 1e-6);
                                    if ui.selectable_label(selected, format!("{h:.1} mm")).clicked()
                                        && let Some(ov) = self.active_override_mut()
                                    {
                                        ov.height_mm = Some(h);
                                        self.focus_requested = true;
                                    }
                                }
                            });
                        });

                        // Slant toggle (I — GOST slanted vs regular).
                        let base_slant = self.active_cell.and_then(|(r, c)| self.base_cell(r, c)).and_then(|b| b.slant);
                        let cur_slant = self.active_override().and_then(|o| o.slant).or(base_slant).unwrap_or(Slant::Slanted);
                        let is_slanted = cur_slant == Slant::Slanted;
                        if ui
                            .add_enabled(has_active, egui::Button::selectable(is_slanted, egui::RichText::new("I").italics().strong()))
                            .on_hover_text(lang.t("tb-edit-slant", "GOST slanted font"))
                            .clicked()
                            && let Some(ov) = self.active_override_mut()
                        {
                            ov.slant = Some(if is_slanted { Slant::Regular } else { Slant::Slanted });
                            self.focus_requested = true;
                        }

                        // Bold toggle (B).
                        let base_bold = self.active_cell.and_then(|(r, c)| self.base_cell(r, c)).and_then(|b| b.bold).unwrap_or(false);
                        let is_bold = self.active_override().and_then(|o| o.bold).unwrap_or(base_bold);
                        if ui
                            .add_enabled(has_active, egui::Button::selectable(is_bold, egui::RichText::new("B").strong()))
                            .on_hover_text(lang.t("tb-edit-bold", "Bold"))
                            .clicked()
                            && let Some(ov) = self.active_override_mut()
                        {
                            ov.bold = Some(!is_bold);
                            self.focus_requested = true;
                        }

                        ui.separator();

                        // Horizontal align buttons.
                        let base_align = self.active_cell.and_then(|(r, c)| self.base_cell(r, c)).map(|b| b.align).unwrap_or(Align::Left);
                        let cur_align = self.active_override().and_then(|o| o.align).unwrap_or(base_align);
                        for (align, glyph, key, fallback) in [
                            (Align::Left, "⫷", "tb-edit-align-left", "Align left"),
                            (Align::Center, "≡", "tb-edit-align-center", "Align center"),
                            (Align::Right, "⫸", "tb-edit-align-right", "Align right"),
                        ] {
                            if ui
                                .add_enabled(has_active, egui::Button::selectable(cur_align == align, glyph))
                                .on_hover_text(lang.t(key, fallback))
                                .clicked()
                                && let Some(ov) = self.active_override_mut()
                            {
                                ov.align = Some(align);
                                self.focus_requested = true;
                            }
                        }

                        ui.separator();

                        // Quick special symbol buttons.
                        let mut snippet_to_insert: Option<String> = None;
                        for &(sym, name) in QUICK_SYMBOLS {
                            if ui.add_enabled(has_active, egui::Button::new(sym)).on_hover_text(name).clicked() {
                                snippet_to_insert = Some(sym.to_owned());
                            }
                        }

                        // Dropdown for all SPECIAL_SYMBOLS categories.
                        ui.add_enabled_ui(has_active, |ui| {
                            ui.menu_button(lang.t("tb-edit-symbols", "Symbols"), |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    for (idx, &cat) in SYMBOL_CATEGORIES.iter().enumerate() {
                                        let label = if idx == 0 { lang.t("tb-edit-symbol-all", "All") } else { cat };
                                        if ui.selectable_label(self.symbol_category == idx, label).clicked() {
                                            self.symbol_category = idx;
                                        }
                                    }
                                });
                                ui.separator();
                                let active_cat = SYMBOL_CATEGORIES.get(self.symbol_category).copied().unwrap_or("Все");
                                ui.horizontal_wrapped(|ui| {
                                    ui.set_max_width(280.0);
                                    for entry in SPECIAL_SYMBOLS {
                                        if active_cat != "Все" && entry.category != active_cat {
                                            continue;
                                        }
                                        if ui.button(entry.symbol).on_hover_text(entry.name).clicked() {
                                            snippet_to_insert = Some(entry.symbol.to_owned());
                                            ui.close();
                                        }
                                    }
                                });
                            });
                        });

                        // Fraction button ([ | ]).
                        if ui.add_enabled(has_active, egui::Button::new("a/b")).on_hover_text(lang.t("tb-edit-fraction", "Insert fraction")).clicked()
                        {
                            snippet_to_insert = Some("[ | ]".to_owned());
                        }

                        // Dynamic field dropdown.
                        ui.add_enabled_ui(has_active, |ui| {
                            ui.menu_button(lang.t("tb-edit-fields", "Field"), |ui| {
                                for &(field_key, field_label) in DRAWING_FIELDS {
                                    if ui.button(format!("{field_label} {{{field_key}}}")).clicked() {
                                        snippet_to_insert = Some(format!("{{{field_key}}}"));
                                        ui.close();
                                    }
                                }
                            });
                        });

                        if let Some(snippet) = snippet_to_insert {
                            self.insert_into_active(ui.ctx(), &snippet);
                        }

                        ui.separator();

                        // Source badge & target selector for single-placeholder property cells.
                        if is_prop_cell {
                            let (badge_key, badge_fallback) = match source_origin {
                                Some(PropertyOrigin::Model) => ("tb-edit-source-model", "Model"),
                                Some(PropertyOrigin::ModelLevel) => ("tb-edit-source-variant", "Variant"),
                                Some(PropertyOrigin::Project) => ("tb-edit-source-project", "Project"),
                                Some(PropertyOrigin::ComputedModel | PropertyOrigin::AutoSheet) => ("tb-edit-source-auto", "Auto"),
                                Some(PropertyOrigin::Drawing) => ("tb-edit-source-drawing", "Drawing"),
                                Some(PropertyOrigin::Sheet) => ("tb-edit-source-sheet", "Sheet"),
                                None => ("tb-edit-source-auto", "Auto"),
                            };
                            let badge_text = lang.t(badge_key, badge_fallback);
                            ui.label(egui::RichText::new(badge_text).small().strong()).on_hover_text(lang.t("tb-edit-source", "Source"));

                            let target_label = |t: PropertyTarget| match t {
                                PropertyTarget::Model => lang.t("tb-edit-target-model", "To model"),
                                PropertyTarget::Project => lang.t("tb-edit-target-project", "To project"),
                                PropertyTarget::Drawing => lang.t("tb-edit-target-drawing", "To drawing"),
                                PropertyTarget::Sheet => lang.t("tb-edit-target-sheet", "To sheet"),
                            };
                            let has_model = self.model_source.is_some();
                            egui::ComboBox::from_id_salt("tb-edit-target-combo")
                                .width(84.0)
                                .selected_text(target_label(self.active_target))
                                .show_ui(ui, |ui| {
                                    if has_model
                                        && ui
                                            .selectable_label(self.active_target == PropertyTarget::Model, target_label(PropertyTarget::Model))
                                            .clicked()
                                    {
                                        self.active_target = PropertyTarget::Model;
                                        self.active_dirty = true;
                                        self.focus_requested = true;
                                    }
                                    if self.has_project
                                        && ui
                                            .selectable_label(self.active_target == PropertyTarget::Project, target_label(PropertyTarget::Project))
                                            .clicked()
                                    {
                                        self.active_target = PropertyTarget::Project;
                                        self.active_dirty = true;
                                        self.focus_requested = true;
                                    }
                                    if ui
                                        .selectable_label(self.active_target == PropertyTarget::Drawing, target_label(PropertyTarget::Drawing))
                                        .clicked()
                                    {
                                        self.active_target = PropertyTarget::Drawing;
                                        self.active_dirty = true;
                                        self.focus_requested = true;
                                    }
                                    if ui.selectable_label(self.active_target == PropertyTarget::Sheet, target_label(PropertyTarget::Sheet)).clicked()
                                    {
                                        self.active_target = PropertyTarget::Sheet;
                                        self.active_dirty = true;
                                        self.focus_requested = true;
                                    }
                                })
                                .response
                                .on_hover_text(lang.t("tb-edit-target", "Write target"));
                        }

                        // Reset/inherit button (↺).
                        if ui
                            .add_enabled(has_active, egui::Button::new("↺"))
                            .on_hover_text(lang.t("tb-edit-reset", "Reset override (inherit)"))
                            .clicked()
                        {
                            self.reset_active_cell();
                        }

                        // Right-aligned Done & Cancel buttons.
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .button(lang.t("tb-edit-cancel", "Cancel"))
                                .on_hover_text(lang.t("tb-edit-cancel-hint", "Cancel edits (Esc)"))
                                .clicked()
                            {
                                cancel = true;
                            }
                            if ui
                                .button(egui::RichText::new(lang.t("tb-edit-done", "Done")).strong())
                                .on_hover_text(lang.t("tb-edit-done-hint", "Save edits (Ctrl+Enter)"))
                                .clicked()
                            {
                                commit = true;
                            }
                        });
                    });
                });
            });

        (area_resp.response.rect, commit, cancel)
    }
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(b, _)| b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::{DrawingAction, DrawingView, Preview};
    use egui_kittest::kittest::Queryable;
    use std::path::Path;

    fn cell_with_text(row: usize, col: usize, text: &str) -> CellTemplate {
        let mut cell = CellTemplate::empty(row, col);
        cell.text = text.into();
        cell
    }

    fn sample_template() -> TableTemplate {
        TableTemplate {
            columns_mm: vec![20.0, 50.0, 40.0],
            rows_mm: vec![10.0, 10.0],
            header_rows: 0,
            auto_merge: false,
            thin_h: Vec::new(),
            thin_v: Vec::new(),
            cells: vec![
                cell_with_text(0, 0, "Разраб."),
                cell_with_text(0, 1, "{title}"),
                cell_with_text(0, 2, "{designation}"),
                // (1, 0) intentionally uncovered (empty editable cell)
                cell_with_text(1, 1, "Лист {sheet}"),
                cell_with_text(1, 2, ""),
            ],
        }
    }

    fn loaded_preview() -> Preview {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/standalone.drawing.json");
        crate::drawing::Standalone::load(&path, &crate::app::OpenModels::default()).unwrap().preview
    }

    fn sample_page() -> DrawingPage {
        let mut page = loaded_preview().pages.remove(0);
        page.title_block_rect = Some([95.0, 5.0, 110.0, 20.0]);
        page.title_block_template = Some(sample_template());
        page.title_block_overrides = BTreeMap::new();
        page.title_block_properties = BTreeMap::from([
            (
                "title".into(),
                ResolvedProperty {
                    value: "Втулка".into(),
                    origin: PropertyOrigin::Drawing,
                    inherited: Some(("Базовая втулка".into(), PropertyOrigin::Model)),
                    default_target: PropertyTarget::Drawing,
                },
            ),
            (
                "designation".into(),
                ResolvedProperty {
                    value: "АБВГ.001".into(),
                    origin: PropertyOrigin::Model,
                    inherited: None,
                    default_target: PropertyTarget::Drawing,
                },
            ),
        ]);
        page.title_block_model_source = None;
        page
    }

    fn sample_preview() -> Preview {
        let preview = loaded_preview();
        Preview { pages: vec![sample_page()], fonts: preview.fonts }
    }

    fn double_click_at(harness: &mut egui_kittest::Harness<'_, (Preview, DrawingView, Option<TitleBlockEdit>)>, pos: Pos2) {
        harness.event(egui::Event::PointerMoved(pos));
        harness.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        harness.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        harness.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        harness.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        harness.run_steps(2);
    }

    #[test]
    fn title_block_double_click_opens_zooms_and_esc_cancels() {
        let preview = sample_preview();
        let tb = preview.pages[0].title_block_rect.unwrap();
        let origin_x = preview.pages[0].sheet.origin_x_mm;
        let lang = I18n::of("en");
        let colors = BTreeMap::new();

        let mut h = egui_kittest::Harness::builder().with_size([960.0, 640.0]).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, (preview, view, committed): &mut (Preview, DrawingView, Option<TitleBlockEdit>)| {
                if let Some(DrawingAction::EditTitleBlock(edit)) = preview.show(ui, view, &colors, &lang, |_, _| false) {
                    *committed = Some(*edit);
                }
            },
            (preview, DrawingView::default(), None),
        );
        h.run_steps(2);

        let before_scale = h.state().1.canvas.scale;
        let viewport = h.ctx.content_rect();
        // Click inside cell (0, 1) which is "{title}".
        let target_mm = [origin_x + tb[0] + 45.0, tb[1] + 15.0];
        let click_pos = h.state().1.canvas.screen(viewport, target_mm);
        double_click_at(&mut h, click_pos);

        assert!(h.state().1.title_block_editor.is_some(), "double-click inside title block opens editor");
        let zoomed_scale = h.state().1.canvas.scale;
        assert!(zoomed_scale > before_scale * 1.2, "editor zooms in on title block ({zoomed_scale} vs {before_scale})");
        assert_eq!(h.state().1.title_block_editor.as_ref().unwrap().active_cell(), Some((0, 1)));
        assert_eq!(h.state().1.title_block_editor.as_ref().unwrap().active_text(), "Втулка");

        // Escape cancels without committing and restores canvas scale.
        h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
        h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE });
        h.run_steps(2);
        assert!(h.state().1.title_block_editor.is_none());
        assert!(h.state().2.is_none(), "Esc must not commit");
        assert!((h.state().1.canvas.scale - before_scale).abs() < 1e-6, "Esc restores previous canvas scale");
    }

    #[test]
    fn title_block_edit_symbol_height_and_commit() {
        let preview = sample_preview();
        let tb = preview.pages[0].title_block_rect.unwrap();
        let origin_x = preview.pages[0].sheet.origin_x_mm;
        let lang = I18n::of("en");
        let colors = BTreeMap::new();

        let mut h = egui_kittest::Harness::builder().with_size([960.0, 640.0]).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, (preview, view, committed): &mut (Preview, DrawingView, Option<TitleBlockEdit>)| {
                if let Some(DrawingAction::EditTitleBlock(edit)) = preview.show(ui, view, &colors, &lang, |_, _| false) {
                    *committed = Some(*edit);
                }
            },
            (preview, DrawingView::default(), None),
        );
        h.run_steps(2);

        let before_scale = h.state().1.canvas.scale;
        let viewport = h.ctx.content_rect();
        // Double-click static header (0, 0) "Разраб." -> falls back to first editable cell (0, 1) "{title}".
        let header_mm = [origin_x + tb[0] + 10.0, tb[1] + 15.0];
        let header_pos = h.state().1.canvas.screen(viewport, header_mm);
        double_click_at(&mut h, header_pos);
        assert_eq!(h.state().1.title_block_editor.as_ref().unwrap().active_cell(), Some((0, 1)));

        // Type text and insert quick symbol ⌀.
        h.event(egui::Event::Text(" 20".into()));
        h.run_steps(1);
        h.get_by_label("⌀").click();
        h.run_steps(1);

        // Select font height 5.0 mm.
        h.get_by_value("Auto").click();
        h.run_steps(1);
        h.get_by_label("5.0 mm").click();
        h.run_steps(1);

        // Commit via Done button.
        h.get_by_label("Done").click();
        h.run_steps(2);

        assert!(h.state().1.title_block_editor.is_none());
        assert!((h.state().1.canvas.scale - before_scale).abs() < 1e-6);
        let edit = h.state().2.clone().expect("commit must produce TitleBlockEdit");
        let new_title = edit.drawing_set.get("title").expect("title routed to drawing_set");
        assert!(new_title.contains("20"), "expected edited text in title: {new_title}");
        assert!(new_title.contains('⌀'), "expected inserted symbol in title: {new_title}");
        let ov = edit.cell_overrides.get(&title_cell_override_key(0, 1)).expect("style override saved");
        assert_eq!(ov.height_mm, Some(5.0));
    }

    #[test]
    fn title_block_reset_restores_inheritance_and_clears_override() {
        let mut page = sample_page();
        page.title_block_overrides.insert(title_cell_override_key(0, 1), TitleCellOverride { height_mm: Some(7.0), ..TitleCellOverride::default() });
        let mut canvas = Canvas::default();
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        canvas.fit([210.0, 297.0], viewport);
        let mut editor = TitleBlockEditor::open(&page, false, &mut canvas, viewport, Pos2::ZERO).unwrap();
        assert_eq!(editor.active_cell(), Some((0, 1)));
        editor.reset_active_cell();
        let edit = editor.build_edit();
        assert!(edit.drawing_remove.contains(&"title".to_string()));
        assert!(!edit.cell_overrides.contains_key(&title_cell_override_key(0, 1)));
        assert_eq!(editor.active_text(), "Базовая втулка");
    }

    #[test]
    fn title_block_editable_cells_exclude_static_headers() {
        let page = sample_page();
        let mut canvas = Canvas::default();
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        canvas.fit([210.0, 297.0], viewport);
        let editor = TitleBlockEditor::open(&page, false, &mut canvas, viewport, Pos2::ZERO).unwrap();
        let cells = editor.layout_cells(&canvas, viewport);
        let is_editable = |r, c| cells.iter().find(|cell| cell.row == r && cell.col == c).unwrap().editable;
        assert!(!is_editable(0, 0), "static header 'Разраб.' must not be editable");
        assert!(is_editable(0, 1), "single placeholder '{{title}}' must be editable");
        assert!(is_editable(1, 0), "uncovered empty cell must be editable");
        assert!(is_editable(1, 1), "compound placeholder 'Лист {{sheet}}' must be editable");
        assert!(is_editable(1, 2), "explicit empty cell must be editable");
    }
}
