//! Drawing sheets, standard templates, borders and title blocks (D378, D379).
//!
//! No standard constants (ESKD, ISO, ASME) are hardcoded in this module: sheet sizes, multiples,
//! margins, stroke weights, title blocks (e.g. forms 1, 2, 2a) and side stamps are loaded from
//! JSON standard templates (`library/drawing/*.json`).
//!
//! Sheet coordinates are in millimetres with origin `(0, 0)` at the bottom-left corner of the
//! sheet, `+X` right and `+Y` up (matching CAD and PDF coordinates).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub use mcadr_bends::BendTableAngleMode;
use mcadr_table::{Piece, Span, Table, layout_merged, pieces, place};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dimension::{DiameterStyle, LinearDirection, RadiusStyle};
use crate::font::{FontError, FontFace, FontStore, Slant, TextStyle};
use crate::rich_text::{RichText, layout_rich_text};

/// A rectangle in sheet coordinates (mm, origin at bottom-left, `+Y` up).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SheetRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Sheet orientation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Portrait,
    Landscape,
}

/// Horizontal alignment of text inside a cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// Semantic stroke weight of a drawing line (widths in mm come from the standard template).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StrokeKind {
    Thick,
    Thin,
}

/// Where a side stamp table is anchored relative to the sheet frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StampAnchor {
    FrameBottomRightInside,
    FrameBottomLeftOutside,
    FrameTopLeftInside,
}

/// Errors produced when loading a standard template or laying out a sheet.
#[derive(Clone, Debug, PartialEq)]
pub enum SheetError {
    Json(String),
    InvalidTemplate(String),
    UnknownFormat(String),
    UnknownTitleBlock(String),
    Font(FontError),
}

impl fmt::Display for SheetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(msg) => write!(f, "invalid drawing standard JSON: {msg}"),
            Self::InvalidTemplate(msg) => write!(f, "invalid drawing standard template: {msg}"),
            Self::UnknownFormat(name) => write!(f, "unknown sheet format `{name}`"),
            Self::UnknownTitleBlock(name) => write!(f, "unknown title block `{name}`"),
            Self::Font(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for SheetError {}

impl From<FontError> for SheetError {
    fn from(value: FontError) -> Self {
        Self::Font(value)
    }
}

/// Margins from the sheet outer edge to the inner drawing frame, in millimetres.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Margins {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Margins {
    pub fn is_valid(&self) -> bool {
        [self.left, self.top, self.right, self.bottom].into_iter().all(|v| v.is_finite() && v >= 0.0)
    }
}

/// Line thicknesses in millimetres defined by the standard.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Strokes {
    pub thick: f64,
    pub thin: f64,
}

impl Strokes {
    pub fn width_mm(&self, kind: StrokeKind) -> f64 {
        match kind {
            StrokeKind::Thick => self.thick,
            StrokeKind::Thin => self.thin,
        }
    }
}

/// Default text parameters for a standard template.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DefaultText {
    pub font: String,
    #[serde(default)]
    pub slant: Slant,
    #[serde(default)]
    pub bold: bool,
    pub height_mm: f64,
    #[serde(default = "default_one")]
    pub width_factor: f64,
    #[serde(default = "default_min_width_factor")]
    pub min_width_factor: f64,
}

impl DefaultText {
    pub fn is_valid(&self) -> bool {
        !self.font.trim().is_empty()
            && self.height_mm.is_finite()
            && self.height_mm > 0.0
            && self.width_factor.is_finite()
            && self.width_factor > 0.0
            && self.min_width_factor.is_finite()
            && self.min_width_factor > 0.0
            && self.min_width_factor <= self.width_factor
    }
}

fn default_one() -> f64 {
    1.0
}

fn default_view_gap_mm() -> f64 {
    10.0
}

fn default_min_width_factor() -> f64 {
    0.65
}

fn default_span() -> usize {
    1
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

fn is_zero_f64(value: &f64) -> bool {
    *value == 0.0
}

/// Style-driven cell border weight resolved through the drawing standard (no local mm overrides).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BorderStyle {
    None,
    Thin,
    Thick,
}

impl BorderStyle {
    fn to_stroke_kind(self) -> Option<StrokeKind> {
        match self {
            Self::None => None,
            Self::Thin => Some(StrokeKind::Thin),
            Self::Thick => Some(StrokeKind::Thick),
        }
    }
}

/// Per-edge border overrides for a table cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CellBorders {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<BorderStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom: Option<BorderStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<BorderStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<BorderStyle>,
}

impl CellBorders {
    pub fn is_empty(&self) -> bool {
        self.top.is_none() && self.bottom.is_none() && self.left.is_none() && self.right.is_none()
    }
}

/// Fixed view centres on paper (D456). Aligned projections share one coordinate.
/// The first two entries are the main view's X and Y. The remaining entries
/// are the side view's X and/or the top view's Y, in that order.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewCenters {
    pub single: [f64; 2],
    pub horizontal: [f64; 3],
    pub vertical: [f64; 3],
    pub triple: [f64; 4],
}

impl ViewCenters {
    fn valid(self, [w, h]: [f64; 2]) -> bool {
        let inside = |[x, y]: [f64; 2]| x > 0. && x < w && y > 0. && y < h;
        let [hx, hy, right] = self.horizontal;
        let [vx, vy, below] = self.vertical;
        let [x, y, side, top] = self.triple;
        inside(self.single)
            && inside([hx, hy])
            && hx < right
            && right < w
            && inside([vx, vy])
            && below > 0.
            && below < vy
            && inside([x, y])
            && inside([side, top])
            && x < side
            && top < y
    }
}

/// A base sheet format (e.g. A4 = 210 × 297 mm).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FormatSpec {
    pub short_mm: f64,
    pub long_mm: f64,
    pub default_orientation: Orientation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portrait_centers: Option<ViewCenters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landscape_centers: Option<ViewCenters>,
}

impl FormatSpec {
    pub fn centers(&self, orientation: Option<Orientation>) -> Option<ViewCenters> {
        match orientation.unwrap_or(self.default_orientation) {
            Orientation::Portrait => self.portrait_centers,
            Orientation::Landscape => self.landscape_centers,
        }
    }
}

/// Rule for derived multiple formats of a base format (e.g. `A4x3`..`A4x9`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MultipleRule {
    pub min: u32,
    pub max: u32,
    pub default_orientation: Orientation,
}

/// Configuration of multiple formats in a standard template.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MultiplesSpec {
    pub separator: String,
    #[serde(default)]
    pub rules: BTreeMap<String, MultipleRule>,
}

/// A horizontal grid segment inside a table that uses the thin stroke width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ThinHorizontal {
    pub row: usize,
    pub col_start: usize,
    pub col_end: usize,
}

/// A thin vertical run along a column boundary, between two row boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ThinVertical {
    pub col: usize,
    pub row_start: usize,
    pub row_end: usize,
}

/// One cell of a title block or side stamp template.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CellTemplate {
    pub row: usize,
    pub col: usize,
    #[serde(default = "default_span")]
    pub row_span: usize,
    #[serde(default = "default_span")]
    pub col_span: usize,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rich: Option<RichText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub borders: Option<CellBorders>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slant: Option<Slant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_factor: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_width_factor: Option<f64>,
    #[serde(default)]
    pub align: Align,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub angle_deg: f64,
}

impl CellTemplate {
    /// A single unmerged cell with the standard's default text style.
    pub fn empty(row: usize, col: usize) -> Self {
        Self {
            row,
            col,
            row_span: 1,
            col_span: 1,
            text: String::new(),
            rich: None,
            borders: None,
            height_mm: None,
            slant: None,
            bold: None,
            width_factor: None,
            min_width_factor: None,
            align: Align::Left,
            angle_deg: 0.0,
        }
    }
}

/// A grid-based table template for a title block or side stamp.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TableTemplate {
    pub columns_mm: Vec<f64>,
    pub rows_mm: Vec<f64>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub header_rows: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_merge: bool,
    #[serde(default)]
    pub thin_h: Vec<ThinHorizontal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thin_v: Vec<ThinVertical>,
    #[serde(default)]
    pub cells: Vec<CellTemplate>,
}

impl TableTemplate {
    pub fn total_width_mm(&self) -> f64 {
        self.columns_mm.iter().copied().sum()
    }

    pub fn total_height_mm(&self) -> f64 {
        self.rows_mm.iter().copied().sum()
    }

    /// Merge adjacent identical non-empty cell texts into rectangular spans separately within
    /// the header (`0..header_rows`) and body (`header_rows..rows_mm.len()`) regions.
    ///
    /// Empty/whitespace-only cells and rich-text cells are not merged with neighbors, and spans
    /// never cross the header/body boundary. Pre-existing multi-cell spans are preserved intact.
    pub fn merge_adjacent_cells(&mut self) {
        let rows = self.rows_mm.len();
        let cols = self.columns_mm.len();
        if rows == 0 || cols == 0 || self.cells.is_empty() {
            return;
        }
        let header_rows = self.header_rows.min(rows);
        let mut grid: Vec<Option<CellTemplate>> = vec![None; rows * cols];
        let mut claimed = vec![false; rows * cols];
        let mut merged = Vec::with_capacity(self.cells.len());

        // Keep pre-existing multi-cell spans intact (without crossing the header/body boundary)
        // and place 1×1 cells into the grid for deterministic merging.
        for cell in self.cells.drain(..) {
            if cell.row >= rows || cell.col >= cols || cell.row_span == 0 || cell.col_span == 0 {
                merged.push(cell);
                continue;
            }
            let r_end = (cell.row + cell.row_span).min(rows);
            let c_end = (cell.col + cell.col_span).min(cols);
            if cell.row_span > 1 || cell.col_span > 1 {
                let mut overlap = false;
                for r in cell.row..r_end {
                    for c in cell.col..c_end {
                        if claimed[r * cols + c] {
                            overlap = true;
                        }
                    }
                }
                if !overlap {
                    for r in cell.row..r_end {
                        for c in cell.col..c_end {
                            claimed[r * cols + c] = true;
                            grid[r * cols + c] = None;
                        }
                    }
                }
                merged.push(cell);
                continue;
            }
            let idx = cell.row * cols + cell.col;
            if !claimed[idx] {
                grid[idx] = Some(cell);
            }
        }

        for (r_start, r_end) in [(0, header_rows), (header_rows, rows)] {
            for r in r_start..r_end {
                for c in 0..cols {
                    let idx = r * cols + c;
                    if claimed[idx] {
                        continue;
                    }
                    let Some(mut cell) = grid[idx].take() else { continue };
                    if cell.rich.is_some() || cell.text.trim().is_empty() {
                        claimed[idx] = true;
                        cell.row = r;
                        cell.col = c;
                        cell.row_span = 1;
                        cell.col_span = 1;
                        merged.push(cell);
                        continue;
                    }
                    let mut w = 1usize;
                    while c + w < cols {
                        let next = r * cols + (c + w);
                        if claimed[next] {
                            break;
                        }
                        match grid[next].as_ref() {
                            Some(other) if other.rich.is_none() && other.text == cell.text => w += 1,
                            _ => break,
                        }
                    }
                    let mut h = 1usize;
                    while r + h < r_end {
                        let row_matches = (c..c + w).all(|cc| {
                            let next = (r + h) * cols + cc;
                            if claimed[next] {
                                return false;
                            }
                            matches!(grid[next].as_ref(), Some(other) if other.rich.is_none() && other.text == cell.text)
                        });
                        if row_matches {
                            h += 1;
                        } else {
                            break;
                        }
                    }
                    for rr in r..r + h {
                        for cc in c..c + w {
                            let slot = rr * cols + cc;
                            claimed[slot] = true;
                            grid[slot] = None;
                        }
                    }
                    cell.row = r;
                    cell.col = c;
                    cell.row_span = h;
                    cell.col_span = w;
                    merged.push(cell);
                }
            }
        }

        merged.sort_unstable_by_key(|c| (c.row, c.col));
        self.cells = merged;
    }
}

/// Default Macros-compatible bend table template (12 columns totaling 185 mm, 3 header rows of
/// 6 mm merged via [`TableTemplate::merge_adjacent_cells`], and 1 body template row of 6 mm with
/// semantic placeholders).
pub fn default_bend_table_template() -> TableTemplate {
    let header_grid: [[&str; 12]; 3] = [
        [
            "№ сгиба",
            "Направление",
            "Угол сгиба, °",
            "R сгиба, мм",
            "Код оборудования",
            "Инструмент",
            "Инструмент",
            "Инструмент",
            "Инструмент",
            "Инструмент",
            "Инструмент",
            "Примеч.",
        ],
        [
            "№ сгиба",
            "Направление",
            "Угол сгиба, °",
            "R сгиба, мм",
            "Код оборудования",
            "Матрица",
            "Матрица",
            "Матрица",
            "Пуансон",
            "Пуансон",
            "L, мм",
            "Примеч.",
        ],
        [
            "№ сгиба",
            "Направление",
            "Угол сгиба, °",
            "R сгиба, мм",
            "Код оборудования",
            "Угол, °",
            "R, мм",
            "B, мм",
            "Угол, °",
            "R, мм",
            "L, мм",
            "Примеч.",
        ],
    ];
    let fields: [&str; 12] = [
        "{order}",
        "{direction}",
        "{angle}",
        "{radius}",
        "{equipment}",
        "{die_angle}",
        "{die_radius}",
        "{die_b}",
        "{punch_angle}",
        "{punch_radius}",
        "{length}",
        "{note}",
    ];
    let make_cell = |row: usize, col: usize, text: &str| CellTemplate {
        row,
        col,
        row_span: 1,
        col_span: 1,
        text: text.to_string(),
        rich: None,
        borders: None,
        height_mm: Some(2.5),
        slant: Some(Slant::Slanted),
        bold: None,
        width_factor: None,
        min_width_factor: None,
        align: Align::Center,
        angle_deg: 0.0,
    };
    let mut cells = Vec::with_capacity(48);
    for (r, row) in header_grid.iter().enumerate() {
        for (c, &text) in row.iter().enumerate() {
            cells.push(make_cell(r, c, text));
        }
    }
    for (c, &field) in fields.iter().enumerate() {
        cells.push(make_cell(3, c, field));
    }
    let mut table = TableTemplate {
        columns_mm: vec![14.0, 15.0, 14.0, 15.0, 14.0, 15.0, 14.0, 15.0, 14.0, 15.0, 15.0, 25.0],
        rows_mm: vec![6.0, 6.0, 6.0, 6.0],
        header_rows: 3,
        auto_merge: true,
        thin_h: vec![ThinHorizontal { row: 4, col_start: 0, col_end: 12 }],
        thin_v: Vec::new(),
        cells,
    };
    table.merge_adjacent_cells();
    table
}

/// An additional stamp placed relative to the sheet frame (e.g. left filing margin or rotated
/// top-left designation).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SideStampTemplate {
    pub name: String,
    pub anchor: StampAnchor,
    #[serde(default)]
    pub rotation_deg: f64,
    pub table: TableTemplate,
}

/// Shape of a linear dimension arrowhead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DimensionArrow {
    #[default]
    FilledTriangle,
    OutlineTriangle,
}

/// Replacement for arrowheads in tight dimension chains (GOST 2.307-2011 cl. 5.22, figs. 27-28).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChainTightEnd {
    #[default]
    Dot,
    Tick,
}

/// Ending shape for callout leader lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LeaderEnding {
    #[default]
    Arrow,
    Dot,
    None,
}

/// How a bend callout on a flat pattern shows the bend direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BendCalloutDirectionMode {
    /// Show only the bend order number.
    #[default]
    None,
    /// Append an up/down arrow: `1 ↑` / `1 ↓`.
    Arrow,
    /// Append direction text: `1 (вверх)` / `1 (вниз)`.
    Text,
}

/// Appearance of linear dimensions in sheet millimetres.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DimensionStyle {
    pub bold: bool,
    pub arrow_length_mm: f64,
    pub arrow_width_mm: f64,
    pub arrow: DimensionArrow,
    pub first_offset_mm: f64,
    pub spacing_mm: f64,
    pub extension_mm: Option<f64>,
    pub extension_gap_mm: f64,
    pub text_gap_mm: Option<f64>,
    pub text_side_gap_mm: Option<f64>,
    pub arrow_gap_mm: Option<f64>,
    pub outside_arrow_tail_mm: Option<f64>,
    pub outside_text_offset_mm: Option<f64>,
    pub outside_line_overrun_mm: Option<f64>,
    pub broken_past_center_mm: Option<f64>,
    pub chain_tight_end: ChainTightEnd,
    pub dot_diameter_mm: Option<f64>,
    pub stagger_gap_mm: Option<f64>,
    pub shelf_angle_deg: f64,
    pub leader_angle_deg: f64,
    pub decimals: u8,
    pub rounding_mm: Option<f64>,
}

impl DimensionStyle {
    pub fn first_offset(self) -> f64 {
        self.first_offset_mm
    }

    pub fn extension(self, height: f64) -> f64 {
        self.extension_mm.unwrap_or_else(|| crate::dimension::extension_overrun_mm(height))
    }

    pub fn text_gap(self, height: f64) -> f64 {
        self.text_gap_mm.unwrap_or_else(|| crate::dimension::text_gap_mm(height))
    }

    pub fn text_side_gap(self, height: f64) -> f64 {
        self.text_side_gap_mm.unwrap_or_else(|| self.text_gap(height))
    }

    pub fn outside_arrow_tail(self) -> f64 {
        self.outside_arrow_tail_mm.unwrap_or(self.arrow_length_mm)
    }

    pub fn outside_text_offset(self, height: f64) -> f64 {
        self.outside_text_offset_mm.unwrap_or_else(|| self.text_side_gap(height))
    }

    pub fn outside_line_overrun(self, height: f64) -> f64 {
        self.outside_line_overrun_mm.unwrap_or_else(|| self.text_side_gap(height).max(1.5))
    }

    pub fn broken_past_center(self) -> f64 {
        self.broken_past_center_mm.unwrap_or(2.0 * self.arrow_length_mm)
    }

    pub fn dot_diameter(self) -> f64 {
        self.dot_diameter_mm.unwrap_or(self.arrow_width_mm)
    }

    pub fn tick_length(self) -> f64 {
        self.dot_diameter_mm.unwrap_or(self.arrow_length_mm)
    }

    pub fn stagger_gap(self, height: f64) -> f64 {
        self.stagger_gap_mm.unwrap_or(3.0 * height)
    }

    pub fn arrow_gap(self) -> f64 {
        self.arrow_gap_mm.unwrap_or(self.arrow_width_mm)
    }

    /// Apex angle of the arrowhead triangle in degrees.
    pub fn arrow_angle_deg(self) -> f64 {
        2.0 * libm::atan2(self.arrow_width_mm * 0.5, self.arrow_length_mm).to_degrees()
    }

    /// Round the displayed length only, never the underlying measurement.
    pub fn format_length(self, value: f64) -> String {
        let value = self.rounding_mm.map_or(value, |step| {
            let rounded = (value / step).round() * step;
            if rounded.is_finite() { rounded } else { value }
        });
        let digits = usize::from(self.decimals.min(6));
        let text = format!("{value:.digits$}");
        let trimmed = if digits == 0 { text.as_str() } else { text.trim_end_matches('0').trim_end_matches('.') };
        if trimmed == "-0" { "0".into() } else { trimmed.replace('.', ",") }
    }

    pub fn valid_rules(self) -> bool {
        let positive = |n: f64| n.is_finite() && n > 0.0;
        let non_negative = |n: f64| n.is_finite() && n >= 0.0;
        [self.first_offset_mm, self.spacing_mm].into_iter().all(positive)
            && non_negative(self.extension_gap_mm)
            && [
                self.extension_mm,
                self.text_side_gap_mm,
                self.arrow_gap_mm,
                self.outside_arrow_tail_mm,
                self.outside_text_offset_mm,
                self.outside_line_overrun_mm,
                self.stagger_gap_mm,
            ]
            .into_iter()
            .flatten()
            .all(non_negative)
            && [self.text_gap_mm, self.broken_past_center_mm, self.dot_diameter_mm, self.rounding_mm].into_iter().flatten().all(positive)
            && self.shelf_angle_deg > 0.0
            && self.shelf_angle_deg < 90.0
            && self.leader_angle_deg > 30.0
            && self.leader_angle_deg < 90.0
            && self.decimals <= 6
    }

    /// Leave the specified clear span between arrow bases.
    /// Minimum dimension-line span that can carry both arrows inside: the arrow bodies
    /// plus a visible gap between their bases (GOST 2.307-2011, short dimensions put
    /// their arrows outside the extension lines).
    pub fn min_inside_span_mm(self) -> f64 {
        2.0 * self.arrow_length_mm + 2.0 * self.arrow_gap()
    }

    pub fn valid_arrow_size(self) -> bool {
        [self.arrow_length_mm, self.arrow_width_mm].into_iter().all(|size| size.is_finite() && size > 0.0)
    }
}

impl Default for DimensionStyle {
    fn default() -> Self {
        Self {
            bold: true,
            arrow_length_mm: 2.5,
            arrow_width_mm: 1.0,
            arrow: DimensionArrow::default(),
            first_offset_mm: 10.0,
            spacing_mm: 7.0,
            extension_mm: None,
            extension_gap_mm: 0.0,
            text_gap_mm: None,
            text_side_gap_mm: None,
            arrow_gap_mm: None,
            outside_arrow_tail_mm: None,
            outside_text_offset_mm: None,
            outside_line_overrun_mm: None,
            broken_past_center_mm: None,
            chain_tight_end: ChainTightEnd::default(),
            dot_diameter_mm: None,
            stagger_gap_mm: None,
            shelf_angle_deg: 60.0,
            leader_angle_deg: 45.0,
            decimals: 2,
            rounding_mm: None,
        }
    }
}

/// Rules of the smart dimension tool: candidate priority, orientation zones and defaults.
///
/// Placement offsets reuse [`DimensionStyle::first_offset_mm`] and [`DimensionStyle::spacing_mm`].
/// All values have ESKD defaults and load from older standards without the field.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SmartDimensionRules {
    /// Half-angle of the cursor zone along the measured direction, degrees.
    pub direction_zone_deg: f64,
    /// Direction chosen when the cursor is exactly at the midpoint of a diagonal span.
    pub zero_offset_direction: LinearDirection,
    /// Canonicalize an exactly horizontal or vertical span regardless of the cursor.
    pub canonical_axis_edges: bool,
    /// Offer a chamfer dimension for a chamfer edge.
    pub chamfer_candidate: bool,
    /// Offer the linear alternative for a chamfer edge (ambiguity for Tab).
    pub chamfer_linear_alternative: bool,
    /// Put chamfer before linear in the candidate order.
    pub chamfer_before_linear: bool,
    /// Dimension a cylinder side silhouette by its diameter.
    pub cylinder_silhouette_diameter: bool,
    /// Dimension an arc by its radius.
    pub arc_radius: bool,
    /// Dimension a full circle by its diameter.
    pub circle_diameter: bool,
    /// Dimension two parallel edges by the distance between them.
    pub parallel_edges_distance: bool,
    /// Dimension two non-parallel edges by their angle.
    pub nonparallel_edges_angle: bool,
    /// Diameter style of a full circle.
    pub circle_diameter_style: DiameterStyle,
    /// Diameter style of a side-view cylinder silhouette.
    pub cylinder_diameter_style: DiameterStyle,
    /// Radius style of an arc.
    pub radius_style: RadiusStyle,
    /// Omit the chamfer leg threshold (restore the corner) when placing.
    pub chamfer_omitted: bool,
    /// Keep the tool active after placing a dimension.
    pub keep_active_after_placement: bool,
    /// Replace the first pick with a pair when a second geometry is clicked.
    pub switch_to_pair_on_second_click: bool,
    /// Cycle candidates with Tab only when more than one candidate exists.
    pub tab_only_on_ambiguity: bool,
}

impl SmartDimensionRules {
    pub fn valid(&self) -> bool {
        self.direction_zone_deg.is_finite()
            && (0.0..=45.0).contains(&self.direction_zone_deg)
            && matches!(self.cylinder_diameter_style, DiameterStyle::Outside | DiameterStyle::Stepped | DiameterStyle::Broken)
    }
}

impl Default for SmartDimensionRules {
    fn default() -> Self {
        Self {
            direction_zone_deg: 15.0,
            zero_offset_direction: LinearDirection::Horizontal,
            canonical_axis_edges: true,
            chamfer_candidate: true,
            chamfer_linear_alternative: true,
            chamfer_before_linear: true,
            cylinder_silhouette_diameter: true,
            arc_radius: true,
            circle_diameter: true,
            parallel_edges_distance: true,
            nonparallel_edges_angle: true,
            circle_diameter_style: DiameterStyle::Inside,
            cylinder_diameter_style: DiameterStyle::Outside,
            radius_style: RadiusStyle::Short,
            chamfer_omitted: false,
            keep_active_after_placement: true,
            switch_to_pair_on_second_click: true,
            tab_only_on_ambiguity: true,
        }
    }
}

/// Appearance of callout leaders and shelves in sheet millimetres.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LeaderStyle {
    pub text_gap_mm: Option<f64>,
    pub shelf_overrun_left_mm: Option<f64>,
    pub shelf_overrun_right_mm: Option<f64>,
    pub min_shelf_length_mm: f64,
    pub ending: LeaderEnding,
    /// Ending shape for bend order callouts on flat pattern views (`None` by default).
    #[serde(default = "LeaderStyle::default_bend_ending")]
    pub bend_ending: LeaderEnding,
    /// Direction indication shown after the bend order in a flat pattern callout.
    #[serde(default)]
    pub bend_direction_on_callout: BendCalloutDirectionMode,
    /// Show the `ЛС (N)` bend callout on a flat pattern view.
    #[serde(default = "LeaderStyle::default_bend_show_ls_callout")]
    pub bend_show_ls_callout: bool,
    /// Angle convention used in bend tables.
    #[serde(default)]
    pub bend_table_angle_mode: BendTableAngleMode,
    pub dot_diameter_mm: Option<f64>,
    /// Default ending for leaders attached to a contour or edge (GOST 2.316).
    #[serde(default)]
    pub contour_ending: LeaderEnding,
    /// Default ending for leaders attached to a surface or point (GOST 2.316).
    #[serde(default = "LeaderStyle::default_surface_ending")]
    pub surface_ending: LeaderEnding,
    /// Gap between the shelf and text below it; falls back to [`LeaderStyle::text_gap`].
    #[serde(default)]
    pub below_text_gap_mm: Option<f64>,
    /// Baseline spacing factor for multiline callout text (strictly greater than 1).
    #[serde(default = "LeaderStyle::default_line_spacing_factor")]
    pub line_spacing_factor: f64,
    /// Font height multiplier for the first line of a positional callout.
    #[serde(default = "LeaderStyle::default_position_text_scale")]
    pub position_text_scale: f64,
}

impl LeaderStyle {
    const fn default_bend_ending() -> LeaderEnding {
        LeaderEnding::None
    }

    const fn default_bend_show_ls_callout() -> bool {
        true
    }

    const fn default_surface_ending() -> LeaderEnding {
        LeaderEnding::Dot
    }

    const fn default_line_spacing_factor() -> f64 {
        1.35
    }

    const fn default_position_text_scale() -> f64 {
        1.4
    }

    pub fn text_gap(self, height: f64) -> f64 {
        self.text_gap_mm.unwrap_or_else(|| crate::dimension::text_gap_mm(height))
    }

    pub fn below_text_gap(self, height: f64) -> f64 {
        self.below_text_gap_mm.unwrap_or_else(|| self.text_gap(height))
    }

    pub fn shelf_overrun_left(self, height: f64) -> f64 {
        self.shelf_overrun_left_mm.unwrap_or_else(|| self.text_gap(height).max(1.0))
    }

    pub fn shelf_overrun_right(self, height: f64) -> f64 {
        self.shelf_overrun_right_mm.unwrap_or_else(|| self.text_gap(height).max(1.0))
    }

    pub fn dot_diameter(self, fallback_mm: f64) -> f64 {
        self.dot_diameter_mm.unwrap_or(fallback_mm)
    }

    pub fn valid(self) -> bool {
        let positive = |n: f64| n.is_finite() && n > 0.0;
        let non_negative = |n: f64| n.is_finite() && n >= 0.0;
        [self.text_gap_mm, self.dot_diameter_mm, self.below_text_gap_mm].into_iter().flatten().all(positive)
            && [self.shelf_overrun_left_mm, self.shelf_overrun_right_mm].into_iter().flatten().all(non_negative)
            && non_negative(self.min_shelf_length_mm)
            && self.line_spacing_factor.is_finite()
            && self.line_spacing_factor > 1.0
            && self.position_text_scale.is_finite()
            && self.position_text_scale >= 1.0
    }
}

impl Default for LeaderStyle {
    fn default() -> Self {
        Self {
            text_gap_mm: None,
            shelf_overrun_left_mm: None,
            shelf_overrun_right_mm: None,
            min_shelf_length_mm: 0.0,
            ending: LeaderEnding::default(),
            bend_ending: Self::default_bend_ending(),
            bend_direction_on_callout: BendCalloutDirectionMode::default(),
            bend_show_ls_callout: Self::default_bend_show_ls_callout(),
            bend_table_angle_mode: BendTableAngleMode::default(),
            dot_diameter_mm: None,
            contour_ending: LeaderEnding::default(),
            surface_ending: Self::default_surface_ending(),
            below_text_gap_mm: None,
            line_spacing_factor: Self::default_line_spacing_factor(),
            position_text_scale: Self::default_position_text_scale(),
        }
    }
}

/// Appearance of surface roughness designations (GOST 2.309, GOST 2789).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RoughnessStyle {
    /// Layer element used for sign strokes and shelves (thin solid by default).
    pub sign_element: DrawingElement,
    /// Layer element used for designation text.
    pub text_element: DrawingElement,
    /// Font height and sign leg height multiplier relative to the sheet text height.
    pub text_height_factor: f64,
    /// Long leg height `H / h` (GOST 2.309: 1.5..3).
    pub height_ratio: f64,
    /// Gap between the shelf line and text, mm.
    pub shelf_gap_mm: f64,
    /// Horizontal shelf padding around the text and sign, mm.
    pub shelf_padding_mm: f64,
    /// Minimum horizontal shelf length, mm.
    pub min_shelf_length_mm: f64,
    /// Show the `Ra` prefix by default for Ra entries.
    pub show_ra_prefix: bool,
    /// Diameter of the `all_around` (closed contour) circle at the sign bend, mm (4..5).
    pub all_around_diameter_mm: f64,
    /// Margin of the overall roughness sign from the inner sheet frame, mm (5..10).
    pub overall_margin_mm: f64,
    /// Scale of the overall roughness sign in the top-right corner (1.5 by default).
    pub overall_scale: f64,
    /// Leader ending of a roughness callout moved onto a shelf.
    pub leader_ending: LeaderEnding,
    /// Baseline spacing factor for multiline roughness text.
    pub line_spacing_factor: f64,
}

impl Default for RoughnessStyle {
    fn default() -> Self {
        Self {
            sign_element: DrawingElement::Thin,
            text_element: DrawingElement::Text,
            text_height_factor: 1.0,
            height_ratio: 2.0,
            shelf_gap_mm: 0.8,
            shelf_padding_mm: 1.5,
            min_shelf_length_mm: 6.0,
            show_ra_prefix: true,
            all_around_diameter_mm: 4.5,
            overall_margin_mm: 8.0,
            overall_scale: 1.5,
            leader_ending: LeaderEnding::Arrow,
            line_spacing_factor: 1.35,
        }
    }
}

impl RoughnessStyle {
    pub fn valid(self) -> bool {
        self.text_height_factor.is_finite()
            && (0.5..=3.0).contains(&self.text_height_factor)
            && self.height_ratio.is_finite()
            && (1.5..=3.0).contains(&self.height_ratio)
            && self.shelf_gap_mm.is_finite()
            && (0.0..=10.0).contains(&self.shelf_gap_mm)
            && self.shelf_padding_mm.is_finite()
            && (0.0..=10.0).contains(&self.shelf_padding_mm)
            && self.min_shelf_length_mm.is_finite()
            && (0.0..=100.0).contains(&self.min_shelf_length_mm)
            && self.all_around_diameter_mm.is_finite()
            && (4.0..=5.0).contains(&self.all_around_diameter_mm)
            && self.overall_margin_mm.is_finite()
            && (5.0..=10.0).contains(&self.overall_margin_mm)
            && self.overall_scale.is_finite()
            && (1.0..=2.5).contains(&self.overall_scale)
            && self.line_spacing_factor.is_finite()
            && self.line_spacing_factor > 1.0
            && self.line_spacing_factor <= 3.0
    }
}

/// Appearance and defaults of limit deviations, fits and general tolerances (GOST 2.307-2011, 6.1-6.12).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ToleranceStyle {
    /// Deviation font height as a fraction of the nominal font height (0.7 by default).
    pub deviation_font_scale: f64,
    /// Minimum deviation font height per GOST 2.304, mm (2.5 by default).
    pub min_deviation_height_mm: f64,
    /// Display fit fields linearly (`50H11/d11`) instead of a fraction.
    pub fit_style_linear: bool,
    /// Show numerical deviations in parentheses after a tolerance field by default (cl. 6.3-6.4).
    pub default_show_numeric_in_parens: bool,
    /// Align decimal places of upper/lower deviations with trailing zeros (cl. 6.7).
    pub trailing_zero_alignment: bool,
    /// Omit deviations equal to zero (cl. 6.6).
    pub omit_zero_deviation: bool,
    /// Default general-tolerance record for technical requirements (cl. 6.1-6.2).
    pub default_general_tolerance: crate::tolerance::GeneralTolerance,
}

impl Default for ToleranceStyle {
    fn default() -> Self {
        Self {
            deviation_font_scale: 0.7,
            min_deviation_height_mm: 2.5,
            fit_style_linear: false,
            default_show_numeric_in_parens: false,
            trailing_zero_alignment: true,
            omit_zero_deviation: true,
            default_general_tolerance: crate::tolerance::GeneralTolerance::default(),
        }
    }
}

impl ToleranceStyle {
    pub fn valid(&self) -> bool {
        self.deviation_font_scale.is_finite()
            && (0.3..=1.0).contains(&self.deviation_font_scale)
            && self.min_deviation_height_mm.is_finite()
            && (1.0..=10.0).contains(&self.min_deviation_height_mm)
            && self.default_general_tolerance.is_valid()
    }
}

/// Layout mode for the coordinate and summary hole tables (GOST 2.307-2011, fig. 77).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HoleTableMode {
    #[default]
    Coordinate,
    Summary,
}

/// How hole groups are marked in the summary table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HoleSummaryMarker {
    #[default]
    Letter,
    Symbol,
}

/// Ordering of rows in a hole table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HoleTableSortOrder {
    #[default]
    ByXY,
    ByDiameterThenXY,
}

/// Conventional sign marking a hole group (GOST 2.307-2011, fig. 76, 77):
/// a circle with centreline cross and filled quadrants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HoleSummarySymbol {
    /// Upper-right quadrant filled.
    Quadrant,
    /// Right half filled (upper-right and lower-right quadrants).
    Half,
    /// Three quadrants filled, only upper-left left white.
    ThreeQuarters,
    /// Upper-left and lower-right quadrants filled.
    Diagonals,
}

/// Settings for the coordinate and summary hole tables.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HoleTableStyle {
    pub hole_table_mode: HoleTableMode,
    pub hole_summary_marker: HoleSummaryMarker,
    pub hole_show_datum_axes: bool,
    pub hole_sort_order: HoleTableSortOrder,
    pub hole_fit_stamp_width: bool,
}

impl Default for HoleTableStyle {
    fn default() -> Self {
        Self {
            hole_table_mode: HoleTableMode::Coordinate,
            hole_summary_marker: HoleSummaryMarker::Letter,
            hole_show_datum_axes: true,
            hole_sort_order: HoleTableSortOrder::ByXY,
            hole_fit_stamp_width: false,
        }
    }
}

impl HoleTableStyle {
    pub fn valid(&self) -> bool {
        true
    }
}

/// Line segments drawing a hole-summary conditional sign (GOST 2.307-2011, fig. 76, 77)
/// centred at `center`, with overall circle diameter `size` in sheet or model millimetres.
///
/// Each sign consists of a 16-gon circle, a centreline cross extending 25% beyond the circle,
/// and a dense fan of radial strokes filling the black quadrants. Segments are returned in a
/// stable order: circle, cross, then fills by quadrant (NE, SE, SW, NW).
pub fn summary_symbol_segments(symbol: HoleSummarySymbol, center: [f64; 2], size: f64) -> Vec<[[f64; 2]; 2]> {
    if !center[0].is_finite() || !center[1].is_finite() || !size.is_finite() || size <= 0.0 {
        return Vec::new();
    }
    let radius = size * 0.5;
    let point = |angle: f64, r: f64| [center[0] + libm::cos(angle) * r, center[1] + libm::sin(angle) * r];
    let mut segments = Vec::new();

    const SIDES: usize = 16;
    let vertices: Vec<[f64; 2]> = (0..SIDES)
        .map(|i| {
            let angle = std::f64::consts::TAU * i as f64 / SIDES as f64;
            point(angle, radius)
        })
        .collect();
    for i in 0..SIDES {
        segments.push([vertices[i], vertices[(i + 1) % SIDES]]);
    }

    let arm = radius * 1.25;
    segments.push([[center[0] - arm, center[1]], [center[0] + arm, center[1]]]);
    segments.push([[center[0], center[1] - arm], [center[0], center[1] + arm]]);

    const FAN_RAYS: usize = 20;
    let quadrants: &[(f64, f64)] = match symbol {
        HoleSummarySymbol::Quadrant => &[(0.0, 90.0)],
        HoleSummarySymbol::Half => &[(0.0, 90.0), (-90.0, 0.0)],
        HoleSummarySymbol::ThreeQuarters => &[(0.0, 90.0), (-90.0, 0.0), (-180.0, -90.0)],
        HoleSummarySymbol::Diagonals => &[(-90.0, 0.0), (90.0, 180.0)],
    };
    for &(start_deg, end_deg) in quadrants {
        for i in 0..FAN_RAYS {
            let t = i as f64 / (FAN_RAYS - 1) as f64;
            let angle = (start_deg + (end_deg - start_deg) * t).to_radians();
            segments.push([center, point(angle, radius)]);
        }
    }
    segments
}

/// Hatching parameters for section views (GOST 2.306-68).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HatchStyle {
    /// Hatch line inclination on paper, degrees from +X; not zero.
    pub angle_deg: f64,
    /// Distance between adjacent hatch lines on paper, millimetres.
    pub step_mm: f64,
    /// Regions narrower than this are filled solid instead of hatched; zero disables filling.
    pub narrow_fill_mm: f64,
    /// Clearance kept around sheet texts and dimension numbers.
    pub text_gap_mm: f64,
}

impl Default for HatchStyle {
    fn default() -> Self {
        Self { angle_deg: 45.0, step_mm: 2.5, narrow_fill_mm: 2.0, text_gap_mm: 1.0 }
    }
}

impl HatchStyle {
    pub fn valid(&self) -> bool {
        self.angle_deg.is_finite()
            && (-89.0..=89.0).contains(&self.angle_deg)
            && self.angle_deg != 0.0
            && self.step_mm.is_finite()
            && (1.0..=10.0).contains(&self.step_mm)
            && self.narrow_fill_mm.is_finite()
            && (0.0..=5.0).contains(&self.narrow_fill_mm)
            && self.text_gap_mm.is_finite()
            && (0.0..=5.0).contains(&self.text_gap_mm)
    }
}

fn default_section_alphabet() -> String {
    "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯ".into()
}

fn default_section_excluded_letters() -> String {
    "ЙОХЪЫЬ".into()
}

fn default_bend_stroke_length_mm() -> f64 {
    6.0
}

/// Section designation parameters (GOST 2.305-2008 cl. 5.8, 6.5-6.7).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SectionMarkStyle {
    /// Length of each end stroke of the open section line on paper, millimetres.
    pub stroke_length_mm: f64,
    /// Length of each bend stroke arm at a complex section corner on paper, millimetres.
    #[serde(default = "default_bend_stroke_length_mm")]
    pub bend_stroke_length_mm: f64,
    /// Thickness of section-line strokes and arrows as a factor of the standard's thick line.
    pub stroke_width_factor: f64,
    /// Gap between the view contour and the end strokes, and between a stroke end and its arrow.
    pub offset_mm: f64,
    /// Arrowhead length along the viewing direction, millimetres.
    pub arrow_length_mm: f64,
    /// Arrowhead base width across the viewing direction, millimetres.
    pub arrow_width_mm: f64,
    /// Stem length behind the arrowhead base along the viewing direction, millimetres.
    pub arrow_stem_mm: f64,
    /// Designation letter and section-label height as a factor of the text height.
    pub letter_height_factor: f64,
    /// Uppercase letters available for section designations, in assignment order.
    #[serde(default = "default_section_alphabet")]
    pub alphabet: String,
    /// Letters excluded from section designations; letters absent from `alphabet` have no effect.
    #[serde(default = "default_section_excluded_letters")]
    pub excluded_letters: String,
}

impl Default for SectionMarkStyle {
    fn default() -> Self {
        Self {
            stroke_length_mm: 10.0,
            bend_stroke_length_mm: default_bend_stroke_length_mm(),
            stroke_width_factor: 1.5,
            offset_mm: 2.5,
            arrow_length_mm: 5.0,
            arrow_width_mm: 1.5,
            arrow_stem_mm: 5.0,
            letter_height_factor: 2.0,
            alphabet: default_section_alphabet(),
            excluded_letters: default_section_excluded_letters(),
        }
    }
}

impl SectionMarkStyle {
    /// Letters allowed for section designations, in `alphabet` order without `excluded_letters`.
    pub fn allowed_letters(&self) -> Vec<char> {
        self.alphabet.chars().filter(|letter| !self.excluded_letters.contains(*letter)).collect()
    }

    pub fn valid(&self) -> bool {
        let positive = |value: f64| value.is_finite() && value > 0.0;
        let uppercase = |letter: char| letter.is_alphabetic() && !letter.is_lowercase();
        let mut seen = BTreeSet::new();
        if !self.alphabet.chars().all(|letter| uppercase(letter) && seen.insert(letter)) {
            return false;
        }
        let mut excluded = BTreeSet::new();
        if !self.excluded_letters.chars().all(|letter| uppercase(letter) && excluded.insert(letter)) {
            return false;
        }
        self.stroke_length_mm.is_finite()
            && (8.0..=20.0).contains(&self.stroke_length_mm)
            && self.bend_stroke_length_mm.is_finite()
            && (2.0..=15.0).contains(&self.bend_stroke_length_mm)
            && positive(self.stroke_width_factor)
            && self.offset_mm.is_finite()
            && (0.0..=10.0).contains(&self.offset_mm)
            && self.offset_mm < self.stroke_length_mm
            && positive(self.arrow_length_mm)
            && positive(self.arrow_width_mm)
            && positive(self.arrow_stem_mm)
            && positive(self.letter_height_factor)
            && !self.allowed_letters().is_empty()
    }
}

/// Visual style of a long-part break boundary (GOST 2.305-2008 cl. 9.10, figs. 59–61).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PartBreakStyle {
    /// Solid wavy line connecting opposite contour edges (fig. 60).
    #[default]
    Wavy,
    /// Thin zigzag line with 2–4 mm overrun beyond contour edges (cl. 9.10a, fig. 59).
    Zigzag,
    /// Break terminated by hatch lines without an explicit boundary stroke (fig. 61).
    Hatch,
}

/// Long-part break parameters in the standard template (GOST 2.305-2008 cl. 9.10).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PartBreakSettings {
    /// Paper gap between the two brought-together halves of a broken view, millimetres.
    pub gap_mm: f64,
    /// Overrun of zigzag break lines past contour edges on paper, millimetres (cl. 9.10a: 2–4 mm).
    pub zigzag_overrun_mm: f64,
    /// Default break boundary style when a view break does not override it.
    pub default_style: PartBreakStyle,
}

impl Default for PartBreakSettings {
    fn default() -> Self {
        Self { gap_mm: 3.0, zigzag_overrun_mm: 3.0, default_style: PartBreakStyle::Wavy }
    }
}

impl PartBreakSettings {
    pub fn valid(&self) -> bool {
        self.gap_mm.is_finite()
            && (0.5..=20.0).contains(&self.gap_mm)
            && self.zigzag_overrun_mm.is_finite()
            && (2.0..=4.0).contains(&self.zigzag_overrun_mm)
    }
}

/// How bend flange lengths are dimensioned on 3D drawing views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BendFlangeDimMode {
    /// Outer flange envelope (outer face to outer face or theoretical sharp corner for non-90° bends).
    #[default]
    Outer,
    /// Inner flange length between bend tangent/inner faces.
    Inner,
}

/// Which bend angles are dimensioned automatically on 3D drawing views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BendAngleDimMode {
    /// Dimension non-90° bends and 90° bends on non-orthogonal (rotated) flanges.
    #[default]
    NonOrthogonalAndRotated,
    /// Dimension only angles that differ from 90°.
    NonOrthogonalOnly,
    /// Dimension every bend angle.
    All,
    /// Do not add bend angles automatically.
    None,
}

/// Which bend radii are dimensioned automatically on 3D drawing views.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BendRadiusDimMode {
    /// Dimension bend radii at or above `bend_radius_min_mm` (e.g. rolling).
    #[default]
    AboveThreshold,
    /// Dimension every bend radius.
    All,
    /// Do not add bend radii automatically (covered by TR / bend table).
    None,
}

/// How a multi-bend flange chain is combined with an overall dimension.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BendChainMode {
    /// Overall dimension plus an open flange chain (one closing flange omitted).
    #[default]
    OverallPlusOpenChain,
    /// Overall dimension plus all flanges with the closing one marked as reference.
    OverallPlusRefChain,
    /// Flange chain only without an overall dimension.
    ChainOnly,
}

/// Preferred orientation of a flat pattern view on a drawing sheet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlatViewOrientation {
    /// Longest side strictly horizontal (along X).
    #[default]
    Horizontal,
    /// Longest side strictly vertical (along Y).
    Vertical,
    /// Keep the flat pattern orientation from the model.
    Model,
}

/// Notes and marks for reference, approximate, tool-controlled and fitting-allowance
/// dimensions (GOST 2.307-2011, 4.11–4.15).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ReferenceDimStyle {
    /// Technical-requirement line for a single reference dimension.
    pub reference_note_single: String,
    /// Technical-requirement line for several reference dimensions.
    pub reference_note_plural: String,
    /// Technical-requirement line when every dimension on the sheet is reference.
    pub all_reference_note: String,
    /// Prefix before an approximate dimension number (GOST 2.307-2011, 4.14а).
    pub approx_symbol: String,
    /// Suffix mark for tool-controlled dimensions (GOST 2.307-2011, 4.14).
    pub tool_controlled_mark: String,
    /// Technical-requirement line for tool-controlled dimensions.
    pub tool_controlled_note: String,
    /// Suffix mark for fitting-allowance dimensions (GOST 2.307-2011, 4.14/4.15).
    pub fitting_allowance_mark: String,
    /// Technical-requirement line for fitting-allowance dimensions.
    pub fitting_allowance_note: String,
}

impl Default for ReferenceDimStyle {
    fn default() -> Self {
        Self {
            reference_note_single: "* Размер для справок".into(),
            reference_note_plural: "* Размеры для справок".into(),
            all_reference_note: "Размеры для справок".into(),
            approx_symbol: "≈".into(),
            tool_controlled_mark: "*".into(),
            tool_controlled_note: "Размер обеспечивается инструментом".into(),
            fitting_allowance_mark: "*".into(),
            fitting_allowance_note: "Размер с припуском на пригонку".into(),
        }
    }
}

impl ReferenceDimStyle {
    pub fn valid(&self) -> bool {
        let valid = |s: &str, limit: usize| !s.contains(['\n', '\r']) && s.chars().count() <= limit;
        valid(&self.reference_note_single, 160)
            && valid(&self.reference_note_plural, 160)
            && valid(&self.all_reference_note, 160)
            && valid(&self.approx_symbol, 8)
            && valid(&self.tool_controlled_mark, 8)
            && valid(&self.tool_controlled_note, 160)
            && valid(&self.fitting_allowance_mark, 8)
            && valid(&self.fitting_allowance_note, 160)
    }

    /// Numeric marks used by the vector renderer for this sheet standard.
    pub fn label_style(&self, reference_suffix: &str, all_dimensions_reference: bool) -> crate::dimension::DimensionLabelStyle {
        crate::dimension::DimensionLabelStyle {
            approx_symbol: self.approx_symbol.clone(),
            reference_suffix: reference_suffix.trim().to_owned(),
            tool_controlled_mark: self.tool_controlled_mark.clone(),
            fitting_allowance_mark: self.fitting_allowance_mark.clone(),
            all_dimensions_reference,
        }
    }
}

/// How non-intrusive norm-control hints are presented in the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NormcontrolHintMode {
    #[default]
    BadgeAndPanel,
    PanelOnly,
    Quiet,
}

/// Fallback placement chain when a roughness sign cannot sit directly on a contour (GOST 2.309).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoughnessFallbackOrder {
    /// Try an outward horizontal leader shelf first, then a contour extension line (GOST 2.309 fig. 9–10).
    #[default]
    LeaderThenExtensionLine,
    /// Try a contour extension line first, then an outward horizontal leader shelf.
    ExtensionLineThenLeader,
    /// Use an outward horizontal leader shelf only.
    LeaderOnly,
    /// Use a contour extension line only.
    ExtensionLineOnly,
}

/// Declarative drawing automation rules for symmetry axes, view bend dimensioning,
/// cross-view density/deduplication, and flat pattern auto-layout (D502).
///
/// Reuses [`StandardTemplate::view_gap_mm`] for inter-view spacing and
/// [`StandardTemplate::part_break`] for break line style and paper gap.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DrawingAutomationSettings {
    /// Automatically detect and draw symmetry axes on 3D views and flat patterns.
    pub auto_symmetry_axes: bool,
    /// Detect horizontal symmetry axis (mirror across Y).
    pub symmetry_axes_x: bool,
    /// Detect vertical symmetry axis (mirror across X).
    pub symmetry_axes_y: bool,
    /// Minimum view span on paper (mm) to place an automatic symmetry axis.
    pub symmetry_min_view_mm: f64,
    /// Omit the duplicate flange dimension when a symmetry axis covers both sides.
    pub symmetry_suppress_duplicate_flange: bool,
    /// Omit lateral offset dimensions for holes lying on a symmetry axis.
    pub symmetry_suppress_axis_hole_offset: bool,

    /// Outer vs inner flange dimensioning mode on 3D views.
    pub bend_flange_mode: BendFlangeDimMode,
    /// Policy for automatic bend angle dimensions on 3D views.
    pub bend_angle_mode: BendAngleDimMode,
    /// Policy for automatic bend radius dimensions on 3D views.
    pub bend_radius_mode: BendRadiusDimMode,
    /// Minimum inner bend radius (mm) dimensioned under [`BendRadiusDimMode::AboveThreshold`].
    pub bend_radius_min_mm: f64,
    /// Strategy for combining overall dimensions with bend flange chains.
    pub bend_chain_mode: BendChainMode,
    /// Place sheet thickness dimension on an edge/profile view.
    pub auto_thickness_dim: bool,
    /// Suffix appended to reference dimensions (overall profile, thickness, backgauge).
    pub reference_suffix: String,
    /// Suffix appended to controlled dimensions (controlled flanges and bend angles).
    pub controlled_suffix: String,
    /// Mark overall profile and thickness dimensions with `reference_suffix`.
    pub mark_overall_reference: bool,
    /// Mark bend angles with `controlled_suffix`.
    pub mark_bend_angles_controlled: bool,

    /// Maximum dimension tiers per side of a view before moving to another suitable view.
    pub max_dim_tiers_per_side: u32,
    /// Prefer placing a bend dimension on a less crowded view when cleanly visible there.
    pub prefer_less_crowded_view: bool,
    /// Suppress duplicate dimensions across all views of the same source document.
    pub deduplicate_across_views: bool,

    /// Orientation rule for flat pattern views on sheets.
    pub flat_orientation: FlatViewOrientation,
    /// Pick the largest standard ESKD scale along the short side that fits free sheet space.
    pub flat_auto_scale_by_short_side: bool,
    /// Insert automatic [`PartBreak`]s along the long side when the flat does not fit.
    pub flat_auto_break: bool,
    /// Minimum removed span on paper (mm) required to create an automatic break.
    pub break_min_cut_mm: f64,
    /// Minimum paper clearance (mm) between a break line and bends, holes, or cutouts.
    pub break_feature_clearance_mm: f64,
    /// Keep the symmetry axis and features on it unbroken (splitting into two breaks around it).
    pub break_protect_symmetry_axis: bool,
    /// Move the flat pattern to a continuation sheet when the primary sheet lacks free space.
    pub flat_overflow_to_new_sheet: bool,

    /// Pick the leader ending from the support type (contour vs surface/point) instead of `ending`.
    pub leader_auto_ending_by_target: bool,
    /// Let the leader placer move a shelf around obstacles (foundation for stage 4.3).
    pub leader_avoid_obstacles: bool,
    /// Check intersections between leader lines, shelves and dimension lines (stage 4.3).
    pub leader_check_intersections: bool,
    /// Check consistency of `*`/`**` marks with technical requirement items (stage 4.2).
    pub tt_check_reference_sync: bool,
    /// Check dangling letter references from technical requirements (stage 4.2).
    pub tt_check_letter_links: bool,
    /// Check that bend table rows stay in sync with resolved bends (stage 5).
    pub bend_check_table_sync: bool,
    /// Check that bend table angles match the end view (stage 5).
    pub bend_check_angle_match_end_view: bool,
    /// Check bend callouts for collisions with other annotations (stage 5).
    pub bend_check_callout_collisions: bool,
    /// Check that hole table rows and hole callouts stay in sync (stage 3.3).
    pub hole_check_table_sync: bool,
    /// Flag duplicate dimensions on holes listed in the hole table (stage 3.3).
    pub hole_check_duplicate_dims: bool,
    /// Check hole callouts for collisions with other sheet objects (stage 3.3).
    pub hole_check_callout_collisions: bool,
    /// Check all-reference sheet mode against the technical requirements (GOST 2.307-2011, 4.13).
    pub tt_check_all_reference_mode: bool,
    /// Check tool-controlled and fitting-allowance notes against dimensions (GOST 2.307-2011, 4.14/4.15).
    pub tt_check_tool_and_fitting_notes: bool,
    /// Flag tolerances on reference or approximate dimensions (GOST 2.307-2011, 4.13/4.14а).
    pub dim_check_approx_no_tolerance: bool,
    /// Flag tolerance fields that need numeric values in brackets (GOST 2.307-2011, 6.4) and
    /// angular dimensions with letter fields (6.5).
    pub dim_check_tolerance_fields: bool,
    /// Flag working dimensions without explicit deviations when no general tolerance is recorded (6.1).
    pub dim_check_general_tolerance: bool,
    /// Flag duplicate non-reference dimensions (allowed repeated reference marks excluded).
    pub dim_check_duplicates: bool,
    /// Flag closed linear dimension chains without a reference link (GOST 2.307-2011, 4.13).
    pub dim_check_closed_chains: bool,
    /// Flag more than one non-reference machined/unmachined link per coordinate direction (GOST 2.307-2011, 4.15).
    pub dim_check_machined_unmachined: bool,
    /// Check explicit references from technical requirements to sheet dimensions.
    pub tt_check_dimension_refs: bool,
    /// Fallback placement chain for roughness signs when direct placement is disallowed or tight (GOST 2.309).
    pub roughness_fallback_order: RoughnessFallbackOrder,
    /// Flag missing (critical) or duplicate sheet-thickness designations on sheet-metal drawings.
    pub dim_check_sheet_thickness: bool,
    /// Check overall vs local roughness for duplicate and bracketed exception ambiguity (GOST 2.309).
    pub roughness_check_overall_ambiguity: bool,
    /// Flag local roughness signs whose support binding was lost.
    pub roughness_check_lost_bindings: bool,
    /// Flag roughness sign/shelf collisions with contours, dimensions and annotations.
    pub roughness_check_collisions: bool,
    /// How norm-control hints are shown on screen.
    pub normcontrol_hint_mode: NormcontrolHintMode,
}

impl Default for DrawingAutomationSettings {
    fn default() -> Self {
        Self {
            auto_symmetry_axes: true,
            symmetry_axes_x: true,
            symmetry_axes_y: true,
            symmetry_min_view_mm: 10.0,
            symmetry_suppress_duplicate_flange: true,
            symmetry_suppress_axis_hole_offset: true,
            bend_flange_mode: BendFlangeDimMode::Outer,
            bend_angle_mode: BendAngleDimMode::NonOrthogonalAndRotated,
            bend_radius_mode: BendRadiusDimMode::AboveThreshold,
            bend_radius_min_mm: 10.0,
            bend_chain_mode: BendChainMode::OverallPlusOpenChain,
            auto_thickness_dim: true,
            reference_suffix: "*".into(),
            controlled_suffix: "**".into(),
            mark_overall_reference: true,
            mark_bend_angles_controlled: true,
            max_dim_tiers_per_side: 3,
            prefer_less_crowded_view: true,
            deduplicate_across_views: true,
            flat_orientation: FlatViewOrientation::Horizontal,
            flat_auto_scale_by_short_side: true,
            flat_auto_break: true,
            break_min_cut_mm: 10.0,
            break_feature_clearance_mm: 5.0,
            break_protect_symmetry_axis: true,
            flat_overflow_to_new_sheet: true,
            leader_auto_ending_by_target: true,
            leader_avoid_obstacles: true,
            leader_check_intersections: true,
            tt_check_reference_sync: true,
            tt_check_letter_links: true,
            bend_check_table_sync: true,
            bend_check_angle_match_end_view: true,
            bend_check_callout_collisions: true,
            hole_check_table_sync: true,
            hole_check_duplicate_dims: true,
            hole_check_callout_collisions: true,
            tt_check_all_reference_mode: true,
            tt_check_tool_and_fitting_notes: true,
            dim_check_approx_no_tolerance: true,
            dim_check_tolerance_fields: true,
            dim_check_general_tolerance: true,
            dim_check_duplicates: true,
            dim_check_closed_chains: true,
            dim_check_machined_unmachined: true,
            tt_check_dimension_refs: true,
            roughness_fallback_order: RoughnessFallbackOrder::LeaderThenExtensionLine,
            dim_check_sheet_thickness: true,
            roughness_check_overall_ambiguity: true,
            roughness_check_lost_bindings: true,
            roughness_check_collisions: true,
            normcontrol_hint_mode: NormcontrolHintMode::BadgeAndPanel,
        }
    }
}

impl DrawingAutomationSettings {
    pub fn valid(&self) -> bool {
        let valid_suffix = |s: &str| s.chars().count() <= 8 && !s.contains(['\n', '\r']);
        self.symmetry_min_view_mm.is_finite()
            && (1.0..=200.0).contains(&self.symmetry_min_view_mm)
            && self.bend_radius_min_mm.is_finite()
            && (0.1..=500.0).contains(&self.bend_radius_min_mm)
            && (1..=10).contains(&self.max_dim_tiers_per_side)
            && self.break_min_cut_mm.is_finite()
            && (1.0..=500.0).contains(&self.break_min_cut_mm)
            && self.break_feature_clearance_mm.is_finite()
            && (0.5..=50.0).contains(&self.break_feature_clearance_mm)
            && valid_suffix(&self.reference_suffix)
            && valid_suffix(&self.controlled_suffix)
    }
}

/// Interpretation selected when picking points inside an existing view in the Smart View tool (`A`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SmartViewInsideMode {
    /// Enlarged detail view (`detail`).
    Detail,
    /// Detail view cut as a section (`detail` with `as_section = true`).
    DetailSection,
    /// Local view (`local`).
    Local,
    /// Section view cut along a line (`section` / `complex_section`).
    Section,
    /// Crop / partial view break (`crop`).
    Crop,
    /// Part break shortening a long view (`breaks`).
    PartBreak,
}

impl SmartViewInsideMode {
    /// Canonical default order of inside-view modes switched by `Tab`.
    pub const ALL: [Self; 6] = [Self::Detail, Self::DetailSection, Self::Local, Self::Section, Self::Crop, Self::PartBreak];
}

/// Ordered optimal base-view anchor centers (sheet mm, origin bottom-left) for a sheet format.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FormatViewAnchors {
    pub portrait: Vec<[f64; 2]>,
    pub landscape: Vec<[f64; 2]>,
}

impl FormatViewAnchors {
    pub fn for_orientation(&self, orientation: Orientation) -> &[[f64; 2]] {
        match orientation {
            Orientation::Portrait => &self.portrait,
            Orientation::Landscape => &self.landscape,
        }
    }

    pub fn for_orientation_mut(&mut self, orientation: Orientation) -> &mut Vec<[f64; 2]> {
        match orientation {
            Orientation::Portrait => &mut self.portrait,
            Orientation::Landscape => &mut self.landscape,
        }
    }
}

/// Behavior rules and per-format optimal anchor points for the Smart View tool (`A`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SmartViewSettings {
    /// Starting mode when picking points inside a selected view.
    pub inside_default: SmartViewInsideMode,
    /// Ordered cycle of inside-view modes switched by `Tab`.
    pub inside_cycle: Vec<SmartViewInsideMode>,
    /// Keep Smart View active after placing a view for rapid chaining (`Esc` exits).
    pub stay_active_after_place: bool,
    /// Fit elongated base views to the largest ESKD scale along their short side and insert an
    /// automatic [`PartBreak`] along the long side when it exceeds the working area.
    pub fit_short_side_with_break: bool,
    /// Planned number of views on the sheet (1..=6) used to budget auto-scale space so multiple
    /// projections fit comfortably without manual rescaling.
    pub planned_view_count: u8,
    /// Standard clearance in paper mm used by `Space` auto-placement.
    pub auto_place_gap_mm: f64,
    /// Ordered base-view anchor centers (sheet mm) per format name (`A4`..`A0`).
    pub format_anchors: BTreeMap<String, FormatViewAnchors>,
}

impl Default for SmartViewSettings {
    fn default() -> Self {
        Self {
            inside_default: SmartViewInsideMode::Detail,
            inside_cycle: SmartViewInsideMode::ALL.to_vec(),
            stay_active_after_place: true,
            fit_short_side_with_break: true,
            planned_view_count: 3,
            auto_place_gap_mm: 15.0,
            format_anchors: Self::default_format_anchors(),
        }
    }
}

impl SmartViewSettings {
    /// Standard ESKD format names for default anchor presets.
    pub const STANDARD_FORMATS: [&'static str; 5] = ["A4", "A3", "A2", "A1", "A0"];

    /// Built-in ESKD optimal base-view anchor points (sheet mm) for A4–A0.
    ///
    /// Points are ordered by ESKD layout priority: upper-left main view (room for right/bottom
    /// projections), center of working area (single view), upper-center (vertical pair),
    /// upper-right, and lower-left above the title block.
    pub fn default_format_anchors() -> BTreeMap<String, FormatViewAnchors> {
        BTreeMap::from([
            (
                "A4".into(),
                FormatViewAnchors {
                    portrait: vec![[74.0, 218.0], [112.0, 176.0], [112.0, 218.0], [156.0, 218.0], [74.0, 120.0]],
                    landscape: vec![[99.0, 155.0], [156.0, 132.0], [99.0, 125.0], [227.0, 155.0], [99.0, 95.0]],
                },
            ),
            (
                "A3".into(),
                FormatViewAnchors {
                    portrait: vec![[99.0, 308.0], [156.0, 230.0], [156.0, 308.0], [227.0, 308.0], [99.0, 152.0]],
                    landscape: vec![[135.0, 218.0], [218.0, 176.0], [135.0, 168.0], [320.0, 218.0], [135.0, 119.0]],
                },
            ),
            (
                "A2".into(),
                FormatViewAnchors {
                    portrait: vec![[135.0, 435.0], [218.0, 317.0], [218.0, 435.0], [320.0, 435.0], [135.0, 199.0]],
                    landscape: vec![[185.0, 308.0], [304.0, 230.0], [185.0, 230.0], [452.0, 308.0], [185.0, 152.0]],
                },
            ),
            (
                "A1".into(),
                FormatViewAnchors {
                    portrait: vec![[185.0, 616.0], [304.0, 440.0], [304.0, 616.0], [452.0, 616.0], [185.0, 265.0]],
                    landscape: vec![[257.0, 435.0], [428.0, 317.0], [257.0, 317.0], [640.0, 435.0], [257.0, 199.0]],
                },
            ),
            (
                "A0".into(),
                FormatViewAnchors {
                    portrait: vec![[257.0, 870.0], [428.0, 614.0], [428.0, 870.0], [640.0, 870.0], [257.0, 359.0]],
                    landscape: vec![[358.0, 616.0], [602.0, 440.0], [358.0, 440.0], [905.0, 616.0], [358.0, 265.0]],
                },
            ),
        ])
    }

    /// Returns the inside-view `Tab` cycle rotated so `inside_default` is first.
    pub fn effective_cycle(&self) -> Vec<SmartViewInsideMode> {
        let mut unique = Vec::with_capacity(SmartViewInsideMode::ALL.len());
        for &mode in &self.inside_cycle {
            if !unique.contains(&mode) {
                unique.push(mode);
            }
        }
        if unique.is_empty() {
            unique.extend_from_slice(&SmartViewInsideMode::ALL);
        }
        if let Some(pos) = unique.iter().position(|&m| m == self.inside_default) {
            unique.rotate_left(pos);
        } else {
            unique.insert(0, self.inside_default);
        }
        unique
    }

    /// Returns ordered base-view anchor centers (sheet mm) for `(format, orientation)`.
    ///
    /// Falls back to built-in ESKD defaults for standard formats or proportional working-area
    /// points for custom/multiple formats.
    pub fn anchors_for(&self, format: &str, orientation: Orientation, view_area: SheetRect) -> Vec<[f64; 2]> {
        if let Some(anchors) = self.format_anchors.get(format) {
            let list = anchors.for_orientation(orientation);
            if !list.is_empty() {
                return list.to_vec();
            }
        }
        if let Some(defaults) = Self::default_format_anchors().get(format) {
            let list = defaults.for_orientation(orientation);
            if !list.is_empty() {
                return list.to_vec();
            }
        }
        let ratios = [[0.32, 0.68], [0.50, 0.52], [0.50, 0.72], [0.72, 0.68], [0.32, 0.30]];
        ratios.into_iter().map(|[rx, ry]| [view_area.x + view_area.w * rx, view_area.y + view_area.h * ry]).collect()
    }

    pub fn valid(&self) -> bool {
        if !(1..=6).contains(&self.planned_view_count) {
            return false;
        }
        if !self.auto_place_gap_mm.is_finite() || !(2.0..=100.0).contains(&self.auto_place_gap_mm) {
            return false;
        }
        if self.inside_cycle.is_empty() || !self.inside_cycle.contains(&self.inside_default) {
            return false;
        }
        let mut seen = Vec::with_capacity(self.inside_cycle.len());
        for &mode in &self.inside_cycle {
            if seen.contains(&mode) {
                return false;
            }
            seen.push(mode);
        }
        let valid_pt = |[x, y]: &[f64; 2]| x.is_finite() && y.is_finite() && *x > 0.0 && *y > 0.0 && *x <= 5000.0 && *y <= 5000.0;
        self.format_anchors.values().all(|a| a.portrait.iter().all(valid_pt) && a.landscape.iter().all(valid_pt))
    }
}

/// Built-in line types (dash patterns in sheet millimetres; empty means continuous solid line).
pub const BUILTIN_LINE_TYPES: &[(&str, &[f64])] =
    &[("solid", &[]), ("dashed", &[3.0, 1.5]), ("dash_dot", &[5.0, 1.0, 1.0, 1.0]), ("dash_double_dot", &[6.0, 1.0, 0.8, 1.0, 0.8, 1.0])];

/// Resolved visual properties of a drawing element's assigned layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedLayer {
    pub color: [u8; 3],
    pub dash_mm: &'static [f64],
    pub width_mm: f64,
}

/// Returns the dash pattern in millimetres for a built-in line type name.
pub fn line_type_dash_mm(name: &str) -> Option<&'static [f64]> {
    BUILTIN_LINE_TYPES.iter().find(|(key, _)| *key == name).map(|(_, dash)| *dash)
}

/// Parses a `#RRGGBB` hex color string into `[r, g, b]`.
pub fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

/// Formats `[r, g, b]` as a lowercase `#rrggbb` hex color string.
pub fn format_hex_color(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// Visual style of a named drawing layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayerStyle {
    pub color: String,
    pub line_type: String,
    pub width_mm: f64,
}

impl LayerStyle {
    pub fn is_valid(&self) -> bool {
        parse_hex_color(&self.color).is_some() && line_type_dash_mm(&self.line_type).is_some() && self.width_mm.is_finite() && self.width_mm > 0.0
    }
}

/// Logical drawing element whose visual style is resolved through a named layer.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DrawingElement {
    Contour,
    Hidden,
    Centerline,
    BendUp,
    BendDown,
    DimensionLine,
    ExtensionLine,
    DimensionArrow,
    DimensionText,
    Frame,
    Thin,
    Text,
}

/// Mapping from logical drawing elements to named layers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LayerAssignments {
    pub contour: String,
    pub hidden: String,
    pub centerline: String,
    pub bend_up: String,
    pub bend_down: String,
    pub dimension_line: String,
    pub extension_line: String,
    pub dimension_arrow: String,
    pub dimension_text: String,
    pub frame: String,
    pub thin: String,
    pub text: String,
}

impl Default for LayerAssignments {
    fn default() -> Self {
        Self {
            contour: "Основной".into(),
            hidden: "Невидимый".into(),
            centerline: "Осевые".into(),
            bend_up: "Гибы".into(),
            bend_down: "Гибы".into(),
            dimension_line: "Размеры".into(),
            extension_line: "Размеры".into(),
            dimension_arrow: "Размеры".into(),
            dimension_text: "Размеры".into(),
            frame: "Основной".into(),
            thin: "Тонкие".into(),
            text: "Текст".into(),
        }
    }
}

impl LayerAssignments {
    pub const ALL_ELEMENTS: &[DrawingElement] = &[
        DrawingElement::Contour,
        DrawingElement::Hidden,
        DrawingElement::Centerline,
        DrawingElement::BendUp,
        DrawingElement::BendDown,
        DrawingElement::DimensionLine,
        DrawingElement::ExtensionLine,
        DrawingElement::DimensionArrow,
        DrawingElement::DimensionText,
        DrawingElement::Frame,
        DrawingElement::Thin,
        DrawingElement::Text,
    ];

    pub fn get(&self, el: DrawingElement) -> &str {
        match el {
            DrawingElement::Contour => &self.contour,
            DrawingElement::Hidden => &self.hidden,
            DrawingElement::Centerline => &self.centerline,
            DrawingElement::BendUp => &self.bend_up,
            DrawingElement::BendDown => &self.bend_down,
            DrawingElement::DimensionLine => &self.dimension_line,
            DrawingElement::ExtensionLine => &self.extension_line,
            DrawingElement::DimensionArrow => &self.dimension_arrow,
            DrawingElement::DimensionText => &self.dimension_text,
            DrawingElement::Frame => &self.frame,
            DrawingElement::Thin => &self.thin,
            DrawingElement::Text => &self.text,
        }
    }

    pub fn get_mut(&mut self, el: DrawingElement) -> &mut String {
        match el {
            DrawingElement::Contour => &mut self.contour,
            DrawingElement::Hidden => &mut self.hidden,
            DrawingElement::Centerline => &mut self.centerline,
            DrawingElement::BendUp => &mut self.bend_up,
            DrawingElement::BendDown => &mut self.bend_down,
            DrawingElement::DimensionLine => &mut self.dimension_line,
            DrawingElement::ExtensionLine => &mut self.extension_line,
            DrawingElement::DimensionArrow => &mut self.dimension_arrow,
            DrawingElement::DimensionText => &mut self.dimension_text,
            DrawingElement::Frame => &mut self.frame,
            DrawingElement::Thin => &mut self.thin,
            DrawingElement::Text => &mut self.text,
        }
    }

    pub fn field_key(el: DrawingElement) -> &'static str {
        match el {
            DrawingElement::Contour => "contour",
            DrawingElement::Hidden => "hidden",
            DrawingElement::Centerline => "centerline",
            DrawingElement::BendUp => "bend_up",
            DrawingElement::BendDown => "bend_down",
            DrawingElement::DimensionLine => "dimension_line",
            DrawingElement::ExtensionLine => "extension_line",
            DrawingElement::DimensionArrow => "dimension_arrow",
            DrawingElement::DimensionText => "dimension_text",
            DrawingElement::Frame => "frame",
            DrawingElement::Thin => "thin",
            DrawingElement::Text => "text",
        }
    }

    pub fn uses_layer(&self, layer_name: &str) -> bool {
        Self::ALL_ELEMENTS.iter().any(|el| self.get(*el) == layer_name)
    }
}

/// Default named layers matching ESKD line conventions.
pub fn default_layers() -> BTreeMap<String, LayerStyle> {
    let layer = |line_type: &str, width_mm: f64| LayerStyle { color: "#000000".into(), line_type: line_type.into(), width_mm };
    BTreeMap::from([
        ("Основной".into(), layer("solid", 0.7)),
        ("Тонкие".into(), layer("solid", 0.35)),
        ("Невидимый".into(), layer("dashed", 0.35)),
        ("Осевые".into(), layer("dash_dot", 0.35)),
        ("Гибы".into(), layer("dash_double_dot", 0.35)),
        ("Размеры".into(), layer("solid", 0.35)),
        ("Текст".into(), layer("solid", 0.35)),
    ])
}

/// Complete JSON standard template for sheets, borders, title blocks and side stamps.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StandardTemplate {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub default_format: String,
    pub default_title_block: String,
    pub chain_gap_mm: f64,
    #[serde(default = "default_view_gap_mm")]
    pub view_gap_mm: f64,
    pub margins_mm: Margins,
    pub strokes_mm: Strokes,
    pub text: DefaultText,
    #[serde(default)]
    pub dimensions: DimensionStyle,
    #[serde(default)]
    pub smart_dimensions: SmartDimensionRules,
    #[serde(default)]
    pub leaders: LeaderStyle,
    #[serde(default)]
    pub roughness: RoughnessStyle,
    #[serde(default)]
    pub tolerance: ToleranceStyle,
    #[serde(default)]
    pub hole_table: HoleTableStyle,
    #[serde(default)]
    pub hatch: HatchStyle,
    #[serde(default)]
    pub section_mark: SectionMarkStyle,
    #[serde(default)]
    pub part_break: PartBreakSettings,
    #[serde(default)]
    pub automation: DrawingAutomationSettings,
    #[serde(default, alias = "reference_dims", alias = "reference_dimensions")]
    pub reference_dim: ReferenceDimStyle,
    #[serde(default)]
    pub smart_view: SmartViewSettings,
    #[serde(default)]
    pub table_pagination: TablePaginationRule,
    #[serde(default)]
    pub pdf: crate::pdf::PdfSettings,
    #[serde(default = "default_layers")]
    pub layers: BTreeMap<String, LayerStyle>,
    #[serde(default)]
    pub layer_assignments: LayerAssignments,
    pub formats: BTreeMap<String, FormatSpec>,
    #[serde(default)]
    pub multiples: Option<MultiplesSpec>,
    pub title_blocks: BTreeMap<String, TableTemplate>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tables: BTreeMap<String, TableTemplate>,
    #[serde(default)]
    pub side_stamps: Vec<SideStampTemplate>,
}

impl StandardTemplate {
    /// Parses and validates a standard template from JSON.
    pub fn from_json(json: &str) -> Result<Self, SheetError> {
        let tpl: Self = serde_json::from_str(json).map_err(|e| SheetError::Json(e.to_string()))?;
        tpl.validate()?;
        Ok(tpl)
    }

    /// Legacy single-sheet standards need not provide the default continuation form.
    pub fn valid_pagination(&self) -> bool {
        let rule = &self.table_pagination;
        rule.valid()
            && (rule.continuation_title_block == TablePaginationRule::DEFAULT_BLOCK || self.title_blocks.contains_key(&rule.continuation_title_block))
    }

    /// Validates template geometry, dimensions and cell bounds.
    pub fn validate(&self) -> Result<(), SheetError> {
        if self.name.trim().is_empty() {
            return Err(SheetError::InvalidTemplate("template `name` must not be empty".into()));
        }
        if !self.dimensions.valid_arrow_size() {
            return Err(SheetError::InvalidTemplate("dimension arrow sizes must be positive finite numbers".into()));
        }
        if !self.dimensions.valid_rules() {
            return Err(SheetError::InvalidTemplate("invalid dimension spacing, precision, rounding or angle".into()));
        }
        if !self.smart_dimensions.valid() {
            return Err(SheetError::InvalidTemplate(
                "invalid smart dimension rules: direction zone must be in 0..=45 degrees and the cylinder diameter style must be outside, stepped or broken"
                    .into(),
            ));
        }
        if !self.leaders.valid() {
            return Err(SheetError::InvalidTemplate("invalid leader text gap, shelf overrun, minimum length or dot diameter".into()));
        }
        if !self.hole_table.valid() {
            return Err(SheetError::InvalidTemplate("invalid hole table style".into()));
        }
        if !self.roughness.valid() {
            return Err(SheetError::InvalidTemplate(
                "invalid roughness style: height ratio must be in 1.5..=3, all-around diameter in 4..=5 mm, overall margin in 5..=10 mm, overall scale in 1..=2.5"
                    .into(),
            ));
        }
        if !self.tolerance.valid() {
            return Err(SheetError::InvalidTemplate(
                "invalid tolerance style: font scale must be in 0.3..=1, minimum height in 1..=10 mm and the general tolerance must be valid".into(),
            ));
        }
        if !self.hatch.valid() {
            return Err(SheetError::InvalidTemplate(
                "invalid hatch parameters: angle must be in -89..=89 and non-zero, step in 1..=10 mm, narrow fill and text gap in 0..=5 mm".into(),
            ));
        }
        if !self.section_mark.valid() {
            return Err(SheetError::InvalidTemplate(
                "invalid section mark parameters: stroke length must be in 8..=20 mm, offset in 0..=10 mm and less than the stroke length, factors, arrows and stem positive, alphabet and excluded letters unique uppercase letters with at least one letter allowed".into(),
            ));
        }
        if !self.part_break.valid() {
            return Err(SheetError::InvalidTemplate(
                "invalid part break parameters: gap must be in 0.5..=20 mm and zigzag overrun in 2..=4 mm".into(),
            ));
        }
        if !self.automation.valid() {
            return Err(SheetError::InvalidTemplate(
                "invalid drawing automation parameters: check ranges for symmetry, radius, tiers, break cut/clearance and suffixes".into(),
            ));
        }
        if !self.reference_dim.valid() {
            return Err(SheetError::InvalidTemplate("invalid reference dimension notes or marks: check text lengths and line breaks".into()));
        }
        if !self.smart_view.valid() {
            return Err(SheetError::InvalidTemplate(
                "invalid smart view settings: check auto-placement gap, inside-view cycle and format anchor coordinates".into(),
            ));
        }
        if !self.pdf.valid() {
            return Err(SheetError::InvalidTemplate("PDF thin_factor must be strictly between zero and one".into()));
        }
        if !self.valid_pagination() {
            return Err(SheetError::InvalidTemplate("invalid table pagination limits or continuation title block".into()));
        }
        if !self.strokes_mm.thick.is_finite() || self.strokes_mm.thick <= 0.0 || !self.strokes_mm.thin.is_finite() || self.strokes_mm.thin <= 0.0 {
            return Err(SheetError::InvalidTemplate("stroke widths must be positive finite numbers".into()));
        }
        if !self.margins_mm.is_valid() {
            return Err(SheetError::InvalidTemplate("sheet margins must be non-negative finite numbers".into()));
        }
        if !self.text.is_valid() {
            return Err(SheetError::InvalidTemplate("default text style parameters must be valid and positive".into()));
        }
        if !self.chain_gap_mm.is_finite() || self.chain_gap_mm < 0.0 {
            return Err(SheetError::InvalidTemplate("`chain_gap_mm` must be non-negative".into()));
        }
        if !self.view_gap_mm.is_finite() || self.view_gap_mm < 0.0 {
            return Err(SheetError::InvalidTemplate("`view_gap_mm` must be non-negative".into()));
        }
        for (name, fmt) in &self.formats {
            for orientation in [Orientation::Portrait, Orientation::Landscape] {
                if let Some(centers) = fmt.centers(Some(orientation))
                    && !centers.valid(orient_dims(fmt.short_mm, fmt.long_mm, orientation))
                {
                    return Err(SheetError::InvalidTemplate(format!("invalid view centers for {name} {orientation:?}")));
                }
            }
            if !fmt.short_mm.is_finite() || fmt.short_mm <= 0.0 || !fmt.long_mm.is_finite() || fmt.long_mm <= 0.0 {
                return Err(SheetError::InvalidTemplate(format!("format `{name}` has non-positive dimensions")));
            }
        }
        if !self.formats.contains_key(&self.default_format) {
            return Err(SheetError::InvalidTemplate(format!("`default_format` `{}` not in `formats`", self.default_format)));
        }
        if !self.title_blocks.contains_key(&self.default_title_block) {
            return Err(SheetError::InvalidTemplate(format!("`default_title_block` `{}` not in `title_blocks`", self.default_title_block)));
        }
        for (name, table) in self.title_blocks.iter().chain(&self.tables) {
            validate_table(name, table)?;
        }
        for stamp in &self.side_stamps {
            validate_table(&stamp.name, &stamp.table)?;
            if !matches!(stamp.rotation_deg as i32, 0 | 90 | 180 | 270) || (stamp.rotation_deg.fract() != 0.0) {
                return Err(SheetError::InvalidTemplate(format!("side stamp `{}` rotation must be 0, 90, 180 or 270 degrees", stamp.name)));
            }
        }
        if self.layers.is_empty() {
            return Err(SheetError::InvalidTemplate("`layers` must not be empty".into()));
        }
        for (name, style) in &self.layers {
            if name.trim().is_empty() || name.trim() != name {
                return Err(SheetError::InvalidTemplate(format!("invalid layer name `{name}`")));
            }
            if !style.is_valid() {
                return Err(SheetError::InvalidTemplate(format!("layer `{name}` has invalid color, line type or width")));
            }
        }
        for &el in LayerAssignments::ALL_ELEMENTS {
            let target = self.layer_assignments.get(el);
            if !self.layers.contains_key(target) {
                return Err(SheetError::InvalidTemplate(format!(
                    "layer assignment `{}` references unknown layer `{target}`",
                    LayerAssignments::field_key(el)
                )));
            }
        }
        Ok(())
    }

    pub fn layer_for(&self, el: DrawingElement) -> Option<&LayerStyle> {
        self.layers.get(self.layer_assignments.get(el))
    }

    pub fn resolved_layer(&self, el: DrawingElement) -> ResolvedLayer {
        if let Some(layer) = self.layer_for(el) {
            return ResolvedLayer {
                color: parse_hex_color(&layer.color).unwrap_or([0, 0, 0]),
                dash_mm: line_type_dash_mm(&layer.line_type).unwrap_or(&[]),
                width_mm: layer.width_mm,
            };
        }
        let width_mm = match el {
            DrawingElement::Contour | DrawingElement::Frame => self.strokes_mm.thick,
            _ => self.strokes_mm.thin,
        };
        ResolvedLayer { color: [0, 0, 0], dash_mm: &[], width_mm }
    }

    /// Resolves a format name (`"A4"`, `"A3"`, `"A4x3"`, …) and optional orientation to outer sheet
    /// dimensions `[width_mm, height_mm]`.
    pub fn resolve_format(&self, format: &str, orientation: Option<Orientation>) -> Result<[f64; 2], SheetError> {
        if let Some(spec) = self.formats.get(format) {
            let orient = orientation.unwrap_or(spec.default_orientation);
            return Ok(orient_dims(spec.short_mm, spec.long_mm, orient));
        }
        if let Some(mult) = &self.multiples
            && !mult.separator.is_empty()
            && let Some((base_name, factor_str)) = format.split_once(&mult.separator)
            && let (Some(base), Some(rule), Ok(factor)) = (self.formats.get(base_name), mult.rules.get(base_name), factor_str.parse::<u32>())
            && factor >= rule.min
            && factor <= rule.max
        {
            let a = base.long_mm;
            let b = base.short_mm * f64::from(factor);
            let (short, long) = if a <= b { (a, b) } else { (b, a) };
            let orient = orientation.unwrap_or(rule.default_orientation);
            return Ok(orient_dims(short, long, orient));
        }
        Err(SheetError::UnknownFormat(format.to_string()))
    }
}

fn orient_dims(short: f64, long: f64, orientation: Orientation) -> [f64; 2] {
    match orientation {
        Orientation::Portrait => [short, long],
        Orientation::Landscape => [long, short],
    }
}

/// Check grid dimensions, cell extents and supported rotations before layout.
pub fn validate_table(name: &str, table: &TableTemplate) -> Result<(), SheetError> {
    if table.columns_mm.is_empty() || table.rows_mm.is_empty() {
        return Err(SheetError::InvalidTemplate(format!("table `{name}` must have at least one column and row")));
    }
    if table.columns_mm.iter().any(|&w| !w.is_finite() || w <= 0.0) || table.rows_mm.iter().any(|&h| !h.is_finite() || h <= 0.0) {
        return Err(SheetError::InvalidTemplate(format!("table `{name}` has non-positive column or row size")));
    }
    let rows = table.rows_mm.len();
    let cols = table.columns_mm.len();
    if table.header_rows > rows {
        return Err(SheetError::InvalidTemplate(format!("table `{name}` header_rows {} exceeds {} rows", table.header_rows, rows)));
    }
    for cell in &table.cells {
        if cell.row_span == 0 || cell.col_span == 0 || cell.row.saturating_add(cell.row_span) > rows || cell.col.saturating_add(cell.col_span) > cols
        {
            return Err(SheetError::InvalidTemplate(format!(
                "table `{name}` cell ({}, {}) span {}×{} exceeds {}×{} grid",
                cell.row, cell.col, cell.row_span, cell.col_span, rows, cols
            )));
        }
        if !matches!(cell.angle_deg as i32, 0 | 90 | 180 | 270) || cell.angle_deg.fract() != 0.0 {
            return Err(SheetError::InvalidTemplate(format!(
                "table `{name}` cell ({}, {}) angle_deg must be 0, 90, 180 or 270 degrees",
                cell.row, cell.col
            )));
        }
    }
    Ok(())
}

/// Parameters of a single drawing sheet (mirrors `Op::Sheet` in `mcadr-ops`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SheetSpec {
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<Orientation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, String>,
}

/// A line segment in sheet coordinates (mm, `+Y` up).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SheetLine {
    pub element: DrawingElement,
    pub from: [f64; 2],
    pub to: [f64; 2],
    pub stroke: StrokeKind,
    pub width_mm: f64,
}

impl StrokeKind {
    fn element(self) -> DrawingElement {
        match self {
            Self::Thick => DrawingElement::Frame,
            Self::Thin => DrawingElement::Thin,
        }
    }
}

impl SheetLine {
    /// Endpoints for a butt-capped stroke with square ends at the sheet's joints.
    pub fn stroke_endpoints(&self) -> [[f64; 2]; 2] {
        let dx = self.to[0] - self.from[0];
        let dy = self.to[1] - self.from[1];
        let length = libm::hypot(dx, dy);
        if length == 0.0 {
            return [self.from, self.to];
        }
        let half = self.width_mm * 0.5;
        let offset = [dx / length * half, dy / length * half];
        [[self.from[0] - offset[0], self.from[1] - offset[1]], [self.to[0] + offset[0], self.to[1] + offset[1]]]
    }
}

/// A text fragment placed on a sheet (mm, `+Y` up) with its resolved style and effective
/// compression (`style.width_factor`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlacedText {
    pub element: DrawingElement,
    pub text: String,
    /// Bottom-left anchor of the text baseline in sheet coordinates (mm), rotated by
    /// `style.angle_deg`.
    pub anchor: [f64; 2],
    /// Measured width of the text after `style.width_factor`, in millimetres.
    pub width_mm: f64,
    pub style: TextStyle,
    pub align: Align,
    /// True when the string was compressed below its nominal `width_factor` to fit the cell.
    pub compressed: bool,
}

/// Deterministic geometric layout of a drawing sheet ready for PDF export or screen rendering.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SheetLayout {
    #[serde(default)]
    pub pdf: crate::pdf::PdfSettings,
    #[serde(default)]
    pub colors: BTreeMap<DrawingElement, [u8; 3]>,
    pub format: String,
    pub size_mm: [f64; 2],
    /// Left X coordinate of the sheet on the horizontal drawing canvas (D379).
    pub origin_x_mm: f64,
    /// Inner drawing frame in sheet-local coordinates (mm, `+Y` up).
    pub frame: SheetRect,
    /// All border, title block, side stamp and fraction lines in sheet-local coordinates.
    pub lines: Vec<SheetLine>,
    /// All placed text items in sheet-local coordinates.
    pub texts: Vec<PlacedText>,
    /// Canonical `blake3` hash of the laid-out sheet.
    pub hash: [u8; 32],
}

impl SheetLayout {
    pub fn color(&self, element: DrawingElement) -> [u8; 3] {
        self.colors.get(&element).copied().unwrap_or_default()
    }

    /// Appends view annotations and refreshes the layout hash.
    pub fn append_texts(&mut self, texts: Vec<PlacedText>) {
        self.texts.extend(texts);
        self.hash = compute_sheet_hash(&self.format, self.size_mm, self.origin_x_mm, self.frame, &self.lines, &self.texts, &self.colors);
    }
}

/// Merges property maps in cascade order: later layers override earlier ones (e.g. project →
/// document/model → sheet).
pub fn merge_properties(layers: &[&BTreeMap<String, String>]) -> BTreeMap<String, String> {
    let mut merged = BTreeMap::new();
    for layer in layers {
        for (k, v) in *layer {
            merged.insert(k.clone(), v.clone());
        }
    }
    merged
}

/// Substitutes `{key}` placeholders in `template` using `props`. Missing keys expand to an empty
/// string.
pub fn substitute_placeholders(template: &str, props: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('}') {
            let key = &after[..close];
            if !key.is_empty() && !key.contains('{') {
                if let Some(val) = props.get(key) {
                    out.push_str(val);
                }
                rest = &after[close + 1..];
                continue;
            }
        }
        out.push('{');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn sheet_geometry(template: &StandardTemplate, spec: &SheetSpec) -> Result<([f64; 2], SheetRect), SheetError> {
    let size_mm = template.resolve_format(&spec.format, spec.orientation)?;
    let m = template.margins_mm;
    let frame = SheetRect { x: m.left, y: m.bottom, w: size_mm[0] - m.left - m.right, h: size_mm[1] - m.bottom - m.top };
    if frame.w <= 0.0 || frame.h <= 0.0 {
        return Err(SheetError::InvalidTemplate(format!("margins exceed sheet `{}` dimensions", spec.format)));
    }
    Ok((size_mm, frame))
}

/// Cell-level content and style overrides for a rendered title block.
///
/// Keyed by [`title_cell_override_key`] (`"{row},{col}"`) in a `BTreeMap` so serialization and
/// application order remain deterministic.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TitleCellOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rich: Option<RichText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slant: Option<Slant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_factor: Option<f64>,
}

impl TitleCellOverride {
    pub fn is_empty(&self) -> bool {
        self.text.is_none()
            && self.rich.is_none()
            && self.height_mm.is_none()
            && self.slant.is_none()
            && self.bold.is_none()
            && self.align.is_none()
            && self.width_factor.is_none()
    }
}

/// Canonical deterministic map key for a title block cell coordinate.
pub fn title_cell_override_key(row: usize, col: usize) -> String {
    format!("{row},{col}")
}

/// Parses a canonical `"{row},{col}"` title block override key, rejecting whitespace, signs,
/// empty parts, and extra comma-separated tokens.
pub fn parse_title_cell_override_key(key: &str) -> Option<(usize, usize)> {
    let (r, c) = key.split_once(',')?;
    if c.contains(',') || r.is_empty() || c.is_empty() || !r.bytes().all(|b| b.is_ascii_digit()) || !c.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((r.parse().ok()?, c.parse().ok()?))
}

fn apply_override_to_cell(cell: &mut CellTemplate, ov: &TitleCellOverride) {
    if let Some(rich) = &ov.rich {
        cell.rich = Some(rich.clone());
    } else if let Some(text) = &ov.text {
        cell.text = text.clone();
        cell.rich = None;
    }
    if let Some(height_mm) = ov.height_mm {
        cell.height_mm = Some(height_mm);
    }
    if let Some(slant) = ov.slant {
        cell.slant = Some(slant);
    }
    if let Some(bold) = ov.bold {
        cell.bold = Some(bold);
    }
    if let Some(align) = ov.align {
        cell.align = align;
    }
    if let Some(width_factor) = ov.width_factor {
        cell.width_factor = Some(width_factor);
    }
}

fn cell_covers(cell: &CellTemplate, row: usize, col: usize) -> bool {
    row >= cell.row && row < cell.row.saturating_add(cell.row_span) && col >= cell.col && col < cell.col.saturating_add(cell.col_span)
}

/// Applies per-cell overrides to a title block template without allocating when no valid
/// in-bounds non-empty override is present.
pub fn apply_title_block_overrides<'a>(table: &'a TableTemplate, overrides: &BTreeMap<String, TitleCellOverride>) -> Cow<'a, TableTemplate> {
    if overrides.is_empty() {
        return Cow::Borrowed(table);
    }
    let rows = table.rows_mm.len();
    let cols = table.columns_mm.len();
    let has_applicable = overrides.iter().any(|(key, ov)| {
        if ov.is_empty() {
            return false;
        }
        let Some((row, col)) = parse_title_cell_override_key(key) else {
            return false;
        };
        row < rows && col < cols
    });
    if !has_applicable {
        return Cow::Borrowed(table);
    }

    let mut cloned = table.clone();
    let mut added = false;
    for (key, ov) in overrides {
        if ov.is_empty() {
            continue;
        }
        let Some((row, col)) = parse_title_cell_override_key(key) else {
            continue;
        };
        if row >= rows || col >= cols {
            continue;
        }
        if let Some(cell) = cloned.cells.iter_mut().find(|c| c.row == row && c.col == col) {
            apply_override_to_cell(cell, ov);
        } else if !cloned.cells.iter().any(|c| cell_covers(c, row, col)) {
            let mut cell = CellTemplate::empty(row, col);
            apply_override_to_cell(&mut cell, ov);
            cloned.cells.push(cell);
            added = true;
        }
    }
    if added {
        cloned.cells.sort_by_key(|c| (c.row, c.col));
    }
    Cow::Owned(cloned)
}

/// Lays out a single sheet from `template`, `spec`, resolved `props` and `fonts` at horizontal
/// canvas position `origin_x_mm`.
pub fn layout_sheet(
    template: &StandardTemplate,
    spec: &SheetSpec,
    props: &BTreeMap<String, String>,
    fonts: &FontStore,
    origin_x_mm: f64,
) -> Result<SheetLayout, SheetError> {
    layout_sheet_with_overrides(template, spec, props, &BTreeMap::new(), fonts, origin_x_mm)
}

/// Lays out a single sheet with optional cell-level overrides applied to the active title block.
pub fn layout_sheet_with_overrides(
    template: &StandardTemplate,
    spec: &SheetSpec,
    props: &BTreeMap<String, String>,
    title_block_overrides: &BTreeMap<String, TitleCellOverride>,
    fonts: &FontStore,
    origin_x_mm: f64,
) -> Result<SheetLayout, SheetError> {
    let (size_mm, frame) = sheet_geometry(template, spec)?;
    let effective_props = merge_properties(&[props, &spec.properties]);
    let mut lines = Vec::new();
    let mut texts = Vec::new();

    // Inner drawing frame (4 thick segments).
    let thick = template.strokes_mm.width_mm(StrokeKind::Thick);
    let x0 = frame.x;
    let y0 = frame.y;
    let x1 = frame.x + frame.w;
    let y1 = frame.y + frame.h;
    lines.push(SheetLine { element: DrawingElement::Frame, from: [x0, y0], to: [x1, y0], stroke: StrokeKind::Thick, width_mm: thick });
    lines.push(SheetLine { element: DrawingElement::Frame, from: [x1, y0], to: [x1, y1], stroke: StrokeKind::Thick, width_mm: thick });
    lines.push(SheetLine { element: DrawingElement::Frame, from: [x1, y1], to: [x0, y1], stroke: StrokeKind::Thick, width_mm: thick });
    lines.push(SheetLine { element: DrawingElement::Frame, from: [x0, y1], to: [x0, y0], stroke: StrokeKind::Thick, width_mm: thick });

    // Title block (default from template unless explicitly set to empty string).
    let tb_name = spec.title_block.as_deref().unwrap_or(&template.default_title_block);
    if !tb_name.is_empty() {
        let tb = template.title_blocks.get(tb_name).ok_or_else(|| SheetError::UnknownTitleBlock(tb_name.to_string()))?;
        let tb = apply_title_block_overrides(tb, title_block_overrides);
        let xform = BlockTransform::new(StampAnchor::FrameBottomRightInside, 0.0, frame, &tb);
        place_table_block(template, &tb, xform, frame, &effective_props, fonts, &mut lines, &mut texts)?;
    }

    // Side stamps (e.g. left filing margin, rotated top-left designation).
    for stamp in &template.side_stamps {
        let xform = BlockTransform::new(stamp.anchor, stamp.rotation_deg, frame, &stamp.table);
        place_table_block(template, &stamp.table, xform, frame, &effective_props, fonts, &mut lines, &mut texts)?;
    }

    let colors = LayerAssignments::ALL_ELEMENTS.iter().map(|&el| (el, template.resolved_layer(el).color)).collect();
    let hash = compute_sheet_hash(&spec.format, size_mm, origin_x_mm, frame, &lines, &texts, &colors);
    Ok(SheetLayout { pdf: template.pdf, colors, format: spec.format.clone(), size_mm, origin_x_mm, frame, lines, texts, hash })
}

/// Lays out a horizontal chain of sheets along `+X` (D379). Changing a sheet's format in the
/// middle shifts every following sheet deterministically by the new width plus `gap_mm`.
pub fn layout_sheet_chain(
    template: &StandardTemplate,
    sheets: &[(&SheetSpec, &BTreeMap<String, String>)],
    fonts: &FontStore,
) -> Result<Vec<SheetLayout>, SheetError> {
    let mut out = Vec::with_capacity(sheets.len());
    let mut cursor_x = 0.0;
    for (idx, (spec, props)) in sheets.iter().enumerate() {
        let laid = layout_sheet(template, spec, props, fonts, cursor_x)?;
        let gap = spec.gap_mm.unwrap_or(template.chain_gap_mm);
        cursor_x += laid.size_mm[0];
        if idx + 1 < sheets.len() {
            cursor_x += gap;
        }
        out.push(laid);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn place_table_block(
    template: &StandardTemplate,
    table_tpl: &TableTemplate,
    xform: BlockTransform,
    frame: SheetRect,
    props: &BTreeMap<String, String>,
    fonts: &FontStore,
    lines_out: &mut Vec<SheetLine>,
    texts_out: &mut Vec<PlacedText>,
) -> Result<(), SheetError> {
    place_table_block_with_symbols(template, table_tpl, xform, frame, props, fonts, &BTreeMap::new(), lines_out, texts_out)
}

#[allow(clippy::too_many_arguments)]
fn place_table_block_with_symbols(
    template: &StandardTemplate,
    table_tpl: &TableTemplate,
    xform: BlockTransform,
    frame: SheetRect,
    props: &BTreeMap<String, String>,
    fonts: &FontStore,
    symbols: &BTreeMap<(usize, usize), HoleSummarySymbol>,
    lines_out: &mut Vec<SheetLine>,
    texts_out: &mut Vec<PlacedText>,
) -> Result<(), SheetError> {
    let mut table = Table::new(table_tpl.columns_mm.clone(), table_tpl.rows_mm.len());
    for (r, &h) in table_tpl.rows_mm.iter().enumerate() {
        table.set_height(r, h);
    }
    let spans: Vec<Span> = table_tpl.cells.iter().map(|c| Span { row: c.row, col: c.col, row_span: c.row_span, col_span: c.col_span }).collect();
    let grid = layout_merged(&table, &spans);

    let has_custom_borders = table_tpl.cells.iter().any(|c| c.borders.as_ref().is_some_and(|b| !b.is_empty()));
    if has_custom_borders {
        emit_table_lines_with_borders(template, table_tpl, &grid, &xform, frame, lines_out);
    } else {
        // Split continuous grid lines where their stroke weight changes.
        for &[start, end] in &grid.lines {
            let [from, to] = [xform.point(start), xform.point(end)];
            if on_frame_edge(from, to, frame) {
                continue;
            }
            let horizontal = start[1] == end[1];
            let (along, across) = if horizontal { (0, 1) } else { (1, 0) };
            let (edges, fixed_edges) = if horizontal { (&grid.xs, &grid.ys) } else { (&grid.ys, &grid.xs) };
            let fixed = start[across];
            let mut thin: Vec<_> = if horizontal {
                table_tpl.thin_h.iter().filter_map(|rule| thin_interval(edges, fixed_edges, fixed, rule.row, rule.col_start, rule.col_end)).collect()
            } else {
                table_tpl.thin_v.iter().filter_map(|rule| thin_interval(edges, fixed_edges, fixed, rule.col, rule.row_start, rule.row_end)).collect()
            };
            thin.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut emit = |lo, hi, stroke: StrokeKind| {
                let mut from = start;
                let mut to = end;
                from[along] = lo;
                to[along] = hi;
                lines_out.push(SheetLine {
                    element: stroke.element(),
                    from: xform.point(from),
                    to: xform.point(to),
                    stroke,
                    width_mm: template.strokes_mm.width_mm(stroke),
                });
            };
            let mut cursor = start[along];
            let limit = end[along];
            for (lo, hi) in thin {
                let lo = lo.clamp(cursor, limit);
                let hi = hi.min(limit);
                if lo >= hi {
                    continue;
                }
                if cursor < lo {
                    emit(cursor, lo, StrokeKind::Thick);
                }
                emit(lo, hi, StrokeKind::Thin);
                cursor = hi;
            }
            if cursor < limit {
                emit(cursor, limit, StrokeKind::Thick);
            }
        }
    }

    // Emit cell text and fraction bars.
    let thin_mm = template.strokes_mm.width_mm(StrokeKind::Thin);
    for cell in &table_tpl.cells {
        let span = Span { row: cell.row, col: cell.col, row_span: cell.row_span, col_span: cell.col_span };
        let Some(rect) = grid.span(span) else { continue };

        let cell_rot = (cell.angle_deg as i32).rem_euclid(360);
        let effective_angle = (f64::from(xform.rotation_deg) + cell.angle_deg).rem_euclid(360.0);
        let local_rect = match cell_rot {
            90 | 270 => mcadr_table::Rect { x: 0.0, y: 0.0, w: rect.h, h: rect.w },
            _ => mcadr_table::Rect { x: 0.0, y: 0.0, w: rect.w, h: rect.h },
        };

        // Hole-summary signs are thin solid vector strokes inside unmerged cells; a cell
        // carrying a sign suppresses its text (GOST 2.307-2011, fig. 77).
        if cell.row_span == 1
            && cell.col_span == 1
            && let Some(&symbol) = symbols.get(&(cell.row, cell.col))
        {
            let size = 0.55 * local_rect.w.min(local_rect.h);
            let center = [local_rect.w * 0.5, local_rect.h * 0.5];
            for [from, to] in summary_symbol_segments(symbol, center, size) {
                lines_out.push(SheetLine {
                    element: DrawingElement::Thin,
                    from: xform.point(map_cell_point(rect, cell_rot, from)),
                    to: xform.point(map_cell_point(rect, cell_rot, to)),
                    stroke: StrokeKind::Thin,
                    width_mm: thin_mm,
                });
            }
            continue;
        }

        let nominal_wf = cell.width_factor.unwrap_or(template.text.width_factor);
        let min_wf = cell.min_width_factor.unwrap_or(template.text.min_width_factor);
        let height_mm = cell.height_mm.unwrap_or(template.text.height_mm);
        let slant = cell.slant.unwrap_or(template.text.slant);
        let base_style = TextStyle {
            font: template.text.font.clone(),
            slant,
            bold: cell.bold.unwrap_or(template.text.bold),
            height_mm,
            width_factor: nominal_wf,
            min_width_factor: Some(min_wf),
            angle_deg: effective_angle,
        };

        if let Some(rich) = &cell.rich {
            let resolved = rich.resolve_fields(props);
            if resolved.is_empty() {
                continue;
            }
            let laid = layout_rich_text(&resolved, local_rect, &base_style, cell.align, thin_mm, fonts)?;
            for line in laid.lines {
                lines_out.push(SheetLine {
                    from: xform.point(map_cell_point(rect, cell_rot, line.from)),
                    to: xform.point(map_cell_point(rect, cell_rot, line.to)),
                    element: line.element,
                    stroke: line.stroke,
                    width_mm: line.width_mm,
                });
            }
            for mut text in laid.texts {
                text.anchor = xform.point(map_cell_point(rect, cell_rot, text.anchor));
                texts_out.push(text);
            }
            continue;
        }

        let resolved = substitute_placeholders(&cell.text, props);
        let trimmed = resolved.trim();
        if trimmed.is_empty() {
            continue;
        }
        let face = fonts.resolve_style(&base_style)?;

        let cell_pieces = pieces(trimmed);
        let pad = mcadr_table::PAD.min(local_rect.w * 0.15);
        let available_w = (local_rect.w - 2.0 * pad).max(0.1);

        let style = fit_cell_text(face, &cell_pieces, base_style, available_w)?;
        let compressed = style.width_factor < nominal_wf - 1e-9;
        let small_style = TextStyle { height_mm: style.height_mm * mcadr_table::STACK, ..style.clone() };

        let measure = |text: &str, h: f64| -> f64 { face.measure_width_mm(text, h, style.width_factor) };
        let mut laid = place(&cell_pieces, local_rect, style.height_mm, &measure);

        // Compute content span to apply Left / Center / Right alignment inside `local_rect`.
        let content_min_x = laid.boxes.iter().map(|b| b.rect.x).fold(f64::INFINITY, f64::min);
        let content_max_x = laid.boxes.iter().map(|b| b.rect.x + b.rect.w).fold(f64::NEG_INFINITY, f64::max);
        let content_w = if content_max_x > content_min_x { content_max_x - content_min_x } else { 0.0 };
        let target_x = match cell.align {
            Align::Left => local_rect.x + pad,
            Align::Center => local_rect.x + (local_rect.w - content_w) * 0.5,
            Align::Right => local_rect.x + local_rect.w - pad - content_w,
        };
        let dx = if content_min_x.is_finite() { target_x - content_min_x } else { 0.0 };

        for bar in &mut laid.bars {
            let p0 = map_cell_point(rect, cell_rot, [bar[0][0] + dx, bar[0][1]]);
            let p1 = map_cell_point(rect, cell_rot, [bar[1][0] + dx, bar[1][1]]);
            lines_out.push(SheetLine {
                element: DrawingElement::Thin,
                from: xform.point(p0),
                to: xform.point(p1),
                stroke: StrokeKind::Thin,
                width_mm: thin_mm,
            });
        }

        for boxed in &laid.boxes {
            let text_str = match (&cell_pieces[boxed.piece], boxed.slot) {
                (Piece::Text(t), _) => t.as_str(),
                (Piece::Fraction { over, .. }, mcadr_table::Slot::Over) => over.as_str(),
                (Piece::Fraction { under, .. }, mcadr_table::Slot::Under) => under.as_str(),
                _ => "",
            };
            if text_str.is_empty() {
                continue;
            }
            let item_style = match boxed.slot {
                mcadr_table::Slot::Text => style.clone(),
                mcadr_table::Slot::Over | mcadr_table::Slot::Under => small_style.clone(),
            };
            let item_w = face.measure_width_mm(text_str, item_style.height_mm, item_style.width_factor);
            // Centre fractions horizontally over/under their bar; place baseline at box bottom.
            let bx = boxed.rect.x + dx + (boxed.rect.w - item_w) * 0.5;
            let by_bottom = boxed.rect.y + boxed.rect.h;
            texts_out.push(PlacedText {
                element: DrawingElement::Text,
                text: text_str.to_string(),
                anchor: xform.point(map_cell_point(rect, cell_rot, [bx, by_bottom])),
                width_mm: item_w,
                style: item_style,
                align: cell.align,
                compressed,
            });
        }
    }

    Ok(())
}

fn map_cell_point(rect: mcadr_table::Rect, cell_rot: i32, local: [f64; 2]) -> [f64; 2] {
    let [vx, vy] = local;
    match cell_rot {
        90 => [rect.x + vy, rect.y + rect.h - vx],
        180 => [rect.x + rect.w - vx, rect.y + rect.h - vy],
        270 => [rect.x + rect.w - vy, rect.y + vx],
        _ => [rect.x + vx, rect.y + vy],
    }
}

/// Compresses the cell text horizontally, then reduces its height if it still overflows.
fn fit_cell_text(face: &crate::font::FontFace, cell_pieces: &[Piece], mut style: TextStyle, available_w: f64) -> Result<TextStyle, SheetError> {
    let width = if let [Piece::Text(single)] = cell_pieces {
        let fit = face.fit_width(single, &style, available_w)?;
        style.width_factor = fit.width_factor;
        fit.width_mm
    } else {
        style.validate()?;
        let small_h = style.height_mm * mcadr_table::STACK;
        let advances: Vec<_> = cell_pieces
            .iter()
            .map(|piece| match piece {
                Piece::Text(text) => (face.measure_width_mm(text, style.height_mm, 1.0), 0.0),
                Piece::Fraction { over, under } => {
                    let width = face.measure_width_mm(over, small_h, 1.0).max(face.measure_width_mm(under, small_h, 1.0));
                    (width, style.height_mm)
                }
            })
            .collect();
        let width_at = |factor: f64| advances.iter().map(|&(advance, minimum)| (advance * factor).max(minimum)).sum::<f64>();
        let min_factor = style.min_width_factor.unwrap_or(style.width_factor);
        if width_at(style.width_factor) > available_w {
            if width_at(min_factor) >= available_w {
                style.width_factor = min_factor;
            } else {
                let (mut fits, mut overflows) = (min_factor, style.width_factor);
                for _ in 0..32 {
                    let factor = (fits + overflows) / 2.0;
                    if width_at(factor) <= available_w {
                        fits = factor;
                    } else {
                        overflows = factor;
                    }
                }
                style.width_factor = fits;
            }
        }
        width_at(style.width_factor)
    };
    if width > available_w {
        style.height_mm *= available_w / width;
    }
    Ok(style)
}

// The frame already supplies the shared edge. Painting it twice darkens its antialiased pixels.
fn on_frame_edge(from: [f64; 2], to: [f64; 2], frame: SheetRect) -> bool {
    let x = frame.x..=frame.x + frame.w;
    let y = frame.y..=frame.y + frame.h;
    (from[0] == to[0] && (from[0] == *x.start() || from[0] == *x.end()) && y.contains(&from[1]) && y.contains(&to[1]))
        || (from[1] == to[1] && (from[1] == *y.start() || from[1] == *y.end()) && x.contains(&from[0]) && x.contains(&to[0]))
}

fn thin_interval(edges: &[f64], fixed_edges: &[f64], fixed: f64, boundary: usize, start: usize, end: usize) -> Option<(f64, f64)> {
    if *fixed_edges.get(boundary)? != fixed {
        return None;
    }
    Some((*edges.get(start)?, *edges.get(end)?))
}

#[allow(clippy::too_many_arguments)]
fn emit_table_lines_with_borders(
    template: &StandardTemplate,
    table_tpl: &TableTemplate,
    grid: &mcadr_table::Layout,
    xform: &BlockTransform,
    frame: SheetRect,
    lines_out: &mut Vec<SheetLine>,
) {
    let rows = table_tpl.rows_mm.len();
    let cols = table_tpl.columns_mm.len();
    let mut owner: Vec<Option<usize>> = vec![None; rows * cols];
    for (idx, cell) in table_tpl.cells.iter().enumerate() {
        let r_end = cell.row.saturating_add(cell.row_span).min(rows);
        let c_end = cell.col.saturating_add(cell.col_span).min(cols);
        for r in cell.row..r_end {
            for c in cell.col..c_end {
                owner[r * cols + c] = Some(idx);
            }
        }
    }

    let resolve_edge = |a: Option<BorderStyle>, b: Option<BorderStyle>, default_style: BorderStyle| match (a, b) {
        (Some(x), Some(y)) => x.max(y),
        (Some(x), None) | (None, Some(x)) => x,
        (None, None) => default_style,
    };

    // Horizontal boundaries `r in 0..=rows` across columns `c in 0..cols`.
    for (r, &y) in grid.ys.iter().enumerate() {
        let mut active: Option<(usize, StrokeKind)> = None;
        for c in 0..cols {
            let p0 = xform.point([grid.xs[c], y]);
            let p1 = xform.point([grid.xs[c + 1], y]);
            let stroke = if on_frame_edge(p0, p1, frame)
                || (r > 0 && r < rows && owner[(r - 1) * cols + c].is_some() && owner[(r - 1) * cols + c] == owner[r * cols + c])
            {
                None
            } else {
                let default_style = if table_tpl.thin_h.iter().any(|rule| rule.row == r && c >= rule.col_start && c < rule.col_end) {
                    BorderStyle::Thin
                } else {
                    BorderStyle::Thick
                };
                let above = if r > 0 {
                    owner[(r - 1) * cols + c].and_then(|idx| {
                        let cell = &table_tpl.cells[idx];
                        (cell.row + cell.row_span == r).then(|| cell.borders.as_ref().and_then(|b| b.bottom)).flatten()
                    })
                } else {
                    None
                };
                let below = if r < rows {
                    owner[r * cols + c].and_then(|idx| {
                        let cell = &table_tpl.cells[idx];
                        (cell.row == r).then(|| cell.borders.as_ref().and_then(|b| b.top)).flatten()
                    })
                } else {
                    None
                };
                resolve_edge(above, below, default_style).to_stroke_kind()
            };

            match (active, stroke) {
                (Some((_, cur)), Some(next)) if cur == next => {}
                (Some((start_c, cur)), next) => {
                    lines_out.push(SheetLine {
                        from: xform.point([grid.xs[start_c], y]),
                        to: xform.point([grid.xs[c], y]),
                        element: cur.element(),
                        stroke: cur,
                        width_mm: template.strokes_mm.width_mm(cur),
                    });
                    active = next.map(|s| (c, s));
                }
                (None, Some(next)) => active = Some((c, next)),
                (None, None) => {}
            }
        }
        if let Some((start_c, cur)) = active {
            lines_out.push(SheetLine {
                from: xform.point([grid.xs[start_c], y]),
                to: xform.point([grid.xs[cols], y]),
                element: cur.element(),
                stroke: cur,
                width_mm: template.strokes_mm.width_mm(cur),
            });
        }
    }

    // Vertical boundaries `c in 0..=cols` across rows `r in 0..rows`.
    for (c, &x) in grid.xs.iter().enumerate() {
        let mut active: Option<(usize, StrokeKind)> = None;
        for r in 0..rows {
            let p0 = xform.point([x, grid.ys[r]]);
            let p1 = xform.point([x, grid.ys[r + 1]]);
            let stroke = if on_frame_edge(p0, p1, frame)
                || (c > 0 && c < cols && owner[r * cols + c - 1].is_some() && owner[r * cols + c - 1] == owner[r * cols + c])
            {
                None
            } else {
                let default_style = if table_tpl.thin_v.iter().any(|rule| rule.col == c && r >= rule.row_start && r < rule.row_end) {
                    BorderStyle::Thin
                } else {
                    BorderStyle::Thick
                };
                let left = if c > 0 {
                    owner[r * cols + c - 1].and_then(|idx| {
                        let cell = &table_tpl.cells[idx];
                        (cell.col + cell.col_span == c).then(|| cell.borders.as_ref().and_then(|b| b.right)).flatten()
                    })
                } else {
                    None
                };
                let right = if c < cols {
                    owner[r * cols + c].and_then(|idx| {
                        let cell = &table_tpl.cells[idx];
                        (cell.col == c).then(|| cell.borders.as_ref().and_then(|b| b.left)).flatten()
                    })
                } else {
                    None
                };
                resolve_edge(left, right, default_style).to_stroke_kind()
            };

            match (active, stroke) {
                (Some((_, cur)), Some(next)) if cur == next => {}
                (Some((start_r, cur)), next) => {
                    lines_out.push(SheetLine {
                        from: xform.point([x, grid.ys[start_r]]),
                        to: xform.point([x, grid.ys[r]]),
                        element: cur.element(),
                        stroke: cur,
                        width_mm: template.strokes_mm.width_mm(cur),
                    });
                    active = next.map(|s| (r, s));
                }
                (None, Some(next)) => active = Some((r, next)),
                (None, None) => {}
            }
        }
        if let Some((start_r, cur)) = active {
            lines_out.push(SheetLine {
                from: xform.point([x, grid.ys[start_r]]),
                to: xform.point([x, grid.ys[rows]]),
                element: cur.element(),
                stroke: cur,
                width_mm: template.strokes_mm.width_mm(cur),
            });
        }
    }
}

/// Settings-driven pagination rule for splitting long tables (e.g. BOMs) across drawing sheets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TablePaginationRule {
    pub max_height_mm: Option<f64>,
    pub max_body_rows: Option<usize>,
    pub repeat_header: bool,
    pub continuation_title_block: String,
}

impl TablePaginationRule {
    const DEFAULT_BLOCK: &'static str = "form2a";

    pub fn valid(&self) -> bool {
        self.max_height_mm.is_none_or(|h| h.is_finite() && h > 0.0)
            && self.max_body_rows != Some(0)
            && !self.continuation_title_block.trim().is_empty()
    }
}

impl Default for TablePaginationRule {
    fn default() -> Self {
        Self { max_height_mm: None, max_body_rows: None, repeat_header: true, continuation_title_block: Self::DEFAULT_BLOCK.into() }
    }
}

/// Fit a linked table above the title block and below any top stamps.
/// Continuations keep the sheet format and use the configured continuation title block.
pub fn layout_table_pages(template: &StandardTemplate, spec: &SheetSpec, table: &TableTemplate) -> Result<Vec<TableTemplate>, SheetError> {
    let (_, frame) = sheet_geometry(template, spec)?;
    let first = view_area(template, spec, frame);
    if table.total_width_mm() > first.w {
        return Err(SheetError::InvalidTemplate("table exceeds available sheet width".into()));
    }
    let rule = &template.table_pagination;
    let continuation = SheetSpec { title_block: Some(rule.continuation_title_block.clone()), ..spec.clone() };
    let next = view_area(template, &continuation, frame);
    let pages = paginate_table(table, first.h, next.h, rule)?;
    if pages.len() > 1 && !template.title_blocks.contains_key(&rule.continuation_title_block) {
        return Err(SheetError::UnknownTitleBlock(rule.continuation_title_block.clone()));
    }
    Ok(pages)
}

/// Place one table page at the upper left of the free drawing area.
pub fn append_table(
    sheet: &mut SheetLayout,
    template: &StandardTemplate,
    spec: &SheetSpec,
    table: &TableTemplate,
    props: &BTreeMap<String, String>,
    fonts: &FontStore,
) -> Result<(), SheetError> {
    validate_table("table", table)?;
    let area = view_area(template, spec, sheet.frame);
    if table.total_width_mm() > area.w || table.total_height_mm() > area.h {
        return Err(SheetError::InvalidTemplate("table exceeds available sheet area".into()));
    }
    let xform = BlockTransform::new(StampAnchor::FrameTopLeftInside, 0.0, area, table);
    let effective_props = merge_properties(&[props, &spec.properties]);
    let mut lines = Vec::new();
    let mut texts = Vec::new();
    place_table_block(template, table, xform, sheet.frame, &effective_props, fonts, &mut lines, &mut texts)?;
    sheet.lines.extend(lines);
    sheet.append_texts(texts);
    Ok(())
}

/// Place a table with its bottom edge flush against the top of the title block (or the bottom of
/// `sheet.frame` when no title block is active) and its right edge flush against the right inner
/// edge of `sheet.frame`. Returns the placed rectangle in sheet coordinates.
pub fn append_table_above_title_block(
    sheet: &mut SheetLayout,
    template: &StandardTemplate,
    spec: &SheetSpec,
    table: &TableTemplate,
    props: &BTreeMap<String, String>,
    fonts: &FontStore,
) -> Result<SheetRect, SheetError> {
    append_table_above_title_block_with_symbols(sheet, template, spec, table, props, fonts, &BTreeMap::new())
}

/// Place a table above the title block like [`append_table_above_title_block`], drawing
/// hole-summary signs in the given `(row, col)` cells.
#[allow(clippy::too_many_arguments)]
pub fn append_table_above_title_block_with_symbols(
    sheet: &mut SheetLayout,
    template: &StandardTemplate,
    spec: &SheetSpec,
    table: &TableTemplate,
    props: &BTreeMap<String, String>,
    fonts: &FontStore,
    symbols: &BTreeMap<(usize, usize), HoleSummarySymbol>,
) -> Result<SheetRect, SheetError> {
    validate_table("table", table)?;
    let tb = title_block_rect(template, spec, sheet.frame);
    let table_w = table.total_width_mm();
    let table_h = table.total_height_mm();
    let y_bottom = tb.map_or(sheet.frame.y, |r| r.y + r.h);
    let x_left = sheet.frame.x + sheet.frame.w - table_w;
    if x_left < sheet.frame.x - 1e-6 || y_bottom + table_h > sheet.frame.y + sheet.frame.h + 1e-6 {
        return Err(SheetError::InvalidTemplate("table exceeds available sheet area".into()));
    }
    let target = SheetRect { x: sheet.frame.x, y: y_bottom, w: sheet.frame.w, h: sheet.frame.h - (y_bottom - sheet.frame.y) };
    let xform = BlockTransform::new(StampAnchor::FrameBottomRightInside, 0.0, target, table);
    let effective_props = merge_properties(&[props, &spec.properties]);
    let mut lines = Vec::new();
    let mut texts = Vec::new();
    place_table_block_with_symbols(template, table, xform, sheet.frame, &effective_props, fonts, symbols, &mut lines, &mut texts)?;
    sheet.lines.extend(lines);
    sheet.append_texts(texts);
    Ok(SheetRect { x: x_left, y: y_bottom, w: table_w, h: table_h })
}

/// Place a table at `origin_mm` (`[x_left, y_bottom]` in sheet coordinates), clamped
/// deterministically inside `sheet.frame`. Returns the placed rectangle in sheet coordinates.
pub fn append_table_at(
    sheet: &mut SheetLayout,
    template: &StandardTemplate,
    spec: &SheetSpec,
    table: &TableTemplate,
    origin_mm: [f64; 2],
    props: &BTreeMap<String, String>,
    fonts: &FontStore,
) -> Result<SheetRect, SheetError> {
    append_table_at_with_symbols(sheet, template, spec, table, origin_mm, props, fonts, &BTreeMap::new())
}

/// Place a table at `origin_mm` like [`append_table_at`], drawing hole-summary signs in the
/// given `(row, col)` cells.
#[allow(clippy::too_many_arguments)]
pub fn append_table_at_with_symbols(
    sheet: &mut SheetLayout,
    template: &StandardTemplate,
    spec: &SheetSpec,
    table: &TableTemplate,
    origin_mm: [f64; 2],
    props: &BTreeMap<String, String>,
    fonts: &FontStore,
    symbols: &BTreeMap<(usize, usize), HoleSummarySymbol>,
) -> Result<SheetRect, SheetError> {
    validate_table("table", table)?;
    let table_w = table.total_width_mm();
    let table_h = table.total_height_mm();
    if table_w > sheet.frame.w + 1e-6 || table_h > sheet.frame.h + 1e-6 {
        return Err(SheetError::InvalidTemplate("table exceeds available sheet area".into()));
    }
    let max_x = (sheet.frame.x + sheet.frame.w - table_w).max(sheet.frame.x);
    let max_y = (sheet.frame.y + sheet.frame.h - table_h).max(sheet.frame.y);
    let x_left = origin_mm[0].clamp(sheet.frame.x, max_x);
    let y_bottom = origin_mm[1].clamp(sheet.frame.y, max_y);
    let target = SheetRect { x: x_left, y: y_bottom, w: table_w, h: table_h };
    let xform = BlockTransform::new(StampAnchor::FrameBottomRightInside, 0.0, target, table);
    let effective_props = merge_properties(&[props, &spec.properties]);
    let mut lines = Vec::new();
    let mut texts = Vec::new();
    place_table_block_with_symbols(template, table, xform, sheet.frame, &effective_props, fonts, symbols, &mut lines, &mut texts)?;
    sheet.lines.extend(lines);
    sheet.append_texts(texts);
    Ok(target)
}

/// Splits `table` top-to-bottom across multiple sheets without breaking `row_span` groups.
/// Repeats the top `table.header_rows` on continuation sheets when `rule.repeat_header` is true.
pub fn paginate_table(
    table: &TableTemplate,
    first_page_height_mm: f64,
    next_page_height_mm: f64,
    rule: &TablePaginationRule,
) -> Result<Vec<TableTemplate>, SheetError> {
    validate_table("table", table)?;
    let rows = table.rows_mm.len();
    let header_rows = table.header_rows;
    if rows <= header_rows {
        if table.total_height_mm() > rule.max_height_mm.map_or(first_page_height_mm, |m| first_page_height_mm.min(m)) {
            return Err(SheetError::InvalidTemplate("table header exceeds available page height".into()));
        }
        return Ok(vec![table.clone()]);
    }
    // Each merged span ties all rows up to its end into one indivisible group.
    let mut ends: Vec<_> = (1..=rows).collect();
    let mut header_cells = Vec::new();
    for cell in &table.cells {
        if cell.row < header_rows && cell.row + cell.row_span > header_rows {
            return Err(SheetError::InvalidTemplate("header cell span crosses into table body".into()));
        }
        if cell.row < header_rows {
            header_cells.push(cell.clone());
        }
        ends[cell.row] = ends[cell.row].max(cell.row + cell.row_span);
    }
    let mut groups = Vec::new();
    let mut start = header_rows;
    let mut end = start;
    for (row, &span_end) in ends.iter().enumerate().skip(header_rows) {
        end = end.max(span_end);
        if row + 1 == end {
            groups.push((start, end));
            start = end;
        }
    }

    // Reuse the span buffer to route cells to their pages in input order.
    let mut page_by_row = ends;
    let mut body_starts = Vec::new();
    let header_h: f64 = table.rows_mm[..header_rows].iter().sum();
    let mut pages = Vec::new();
    let mut group_idx = 0;

    while group_idx < groups.len() {
        let page_idx = pages.len();
        let raw_cap = if page_idx == 0 { first_page_height_mm } else { next_page_height_mm };
        let page_cap = rule.max_height_mm.map_or(raw_cap, |m| raw_cap.min(m));
        let include_header = page_idx == 0 || rule.repeat_header;

        let mut used_h = if include_header { header_h } else { 0.0 };
        let mut body_rows = 0usize;
        let start_group = group_idx;

        while group_idx < groups.len() {
            let (g_start, g_end) = groups[group_idx];
            let next_h = table.rows_mm[g_start..g_end].iter().fold(used_h, |h, row| h + row);
            let g_rows = g_end - g_start;
            let fits_h = next_h <= page_cap;
            let fits_rows = rule.max_body_rows.is_none_or(|limit| body_rows + g_rows <= limit);
            if !fits_h || !fits_rows {
                break;
            }
            used_h = next_h;
            body_rows += g_rows;
            group_idx += 1;
        }

        if group_idx == start_group {
            return Err(SheetError::InvalidTemplate("table row group exceeds available page height".into()));
        }

        let body_start = groups[start_group].0;
        let body_end = groups[group_idx - 1].1;
        page_by_row[body_start..body_end].fill(page_idx);
        body_starts.push(body_start);
        let mut page = slice_table_page(table, include_header, body_start, body_end);
        if include_header {
            page.cells.clone_from(&header_cells);
        }
        pages.push(page);
    }
    for cell in &table.cells {
        if cell.row >= header_rows {
            let idx = page_by_row[cell.row];
            let page = &mut pages[idx];
            let mut moved = cell.clone();
            moved.row = page.header_rows + (cell.row - body_starts[idx]);
            page.cells.push(moved);
        }
    }
    Ok(pages)
}

fn slice_table_page(table: &TableTemplate, include_header: bool, body_start: usize, body_end: usize) -> TableTemplate {
    let header_rows = if include_header { table.header_rows } else { 0 };
    let mut rows_mm = Vec::with_capacity(header_rows + (body_end - body_start));
    if include_header {
        rows_mm.extend_from_slice(&table.rows_mm[..table.header_rows]);
    }
    rows_mm.extend_from_slice(&table.rows_mm[body_start..body_end]);

    let mut thin_h = Vec::new();
    let mut thin_v = Vec::new();

    if include_header {
        for rule in &table.thin_h {
            if rule.row <= table.header_rows {
                thin_h.push(*rule);
            }
        }
        for rule in &table.thin_v {
            let rs = rule.row_start;
            let re = rule.row_end.min(table.header_rows);
            if rs < re {
                thin_v.push(ThinVertical { col: rule.col, row_start: rs, row_end: re });
            }
        }
    }

    for rule in &table.thin_h {
        if rule.row >= body_start && rule.row <= body_end {
            thin_h.push(ThinHorizontal { row: header_rows + (rule.row - body_start), col_start: rule.col_start, col_end: rule.col_end });
        }
    }
    for rule in &table.thin_v {
        let rs = rule.row_start.max(body_start);
        let re = rule.row_end.min(body_end);
        if rs < re {
            thin_v.push(ThinVertical { col: rule.col, row_start: header_rows + (rs - body_start), row_end: header_rows + (re - body_start) });
        }
    }

    TableTemplate { columns_mm: table.columns_mm.clone(), rows_mm, header_rows, auto_merge: table.auto_merge, thin_h, thin_v, cells: Vec::new() }
}

/// Exact mapping from table-local coordinates `(tx, ty_down)` to sheet coordinates `(sx, sy_up)`
/// for standard 0°, 90°, 180°, 270° block placements.
struct BlockTransform {
    origin: [f64; 2],
    width: f64,
    height: f64,
    rotation_deg: i32,
}

impl BlockTransform {
    fn new(anchor: StampAnchor, rotation_deg: f64, frame: SheetRect, table: &TableTemplate) -> Self {
        let (tw, th) = (table.total_width_mm(), table.total_height_mm());
        let rot = (rotation_deg as i32).rem_euclid(360);
        let (bw, bh) = match rot {
            90 | 270 => (th, tw),
            _ => (tw, th),
        };
        let origin = match anchor {
            StampAnchor::FrameBottomRightInside => [frame.x + frame.w - bw, frame.y],
            StampAnchor::FrameBottomLeftOutside => [frame.x - bw, frame.y],
            StampAnchor::FrameTopLeftInside => [frame.x, frame.y + frame.h - bh],
        };
        Self { origin, width: tw, height: th, rotation_deg: rot }
    }

    fn point(&self, local: [f64; 2]) -> [f64; 2] {
        let [tx, ty] = local;
        match self.rotation_deg {
            90 => [self.origin[0] + ty, self.origin[1] + tx],
            180 => [self.origin[0] + self.width - tx, self.origin[1] + ty],
            270 => [self.origin[0] + self.height - ty, self.origin[1] + self.width - tx],
            _ => [self.origin[0] + tx, self.origin[1] + self.height - ty],
        }
    }
}

/// Area available for views, after reserving the full horizontal bands used by inside stamps.
pub fn view_area(template: &StandardTemplate, spec: &SheetSpec, frame: SheetRect) -> SheetRect {
    let title = spec.title_block.as_deref().unwrap_or(&template.default_title_block);
    let mut bottom = if title.is_empty() { 0.0 } else { template.title_blocks.get(title).map_or(0.0, TableTemplate::total_height_mm) };
    let mut top: f64 = 0.0;
    for stamp in &template.side_stamps {
        let height = match (stamp.rotation_deg as i32).rem_euclid(360) {
            90 | 270 => stamp.table.total_width_mm(),
            _ => stamp.table.total_height_mm(),
        };
        match stamp.anchor {
            StampAnchor::FrameBottomRightInside => bottom = bottom.max(height),
            StampAnchor::FrameTopLeftInside => top = top.max(height),
            StampAnchor::FrameBottomLeftOutside => {}
        }
    }
    SheetRect { y: frame.y + bottom, h: frame.h - bottom - top, ..frame }
}

/// Returns the rectangle inside `frame` occupied by the active title block, or `None` if no
/// title block is selected or found in `template`.
pub fn title_block_rect(template: &StandardTemplate, spec: &SheetSpec, frame: SheetRect) -> Option<SheetRect> {
    let tb_name = spec.title_block.as_deref().unwrap_or(&template.default_title_block);
    if tb_name.is_empty() {
        return None;
    }
    let tb = template.title_blocks.get(tb_name)?;
    let (w, h) = (tb.total_width_mm(), tb.total_height_mm());
    Some(SheetRect { x: frame.x + frame.w - w, y: frame.y, w, h })
}

/// Returns the width of the active title block in millimetres, or `frame.w` when no title block
/// is active.
pub fn title_block_width_mm(template: &StandardTemplate, spec: &SheetSpec, frame: SheetRect) -> f64 {
    title_block_rect(template, spec, frame).map_or(frame.w, |r| r.w)
}

/// Rectangles inside `frame` occupied by the title block and inside side stamps.
pub fn reserved_rects(template: &StandardTemplate, spec: &SheetSpec, frame: SheetRect) -> Vec<SheetRect> {
    let mut rects = Vec::new();
    let block_rect = |table: &TableTemplate, anchor: StampAnchor, rotation_deg: f64| {
        let (tw, th) = (table.total_width_mm(), table.total_height_mm());
        let rot = (rotation_deg as i32).rem_euclid(360);
        let (bw, bh) = match rot {
            90 | 270 => (th, tw),
            _ => (tw, th),
        };
        let xform = BlockTransform::new(anchor, rotation_deg, frame, table);
        SheetRect { x: xform.origin[0], y: xform.origin[1], w: bw, h: bh }
    };
    if let Some(tb) = title_block_rect(template, spec, frame) {
        rects.push(tb);
    }
    for stamp in &template.side_stamps {
        match stamp.anchor {
            StampAnchor::FrameBottomRightInside | StampAnchor::FrameTopLeftInside => {
                rects.push(block_rect(&stamp.table, stamp.anchor, stamp.rotation_deg));
            }
            StampAnchor::FrameBottomLeftOutside => {}
        }
    }
    rects
}

/// Laid-out technical requirements: lines of text and the occupied column rectangles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TechnicalRequirementsLayout {
    pub texts: Vec<PlacedText>,
    pub column_rects: Vec<SheetRect>,
}

/// Wraps `text` by whitespace to `max_width` measured with the font face.
fn wrap_technical_requirement(text: &str, max_width: f64, text_style: &TextStyle, face: &FontFace) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let height = text_style.height_mm;
    let width_factor = text_style.width_factor;
    if face.measure_width_mm(text, height, width_factor) <= max_width {
        return vec![text.to_owned()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if current.is_empty() {
            current.push_str(word);
            continue;
        }
        let candidate = format!("{current} {word}");
        if face.measure_width_mm(&candidate, height, width_factor) <= max_width {
            current = candidate;
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Lays out technical requirement items above the bottom-right title block (GOST 2.316),
/// wrapping long lines and overflowing into columns to the left when the frame height ends.
pub fn layout_technical_requirements_detailed(
    lines: &[String],
    frame: SheetRect,
    title_width_mm: f64,
    view_bottom_y: f64,
    text_style: &TextStyle,
    face: &FontFace,
) -> TechnicalRequirementsLayout {
    let items: Vec<&str> = lines.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if items.is_empty() {
        return TechnicalRequirementsLayout { texts: Vec::new(), column_rects: Vec::new() };
    }
    let single = items.len() == 1;
    let right_x = frame.x + frame.w - title_width_mm.min(frame.w) + 5.0;
    let min_x = frame.x + 5.0;
    let column_width = (title_width_mm.min(frame.w) - 10.0).clamp(1.0, 185.0);
    let height = text_style.height_mm;
    let step = 1.5 * height;
    let y0 = view_bottom_y + 10.0;
    let max_top = frame.y + frame.h - 5.0;
    let max_baseline = max_top - height;
    let capacity = if max_baseline < y0 { 1 } else { ((max_baseline - y0) / step).floor() as usize + 1 };

    let mut wrapped = Vec::new();
    for (index, item) in items.into_iter().enumerate() {
        let formatted =
            if single || item.starts_with(|c: char| c.is_ascii_digit() || c == '*') { item.to_owned() } else { format!("{} {item}", index + 1) };
        wrapped.extend(wrap_technical_requirement(&formatted, column_width, text_style, face));
    }
    if wrapped.is_empty() {
        return TechnicalRequirementsLayout { texts: Vec::new(), column_rects: Vec::new() };
    }

    let mut texts = Vec::with_capacity(wrapped.len());
    let mut column_rects = Vec::new();
    let mut column_x = right_x;
    let mut start = 0usize;
    while start < wrapped.len() {
        let end = (start + capacity).min(wrapped.len());
        let chunk = &wrapped[start..end];
        let count = chunk.len();
        let mut max_width = 0.0_f64;
        for (row, line) in chunk.iter().enumerate() {
            let width_mm = face.measure_width_mm(line, height, text_style.width_factor);
            max_width = max_width.max(width_mm);
            let y = y0 + (count - 1 - row) as f64 * step;
            texts.push(PlacedText {
                element: DrawingElement::Text,
                text: line.clone(),
                anchor: [column_x, y],
                width_mm,
                style: text_style.clone(),
                align: Align::Left,
                compressed: false,
            });
        }
        column_rects.push(SheetRect { x: column_x, y: y0, w: max_width, h: (count - 1) as f64 * step + height });
        start = end;
        if start < wrapped.len() {
            let next_x = column_x - column_width - 10.0;
            column_x = if next_x >= min_x { next_x } else { min_x };
        }
    }
    TechnicalRequirementsLayout { texts, column_rects }
}

/// Lays out technical requirement items above the bottom-right title block (GOST 2.316).
pub fn layout_technical_requirements(
    lines: &[String],
    frame: SheetRect,
    title_width_mm: f64,
    view_bottom_y: f64,
    text_style: &TextStyle,
    face: &FontFace,
) -> Vec<PlacedText> {
    layout_technical_requirements_detailed(lines, frame, title_width_mm, view_bottom_y, text_style, face).texts
}

fn compute_sheet_hash(
    format: &str,
    size_mm: [f64; 2],
    origin_x_mm: f64,
    frame: SheetRect,
    lines: &[SheetLine],
    texts: &[PlacedText],
    colors: &BTreeMap<DrawingElement, [u8; 3]>,
) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"mcadr-drawing-sheet-v1");
    h.update(&(format.len() as u64).to_le_bytes());
    h.update(format.as_bytes());
    hash_f64(&mut h, size_mm[0]);
    hash_f64(&mut h, size_mm[1]);
    hash_f64(&mut h, origin_x_mm);
    hash_f64(&mut h, frame.x);
    hash_f64(&mut h, frame.y);
    hash_f64(&mut h, frame.w);
    hash_f64(&mut h, frame.h);
    h.update(&(lines.len() as u64).to_le_bytes());
    for line in lines {
        hash_f64(&mut h, line.from[0]);
        hash_f64(&mut h, line.from[1]);
        hash_f64(&mut h, line.to[0]);
        hash_f64(&mut h, line.to[1]);
        h.update(&[match line.stroke {
            StrokeKind::Thick => 1,
            StrokeKind::Thin => 0,
        }]);
        hash_f64(&mut h, line.width_mm);
    }
    h.update(&(texts.len() as u64).to_le_bytes());
    for t in texts {
        h.update(&(t.text.len() as u64).to_le_bytes());
        h.update(t.text.as_bytes());
        hash_f64(&mut h, t.anchor[0]);
        hash_f64(&mut h, t.anchor[1]);
        hash_f64(&mut h, t.width_mm);
        hash_f64(&mut h, t.style.height_mm);
        hash_f64(&mut h, t.style.width_factor);
        hash_f64(&mut h, t.style.angle_deg);
        h.update(&[u8::from(t.style.bold)]);
    }
    // Preserve legacy hashes for drawings with the original all-black palette.
    for (&element, color) in colors {
        if *color != [0; 3] {
            h.update(LayerAssignments::field_key(element).as_bytes());
            h.update(color);
        }
    }
    *h.finalize().as_bytes()
}

fn hash_f64(h: &mut blake3::Hasher, value: f64) {
    // Normalize -0.0 to +0.0 for deterministic hashing.
    let v = if value == 0.0 { 0.0 } else { value };
    h.update(&v.to_bits().to_le_bytes());
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
    }

    fn eskd_template() -> StandardTemplate {
        let value = crate::standard_files::built_in_eskd().unwrap();
        let template: StandardTemplate = serde_json::from_value(value).unwrap();
        template.validate().unwrap();
        template
    }

    fn bundled_fonts() -> FontStore {
        FontStore::load_dirs(&[repo_root().join("fonts")]).unwrap()
    }

    #[test]
    fn view_gap_defaults_to_ten_and_rejects_negative() {
        let mut value = crate::standard_files::built_in_eskd().unwrap();
        assert_eq!(value["view_gap_mm"], 10.0);
        value.as_object_mut().unwrap().remove("view_gap_mm");
        let mut template: StandardTemplate = serde_json::from_value(value).unwrap();
        assert_eq!(template.view_gap_mm, 10.0);
        template.view_gap_mm = -1.0;
        assert!(template.validate().unwrap_err().to_string().contains("view_gap_mm"));
        template.view_gap_mm = f64::NAN;
        assert!(template.validate().is_err());
        template.view_gap_mm = 0.0;
        template.validate().unwrap();
    }

    #[test]
    fn drawing_automation_defaults_roundtrip_and_validate() {
        let mut value = crate::standard_files::built_in_eskd().unwrap();
        value.as_object_mut().unwrap().remove("automation");
        let legacy: StandardTemplate = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(legacy.automation, DrawingAutomationSettings::default());
        legacy.validate().unwrap();
        assert!(legacy.automation.leader_auto_ending_by_target);
        assert!(legacy.automation.leader_avoid_obstacles);
        assert!(legacy.automation.leader_check_intersections);
        assert!(legacy.automation.tt_check_reference_sync);
        assert!(legacy.automation.tt_check_letter_links);

        // Older standard templates without the leader automation fields keep their defaults.
        let mut old_automation = value.clone();
        old_automation["automation"] = serde_json::to_value(DrawingAutomationSettings::default()).unwrap();
        if let Some(map) = old_automation["automation"].as_object_mut() {
            for key in [
                "leader_auto_ending_by_target",
                "leader_avoid_obstacles",
                "leader_check_intersections",
                "tt_check_reference_sync",
                "tt_check_letter_links",
            ] {
                map.remove(key);
            }
        }
        let old: StandardTemplate = serde_json::from_value(old_automation).unwrap();
        assert_eq!(old.automation, DrawingAutomationSettings::default());

        let mut custom = legacy;
        custom.automation.bend_flange_mode = BendFlangeDimMode::Inner;
        custom.automation.bend_angle_mode = BendAngleDimMode::All;
        custom.automation.bend_radius_mode = BendRadiusDimMode::None;
        custom.automation.bend_chain_mode = BendChainMode::OverallPlusRefChain;
        custom.automation.flat_orientation = FlatViewOrientation::Vertical;
        custom.automation.max_dim_tiers_per_side = 5;
        custom.automation.reference_suffix = " (ref)".into();
        custom.automation.leader_auto_ending_by_target = false;
        custom.automation.leader_avoid_obstacles = false;
        custom.automation.leader_check_intersections = false;
        custom.automation.tt_check_reference_sync = false;
        custom.automation.tt_check_letter_links = false;
        let json = serde_json::to_string(&custom).unwrap();
        let back = StandardTemplate::from_json(&json).unwrap();
        assert_eq!(back.automation, custom.automation);

        let mut bad = custom.clone();
        bad.automation.max_dim_tiers_per_side = 0;
        assert!(bad.validate().is_err());

        let mut bad_clear = custom.clone();
        bad_clear.automation.break_feature_clearance_mm = 0.1;
        assert!(bad_clear.validate().is_err());

        let mut bad_suffix = custom;
        bad_suffix.automation.reference_suffix = "123456789".into();
        assert!(bad_suffix.validate().is_err());
    }

    #[test]
    fn bend_style_and_automation_fields_keep_legacy_defaults() {
        let legacy_leaders: LeaderStyle = serde_json::from_str(r#"{"ending":"dot"}"#).unwrap();
        assert_eq!(legacy_leaders.bend_direction_on_callout, BendCalloutDirectionMode::None);
        assert!(legacy_leaders.bend_show_ls_callout);
        assert_eq!(legacy_leaders.bend_table_angle_mode, BendTableAngleMode::InnerAngle);
        assert!(legacy_leaders.valid());
        assert_eq!(legacy_leaders, LeaderStyle { ending: LeaderEnding::Dot, ..LeaderStyle::default() });

        let custom = LeaderStyle {
            bend_ending: LeaderEnding::Arrow,
            bend_direction_on_callout: BendCalloutDirectionMode::Text,
            bend_show_ls_callout: false,
            bend_table_angle_mode: BendTableAngleMode::TurnAngle,
            ..LeaderStyle::default()
        };
        assert!(custom.valid());
        let roundtrip: LeaderStyle = serde_json::from_value(serde_json::to_value(custom).unwrap()).unwrap();
        assert_eq!(roundtrip, custom);
        let arrow: LeaderStyle = serde_json::from_str(r#"{"bend_direction_on_callout":"arrow"}"#).unwrap();
        assert_eq!(arrow.bend_direction_on_callout, BendCalloutDirectionMode::Arrow);

        let legacy_automation: DrawingAutomationSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy_automation, DrawingAutomationSettings::default());
        assert!(legacy_automation.bend_check_table_sync);
        assert!(legacy_automation.bend_check_angle_match_end_view);
        assert!(legacy_automation.bend_check_callout_collisions);
        assert!(legacy_automation.valid());

        let custom_automation = DrawingAutomationSettings {
            bend_check_table_sync: false,
            bend_check_angle_match_end_view: false,
            bend_check_callout_collisions: false,
            ..DrawingAutomationSettings::default()
        };
        let roundtrip: DrawingAutomationSettings = serde_json::from_value(serde_json::to_value(&custom_automation).unwrap()).unwrap();
        assert_eq!(roundtrip, custom_automation);
    }

    #[test]
    fn hole_table_style_defaults_roundtrip_and_validate() {
        let defaults = HoleTableStyle::default();
        assert_eq!(defaults.hole_table_mode, HoleTableMode::Coordinate);
        assert_eq!(defaults.hole_summary_marker, HoleSummaryMarker::Letter);
        assert!(defaults.hole_show_datum_axes);
        assert_eq!(defaults.hole_sort_order, HoleTableSortOrder::ByXY);
        assert!(!defaults.hole_fit_stamp_width);
        assert!(defaults.valid());
        assert_eq!(serde_json::from_str::<HoleTableStyle>("{}").unwrap(), defaults);
        assert!(serde_json::from_str::<HoleTableStyle>(r#"{"unknown":true}"#).is_err());

        let mut value = crate::standard_files::built_in_eskd().unwrap();
        value.as_object_mut().unwrap().remove("hole_table");
        let legacy: StandardTemplate = serde_json::from_value(value).unwrap();
        assert_eq!(legacy.hole_table, defaults);
        legacy.validate().unwrap();

        let custom = HoleTableStyle {
            hole_table_mode: HoleTableMode::Summary,
            hole_summary_marker: HoleSummaryMarker::Symbol,
            hole_show_datum_axes: false,
            hole_sort_order: HoleTableSortOrder::ByDiameterThenXY,
            hole_fit_stamp_width: true,
        };
        assert!(custom.valid());
        let json = serde_json::to_value(custom).unwrap();
        assert_eq!(json["hole_table_mode"], "summary");
        assert_eq!(json["hole_summary_marker"], "symbol");
        let roundtrip: HoleTableStyle = serde_json::from_value(json).unwrap();
        assert_eq!(roundtrip, custom);

        let mut template = eskd_template();
        assert_eq!(template.hole_table, defaults);
        template.hole_table = custom;
        let encoded = serde_json::to_string(&template).unwrap();
        assert_eq!(StandardTemplate::from_json(&encoded).unwrap().hole_table, custom);
    }

    #[test]
    fn summary_symbol_segments_are_deterministic_finite_and_bounded() {
        let center = [12.5, -3.0];
        let size = 4.0;
        let symbols = [HoleSummarySymbol::Quadrant, HoleSummarySymbol::Half, HoleSummarySymbol::ThreeQuarters, HoleSummarySymbol::Diagonals];
        let mut all = Vec::new();
        for symbol in symbols {
            let segments = summary_symbol_segments(symbol, center, size);
            assert!(!segments.is_empty(), "{symbol:?}");
            assert_eq!(segments, summary_symbol_segments(symbol, center, size), "{symbol:?}");
            assert!(segments.len() >= 18, "{symbol:?}");
            for [from, to] in &segments {
                for p in [from, to] {
                    assert!(p[0].is_finite() && p[1].is_finite(), "{symbol:?}");
                    assert!((p[0] - center[0]).abs() <= size * 0.625 + 1e-12, "{symbol:?}: {p:?}");
                    assert!((p[1] - center[1]).abs() <= size * 0.625 + 1e-12, "{symbol:?}: {p:?}");
                }
            }
            all.push(segments);
        }
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(all[i], all[j], "signs {i} and {j} must differ");
            }
        }

        // Circle first (closed 16-gon), then the centreline cross.
        let quadrant = summary_symbol_segments(HoleSummarySymbol::Quadrant, center, size);
        assert_eq!(quadrant[..16].iter().map(|_| 1).sum::<usize>(), 16);
        assert_eq!(quadrant[15][1], quadrant[0][0]);
        let arm = size * 0.625;
        assert_eq!(quadrant[16], [[center[0] - arm, center[1]], [center[0] + arm, center[1]]]);
        assert_eq!(quadrant[17], [[center[0], center[1] - arm], [center[0], center[1] + arm]]);

        // Filled quadrants by orientation of the fan rays (angles in drawing coordinates, Y up).
        let fill = |symbol| summary_symbol_segments(symbol, center, size)[18..].to_vec();
        let in_ne = |p: [f64; 2]| p[0] >= center[0] - 1e-12 && p[1] >= center[1] - 1e-12;
        let in_se = |p: [f64; 2]| p[0] >= center[0] - 1e-12 && p[1] <= center[1] + 1e-12;
        let in_sw = |p: [f64; 2]| p[0] <= center[0] + 1e-12 && p[1] <= center[1] + 1e-12;
        let in_nw = |p: [f64; 2]| p[0] <= center[0] + 1e-12 && p[1] >= center[1] - 1e-12;

        let quarter = fill(HoleSummarySymbol::Quadrant);
        assert_eq!(quarter.len(), 20);
        assert!(quarter.iter().all(|[_, to]| in_ne(*to)));

        let half = fill(HoleSummarySymbol::Half);
        assert_eq!(half.len(), 40);
        assert!(half.iter().all(|[_, to]| in_ne(*to) || in_se(*to)));

        let three = fill(HoleSummarySymbol::ThreeQuarters);
        assert_eq!(three.len(), 60);
        assert!(three.iter().all(|[_, to]| in_ne(*to) || in_se(*to) || in_sw(*to)));
        assert!(three.iter().any(|[_, to]| in_sw(*to)));

        let diagonals = fill(HoleSummarySymbol::Diagonals);
        assert_eq!(diagonals.len(), 40);
        assert!(diagonals.iter().all(|[_, to]| in_se(*to) || in_nw(*to)));
        assert!(diagonals.iter().any(|[_, to]| to[0] > center[0] && to[1] < center[1]));
        assert!(diagonals.iter().any(|[_, to]| to[0] < center[0] && to[1] > center[1]));
        assert!(!diagonals.iter().any(|[_, to]| to[0] > center[0] && to[1] > center[1]));
        assert!(!diagonals.iter().any(|[_, to]| to[0] < center[0] && to[1] < center[1]));

        for bad_size in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(summary_symbol_segments(HoleSummarySymbol::Quadrant, center, bad_size).is_empty());
        }
        assert!(summary_symbol_segments(HoleSummarySymbol::Quadrant, [f64::NAN, 0.0], size).is_empty());
    }

    #[test]
    fn standard_tables_round_trip_and_validate_their_grid() {
        let mut standard = eskd_template();
        assert!(standard.tables.is_empty());
        assert!(serde_json::to_value(&standard).unwrap().get("tables").is_none());
        standard.tables.insert("Bends".into(), standard.title_blocks["form1"].clone());
        let encoded = serde_json::to_string(&standard).unwrap();
        assert_eq!(StandardTemplate::from_json(&encoded).unwrap(), standard);
        standard.tables.get_mut("Bends").unwrap().columns_mm.clear();
        assert!(standard.validate().unwrap_err().to_string().contains("Bends"));
    }

    #[test]
    fn hatch_style_defaults_round_trips_and_validates_limits() {
        let defaults = HatchStyle::default();
        assert_eq!(defaults, HatchStyle { angle_deg: 45.0, step_mm: 2.5, narrow_fill_mm: 2.0, text_gap_mm: 1.0 });
        assert_eq!(serde_json::from_str::<HatchStyle>("{}").unwrap(), defaults);
        assert!(serde_json::from_str::<HatchStyle>(r#"{"angle_deg":30,"extra":1}"#).is_err());

        let mut value = crate::standard_files::built_in_eskd().unwrap();
        assert_eq!(value["hatch"], serde_json::json!({"angle_deg":45.0,"step_mm":2.5,"narrow_fill_mm":2.0,"text_gap_mm":1.0}));
        value.as_object_mut().unwrap().remove("hatch");
        let legacy = StandardTemplate::from_json(&value.to_string()).unwrap();
        assert_eq!(legacy.hatch, defaults);
        let encoded = serde_json::to_string(&legacy).unwrap();
        assert_eq!(StandardTemplate::from_json(&encoded).unwrap(), legacy);
        value["hatch"] = serde_json::json!({"angle_deg":45.0,"unknown":1});
        assert!(StandardTemplate::from_json(&value.to_string()).is_err());

        let mut invalid = legacy.clone();
        invalid.hatch.step_mm = 0.5;
        let message = invalid.validate().unwrap_err().to_string();
        assert!(message.contains("hatch"), "{message}");

        let mut style = HatchStyle { angle_deg: 30.0, step_mm: 4.0, narrow_fill_mm: 1.5, text_gap_mm: 0.5 };
        assert_eq!(serde_json::from_str::<HatchStyle>(&serde_json::to_string(&style).unwrap()).unwrap(), style);

        for angle in [-89.0, -1.0, 1.0, 89.0] {
            style.angle_deg = angle;
            assert!(style.valid(), "angle {angle}");
        }
        for angle in [0.0, -0.0, 90.0, -90.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            style.angle_deg = angle;
            assert!(!style.valid(), "angle {angle}");
        }
        style.angle_deg = 45.0;
        for step in [1.0, 10.0] {
            style.step_mm = step;
            assert!(style.valid(), "step {step}");
        }
        for step in [0.999, 10.001, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            style.step_mm = step;
            assert!(!style.valid(), "step {step}");
        }
        style.step_mm = 2.5;
        for narrow in [0.0, 5.0] {
            style.narrow_fill_mm = narrow;
            assert!(style.valid(), "narrow {narrow}");
        }
        for narrow in [-0.001, 5.001, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            style.narrow_fill_mm = narrow;
            assert!(!style.valid(), "narrow {narrow}");
        }
        style.narrow_fill_mm = 2.0;
        for gap in [0.0, 5.0] {
            style.text_gap_mm = gap;
            assert!(style.valid(), "gap {gap}");
        }
        for gap in [-0.001, 5.001, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            style.text_gap_mm = gap;
            assert!(!style.valid(), "gap {gap}");
        }
        style.text_gap_mm = 1.0;
        assert!(style.valid());
        let eskd = eskd_template();
        assert_eq!(eskd.hatch, defaults);
    }

    #[test]
    fn smart_dimension_rules_default_round_trip_and_validate_overrides() {
        let defaults = SmartDimensionRules::default();
        assert_eq!(defaults.direction_zone_deg, 15.0);
        assert_eq!(defaults.zero_offset_direction, LinearDirection::Horizontal);
        assert!(defaults.canonical_axis_edges);
        assert!(defaults.chamfer_candidate && defaults.chamfer_linear_alternative && defaults.chamfer_before_linear);
        assert!(defaults.cylinder_silhouette_diameter && defaults.arc_radius && defaults.circle_diameter);
        assert!(defaults.parallel_edges_distance && defaults.nonparallel_edges_angle);
        assert_eq!(defaults.circle_diameter_style, DiameterStyle::Inside);
        assert_eq!(defaults.cylinder_diameter_style, DiameterStyle::Outside);
        assert_eq!(defaults.radius_style, RadiusStyle::Short);
        assert!(!defaults.chamfer_omitted);
        assert!(defaults.keep_active_after_placement && defaults.switch_to_pair_on_second_click && defaults.tab_only_on_ambiguity);
        assert!(defaults.valid());
        assert_eq!(serde_json::from_str::<SmartDimensionRules>("{}").unwrap(), defaults);
        assert!(serde_json::from_str::<SmartDimensionRules>(r#"{"direction_zone_deg":20,"unknown":1}"#).is_err());

        let mut value = crate::standard_files::built_in_eskd().unwrap();
        value.as_object_mut().unwrap().remove("smart_dimensions");
        let legacy = StandardTemplate::from_json(&value.to_string()).unwrap();
        assert_eq!(legacy.smart_dimensions, defaults);
        let encoded = serde_json::to_string(&legacy).unwrap();
        assert_eq!(StandardTemplate::from_json(&encoded).unwrap(), legacy);

        let mut overridden = defaults;
        overridden.direction_zone_deg = 30.0;
        overridden.chamfer_before_linear = false;
        overridden.cylinder_diameter_style = DiameterStyle::Stepped;
        overridden.radius_style = RadiusStyle::Center;
        overridden.zero_offset_direction = LinearDirection::Vertical;
        assert!(overridden.valid());
        let round_trip: SmartDimensionRules = serde_json::from_str(&serde_json::to_string(&overridden).unwrap()).unwrap();
        assert_eq!(round_trip, overridden);

        for invalid in [
            SmartDimensionRules { direction_zone_deg: -1.0, ..defaults },
            SmartDimensionRules { direction_zone_deg: 45.001, ..defaults },
            SmartDimensionRules { direction_zone_deg: f64::NAN, ..defaults },
            SmartDimensionRules { direction_zone_deg: f64::INFINITY, ..defaults },
            SmartDimensionRules { cylinder_diameter_style: DiameterStyle::Inside, ..defaults },
            SmartDimensionRules { cylinder_diameter_style: DiameterStyle::Holes, ..defaults },
        ] {
            assert!(!invalid.valid(), "{invalid:?}");
        }
        let mut invalid_template = eskd_template();
        invalid_template.smart_dimensions.direction_zone_deg = 90.0;
        assert!(invalid_template.validate().unwrap_err().to_string().contains("smart dimension"));
    }

    #[test]
    fn section_mark_style_defaults_round_trips_and_validates_limits() {
        let defaults = SectionMarkStyle::default();
        assert_eq!(
            defaults,
            SectionMarkStyle {
                stroke_length_mm: 10.0,
                bend_stroke_length_mm: 6.0,
                stroke_width_factor: 1.5,
                offset_mm: 2.5,
                arrow_length_mm: 5.0,
                arrow_width_mm: 1.5,
                arrow_stem_mm: 5.0,
                letter_height_factor: 2.0,
                alphabet: "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯ".into(),
                excluded_letters: "ЙОХЪЫЬ".into(),
            }
        );
        assert_eq!(defaults.allowed_letters().into_iter().collect::<String>(), "АБВГДЕЁЖЗИКЛМНПРСТУФЦЧШЩЭЮЯ");
        assert_eq!(serde_json::from_str::<SectionMarkStyle>("{}").unwrap(), defaults);
        assert!(serde_json::from_str::<SectionMarkStyle>(r#"{"offset_mm":2,"extra":1}"#).is_err());
        // Older standards without alphabet/excluded letters receive the ESKD defaults.
        let legacy_section = serde_json::from_str::<SectionMarkStyle>(
            r#"{"stroke_length_mm":12,"stroke_width_factor":1.5,"offset_mm":2.5,"arrow_length_mm":5,"arrow_width_mm":1.5,"arrow_stem_mm":5,"letter_height_factor":2}"#,
        )
        .unwrap();
        assert_eq!(
            (legacy_section.alphabet.as_str(), legacy_section.excluded_letters.as_str()),
            (defaults.alphabet.as_str(), defaults.excluded_letters.as_str())
        );

        let mut value = crate::standard_files::built_in_eskd().unwrap();
        assert_eq!(
            value["section_mark"],
            serde_json::json!({
                "stroke_length_mm":10.0,"stroke_width_factor":1.5,"offset_mm":2.5,
                "arrow_length_mm":5.0,"arrow_width_mm":1.5,"arrow_stem_mm":5.0,"letter_height_factor":2.0,
                "alphabet":"АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯ","excluded_letters":"ЙОХЪЫЬ"
            })
        );
        value.as_object_mut().unwrap().remove("section_mark");
        let legacy = StandardTemplate::from_json(&value.to_string()).unwrap();
        assert_eq!(legacy.section_mark, defaults);
        let encoded = serde_json::to_string(&legacy).unwrap();
        assert_eq!(StandardTemplate::from_json(&encoded).unwrap(), legacy);
        value["section_mark"] = serde_json::json!({"offset_mm":2.5,"unknown":1});
        assert!(StandardTemplate::from_json(&value.to_string()).is_err());

        let mut invalid = legacy.clone();
        invalid.section_mark.stroke_length_mm = 7.9;
        let message = invalid.validate().unwrap_err().to_string();
        assert!(message.contains("section mark"), "{message}");
        invalid = legacy.clone();
        invalid.section_mark.offset_mm = 10.1;
        assert!(invalid.validate().is_err());

        let mut style = SectionMarkStyle { stroke_length_mm: 15.0, offset_mm: 3.0, ..defaults.clone() };
        assert_eq!(serde_json::from_str::<SectionMarkStyle>(&serde_json::to_string(&style).unwrap()).unwrap(), style);
        for length in [8.0, 20.0] {
            style.stroke_length_mm = length;
            assert!(style.valid(), "length {length}");
        }
        for length in [7.999, 20.001, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            style.stroke_length_mm = length;
            assert!(!style.valid(), "length {length}");
        }
        style.stroke_length_mm = 20.0;
        for offset in [0.0, 10.0] {
            style.offset_mm = offset;
            assert!(style.valid(), "offset {offset}");
        }
        for offset in [-0.001, 10.001, f64::NAN, f64::INFINITY] {
            style.offset_mm = offset;
            assert!(!style.valid(), "offset {offset}");
        }
        // The arrow tip sits offset_mm inward from the outer stroke end, so the offset must leave
        // stroke material: an offset at or past the stroke length is rejected.
        style.stroke_length_mm = 10.0;
        for (length, offset) in [(10.0, 10.0), (8.0, 8.0), (8.0, 9.0), (20.0, 20.0)] {
            style.stroke_length_mm = length;
            style.offset_mm = offset;
            assert!(!style.valid(), "offset {offset} >= length {length}");
        }
        style.stroke_length_mm = 10.0;
        style.offset_mm = 9.999;
        assert!(style.valid(), "offset just below the stroke length");
        for field in 0..5 {
            let mut bad = defaults.clone();
            match field {
                0 => bad.stroke_width_factor = 0.0,
                1 => bad.arrow_length_mm = 0.0,
                2 => bad.arrow_width_mm = -1.0,
                3 => bad.arrow_stem_mm = f64::NAN,
                _ => bad.letter_height_factor = f64::NAN,
            }
            assert!(!bad.valid(), "field {field}");
        }
        // Alphabet and exclusions: uppercase unique letters; an excluded letter may be absent
        // from the alphabet (it simply has no effect); an empty exclusion list is allowed.
        let mut custom = defaults.clone();
        custom.alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ".into();
        custom.excluded_letters = "IOQXZ".into();
        assert!(custom.valid());
        assert_eq!(custom.allowed_letters().into_iter().collect::<String>(), "ABCDEFGHJKLMNPRSTUVWY");
        custom.excluded_letters = String::new();
        assert!(custom.valid());
        custom.excluded_letters = "IOQXZI".into();
        assert!(!custom.valid(), "duplicate excluded letter");
        custom.excluded_letters = "i".into();
        assert!(!custom.valid(), "lowercase excluded letter");
        custom.excluded_letters = "1".into();
        assert!(!custom.valid(), "non-letter excluded character");
        custom.excluded_letters = "Ё".into();
        assert!(custom.valid(), "an excluded letter absent from the alphabet is allowed");
        for bad_alphabet in ["", "ABCDA", "ABC1", "AB C", "ABc", "AB-"] {
            let mut bad = defaults.clone();
            bad.alphabet = bad_alphabet.into();
            assert!(!bad.valid(), "alphabet {bad_alphabet:?}");
        }
        let mut all_excluded = defaults.clone();
        all_excluded.excluded_letters = all_excluded.alphabet.clone();
        assert!(!all_excluded.valid(), "all letters excluded leaves none");
        let eskd = eskd_template();
        assert_eq!(eskd.section_mark, defaults);
    }

    #[test]
    fn resolves_base_and_multiple_formats() {
        let tpl = eskd_template();
        assert_eq!(tpl.resolve_format("A4", None).unwrap(), [210.0, 297.0]);
        assert_eq!(tpl.resolve_format("A4", Some(Orientation::Landscape)).unwrap(), [297.0, 210.0]);
        assert_eq!(tpl.resolve_format("A3", None).unwrap(), [420.0, 297.0]);
        assert_eq!(tpl.resolve_format("A0", None).unwrap(), [1189.0, 841.0]);
        assert_eq!(tpl.resolve_format("A4x3", None).unwrap(), [630.0, 297.0]);
        assert_eq!(tpl.resolve_format("A3x4", None).unwrap(), [1188.0, 420.0]);
        assert!(matches!(tpl.resolve_format("A4x2", None), Err(SheetError::UnknownFormat(_))));
        assert!(matches!(tpl.resolve_format("Letter", None), Err(SheetError::UnknownFormat(_))));
    }

    #[test]
    fn lays_out_form1_form2_form2a_and_side_stamps() {
        let tpl = eskd_template();
        let fonts = bundled_fonts();

        assert_eq!(tpl.title_blocks["form1"].total_width_mm(), 185.0);
        assert_eq!(tpl.title_blocks["form1"].total_height_mm(), 55.0);
        assert_eq!(tpl.title_blocks["form2"].total_width_mm(), 185.0);
        assert_eq!(tpl.title_blocks["form2"].total_height_mm(), 40.0);
        assert_eq!(tpl.title_blocks["form2a"].total_width_mm(), 185.0);
        assert_eq!(tpl.title_blocks["form2a"].total_height_mm(), 15.0);

        let project_props = BTreeMap::from([
            ("org".into(), "ООО «Датум»".into()),
            ("roles.developer".into(), "Симанов".into()),
            ("roles.checker".into(), "Иванов".into()),
            ("roles.n_control".into(), "Петров".into()),
            ("roles.approver".into(), "Смирнов".into()),
            ("litera".into(), "О".into()),
        ]);
        let doc_props = BTreeMap::from([
            ("designation".into(), "АБВГ.123456.001".into()),
            ("title".into(), "Кронштейн крепления".into()),
            ("material".into(), "Лист [Б-ПН-2,0 ГОСТ 19903-2015 | 08пс ГОСТ 16523-97]".into()),
            ("mass".into(), "1,45".into()),
            ("scale".into(), "1:2".into()),
            ("sheet".into(), "1".into()),
            ("sheets".into(), "2".into()),
        ]);
        let merged = merge_properties(&[&project_props, &doc_props]);

        for form in ["form1", "form2", "form2a"] {
            let spec =
                SheetSpec { format: "A3".into(), orientation: None, title_block: Some(form.into()), gap_mm: None, properties: BTreeMap::new() };
            let laid = layout_sheet(&tpl, &spec, &merged, &fonts, 0.0).unwrap();
            assert_eq!(laid.size_mm, [420.0, 297.0]);
            assert_eq!(laid.frame, SheetRect { x: 20.0, y: 5.0, w: 395.0, h: 287.0 });

            // Rotated top-left designation (180 deg) and left filing margin (90 deg) are present.
            assert!(laid.texts.iter().any(|t| t.text == "АБВГ.123456.001" && (t.style.angle_deg - 180.0).abs() < 1e-9));
            assert!(laid.texts.iter().any(|t| t.text == "Инв. № подл." && (t.style.angle_deg - 90.0).abs() < 1e-9));
            let frame_lines: Vec<_> = laid.lines.iter().filter(|line| on_frame_edge(line.from, line.to, laid.frame)).collect();
            assert_eq!(frame_lines.len(), 4, "{form}: each frame edge must be drawn only once");
            assert!(frame_lines.iter().all(|line| line.stroke == StrokeKind::Thick && line.width_mm == tpl.strokes_mm.thick));

            // Both thick and thin lines exist.
            assert!(laid.lines.iter().any(|l| l.stroke == StrokeKind::Thick));
            assert!(laid.lines.iter().any(|l| l.stroke == StrokeKind::Thin));
        }

        // Form 1 expands the material fraction into text + over + under pieces.
        let spec1 =
            SheetSpec { format: "A3".into(), orientation: None, title_block: Some("form1".into()), gap_mm: None, properties: BTreeMap::new() };
        let laid1 = layout_sheet(&tpl, &spec1, &merged, &fonts, 0.0).unwrap();
        assert!(laid1.texts.iter().any(|t| t.text == "Лист "));
        assert!(laid1.texts.iter().any(|t| t.text == "Б-ПН-2,0 ГОСТ 19903-2015"));
        assert!(laid1.texts.iter().any(|t| t.text == "08пс ГОСТ 16523-97"));
        assert!(laid1.texts.iter().any(|t| t.text == "ООО «Датум»"));
        assert!(laid1.texts.iter().any(|t| t.text == "Симанов"));
    }

    #[test]
    fn form1_uses_thin_lines_in_the_revision_grid_and_litera_cells() {
        let template = eskd_template();
        let fonts = bundled_fonts();
        let spec = SheetSpec { format: "A3".into(), orientation: None, title_block: None, gap_mm: None, properties: BTreeMap::new() };
        let sheet = layout_sheet(&template, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let has_line = |from, to, stroke| sheet.lines.iter().any(|line| line.from == from && line.to == to && line.stroke == stroke);
        assert!(has_line([230.0, 45.0], [295.0, 45.0], StrokeKind::Thin));
        assert!(has_line([295.0, 45.0], [415.0, 45.0], StrokeKind::Thick));
        assert!(has_line([230.0, 20.0], [295.0, 20.0], StrokeKind::Thin));
        assert!(has_line([295.0, 20.0], [415.0, 20.0], StrokeKind::Thick));
        assert!(has_line([370.0, 40.0], [370.0, 25.0], StrokeKind::Thin));
        assert!(has_line([375.0, 40.0], [375.0, 25.0], StrokeKind::Thin));
        assert!(has_line([385.0, 25.0], [385.0, 20.0], StrokeKind::Thin));
    }

    #[test]
    fn compresses_long_title_block_strings_automatically() {
        let tpl = eskd_template();
        let fonts = bundled_fonts();
        let props = BTreeMap::from([
            ("designation".into(), "ОЧЕНЬ.ДЛИННОЕ.ОБОЗНАЧЕНИЕ.ИЗДЕЛИЯ.123456.789-01СБ".into()),
            ("title".into(), "Корпус распределительного шкафа управления".into()),
        ]);
        let spec = SheetSpec { format: "A4".into(), orientation: None, title_block: Some("form1".into()), gap_mm: None, properties: BTreeMap::new() };
        let laid = layout_sheet(&tpl, &spec, &props, &fonts, 0.0).unwrap();

        let desig = laid.texts.iter().find(|t| t.text == props["designation"] && t.style.angle_deg == 0.0).unwrap();
        assert!(desig.compressed);
        assert!(desig.style.width_factor < 1.0);
        assert_eq!(desig.style.width_factor, tpl.text.min_width_factor);
        let cell = tpl.title_blocks["form1"].cells.iter().find(|cell| cell.text == "{designation}").unwrap();
        assert!(desig.style.height_mm < cell.height_mm.unwrap());
        assert!(desig.anchor[0] + desig.width_mm <= laid.frame.x + laid.frame.w - mcadr_table::PAD + 1e-9);
    }

    #[test]
    fn fits_mixed_material_text_at_its_fraction_minimum_width() {
        let fonts = bundled_fonts();
        let style = TextStyle::gost(3.5).with_min_width_factor(0.65);
        let face = fonts.resolve_style(&style).unwrap();
        let material = [Piece::Text("Лист ".into()), Piece::Fraction { over: "А".into(), under: "Б".into() }];
        let layout_width = |style: &TextStyle| {
            let cell = mcadr_table::Rect { x: 0.0, y: 0.0, w: 100.0, h: 10.0 };
            let line = place(&material, cell, style.height_mm, &|text, height| face.measure_width_mm(text, height, style.width_factor));
            let last = line.boxes.last().unwrap().rect;
            last.x + last.w - mcadr_table::PAD
        };
        let minimum = layout_width(&style.clone().with_width_factor(0.65));
        for target in [minimum * 0.8, (minimum + layout_width(&style)) / 2.0] {
            let fitted = fit_cell_text(face, &material, style.clone(), target).unwrap();
            assert!((layout_width(&fitted) - target).abs() < 1e-8);
            if target < minimum {
                assert_eq!(fitted.width_factor, 0.65);
                assert!(fitted.height_mm < style.height_mm);
            } else {
                assert!(fitted.width_factor > 0.65);
                assert_eq!(fitted.height_mm, style.height_mm);
            }
        }
    }

    #[test]
    fn sheet_chain_shifts_subsequent_sheets_when_format_changes() {
        let tpl = eskd_template();
        let fonts = bundled_fonts();
        let props1 = BTreeMap::from([("sheet".into(), "1".into()), ("sheets".into(), "2".into())]);
        let props2 = BTreeMap::from([("sheet".into(), "2".into()), ("sheets".into(), "2".into())]);

        let s1_a4 =
            SheetSpec { format: "A4".into(), orientation: None, title_block: Some("form1".into()), gap_mm: None, properties: BTreeMap::new() };
        let s2 = SheetSpec { format: "A3".into(), orientation: None, title_block: Some("form2a".into()), gap_mm: None, properties: BTreeMap::new() };

        let chain_a = layout_sheet_chain(&tpl, &[(&s1_a4, &props1), (&s2, &props2)], &fonts).unwrap();
        assert_eq!(chain_a[0].origin_x_mm, 0.0);
        assert_eq!(chain_a[1].origin_x_mm, 210.0 + tpl.chain_gap_mm);

        let s1_a3 = SheetSpec { format: "A3".into(), ..s1_a4 };
        let chain_b = layout_sheet_chain(&tpl, &[(&s1_a3, &props1), (&s2, &props2)], &fonts).unwrap();
        assert_eq!(chain_b[1].origin_x_mm, 420.0 + tpl.chain_gap_mm);

        // Deterministic hash across repeated calls.
        let chain_b2 = layout_sheet_chain(&tpl, &[(&s1_a3, &props1), (&s2, &props2)], &fonts).unwrap();
        assert_eq!(chain_b[0].hash, chain_b2[0].hash);
        assert_eq!(chain_b[1].hash, chain_b2[1].hash);
    }

    #[test]
    fn technical_requirements_format_single_and_numbered_items_above_title_block() {
        let fonts = FontStore::load_dirs(&[repo_root().join("fonts")]).unwrap();
        let style = TextStyle::gost(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: 20.0, y: 5.0, w: 185.0, h: 287.0 };

        let single = layout_technical_requirements(&["Неуказанные радиусы 4 мм".into()], frame, 185.0, 60.0, &style, face);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].text, "Неуказанные радиусы 4 мм");
        assert_eq!(single[0].anchor, [25.0, 70.0]);

        let multi =
            layout_technical_requirements(&["Неуказанные радиусы 4 мм".into(), "* Размеры для справок.".into()], frame, 185.0, 60.0, &style, face);
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].text, "1 Неуказанные радиусы 4 мм");
        assert_eq!(multi[1].text, "* Размеры для справок.");
        assert!(multi[0].anchor[1] > multi[1].anchor[1]);
        assert_eq!(multi[1].anchor[1], 70.0);
    }

    #[test]
    fn technical_requirements_wrap_number_and_overflow_into_columns() {
        let fonts = FontStore::load_dirs(&[repo_root().join("fonts")]).unwrap();
        let style = TextStyle::gost(3.5);
        let face = fonts.resolve_style(&style).unwrap();
        let frame = SheetRect { x: 20.0, y: 5.0, w: 400.0, h: 100.0 };
        let long = "Неуказанные предельные отклонения размеров отверстий H14 валов h14 остальных ±IT14/2".to_owned();
        let layout = layout_technical_requirements_detailed(std::slice::from_ref(&long), frame, 185.0, 10.0, &style, face);
        assert_eq!(layout.column_rects.len(), 1);
        assert!(layout.texts.len() > 1, "long requirement must wrap: {:?}", layout.texts);
        let max_width = (185.0_f64 - 10.0).min(185.0);
        for text in &layout.texts {
            assert!(text.width_mm <= max_width + 1e-9, "wrapped line too wide: {} ({})", text.text, text.width_mm);
            assert!((text.anchor[0] - 240.0).abs() < 1e-9);
            assert!(text.anchor[1] + text.style.height_mm <= frame.y + frame.h - 5.0 + 1e-9);
        }
        assert_eq!(layout.texts.iter().map(|t| t.text.as_str()).collect::<Vec<_>>().join(" "), long);
        assert_eq!(layout.column_rects[0].x, 240.0);
        assert!(layout.column_rects[0].y >= frame.y + 5.0);
        assert!(layout.column_rects[0].y + layout.column_rects[0].h <= frame.y + frame.h);

        let many: Vec<String> = (0..20).map(|i| format!("Пункт {i}")).collect();
        let columns = layout_technical_requirements_detailed(&many, frame, 185.0, 10.0, &style, face);
        assert_eq!(columns.texts.len(), 20);
        assert_eq!(columns.texts[0].text, "1 Пункт 0");
        assert_eq!(columns.texts[19].text, "20 Пункт 19");
        assert!(columns.column_rects.len() >= 2, "overflow must create a second column");
        assert!(columns.column_rects[1].x < columns.column_rects[0].x);
        assert!(
            columns.column_rects.iter().all(|r| {
                r.x >= frame.x + 5.0 && r.x + r.w <= frame.x + frame.w + 1e-9 && r.y >= frame.y && r.y + r.h <= frame.y + frame.h + 1e-9
            })
        );
        assert!(columns.texts.iter().all(|t| t.anchor[0] >= frame.x + 5.0 && t.anchor[1] + t.style.height_mm <= frame.y + frame.h - 5.0 + 1e-9));
        let in_second: Vec<_> = columns.texts.iter().filter(|t| (t.anchor[0] - columns.column_rects[1].x).abs() < 1e-9).collect();
        assert!(!in_second.is_empty());
    }

    #[test]
    fn cell_borders_apply_style_weights_none_and_adjacent_priority() {
        let mut tpl = eskd_template();
        let fonts = bundled_fonts();
        let table = TableTemplate {
            columns_mm: vec![20.0, 20.0],
            rows_mm: vec![10.0, 10.0],
            header_rows: 0,
            auto_merge: false,
            thin_h: Vec::new(),
            thin_v: Vec::new(),
            cells: vec![
                CellTemplate {
                    row: 0,
                    col: 0,
                    row_span: 1,
                    col_span: 1,
                    text: "A".into(),
                    rich: None,
                    borders: Some(CellBorders { top: None, bottom: Some(BorderStyle::None), left: None, right: Some(BorderStyle::Thin) }),
                    height_mm: None,
                    slant: None,
                    bold: None,
                    width_factor: None,
                    min_width_factor: None,
                    align: Align::Center,
                    angle_deg: 0.0,
                },
                CellTemplate {
                    row: 0,
                    col: 1,
                    row_span: 1,
                    col_span: 1,
                    text: "B".into(),
                    rich: None,
                    borders: Some(CellBorders { top: None, bottom: None, left: Some(BorderStyle::Thick), right: None }),
                    height_mm: None,
                    slant: None,
                    bold: None,
                    width_factor: None,
                    min_width_factor: None,
                    align: Align::Center,
                    angle_deg: 0.0,
                },
            ],
        };
        tpl.title_blocks.insert("custom_borders".into(), table);
        let spec = SheetSpec {
            format: "A4".into(),
            orientation: None,
            title_block: Some("custom_borders".into()),
            gap_mm: None,
            properties: BTreeMap::new(),
        };
        let sheet = layout_sheet(&tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();

        let bottom_y = sheet.frame.y + 10.0;
        let left_x = sheet.frame.x + sheet.frame.w - 40.0;
        let mid_x = left_x + 20.0;
        // (0,0) bottom border is None -> omitted between left_x and mid_x.
        assert!(!sheet.lines.iter().any(|l| l.from == [left_x, bottom_y] && l.to == [mid_x, bottom_y]));
        // Adjacent edge between (0,0) right=Thin and (0,1) left=Thick resolves to Thick
        // and merges with row 1's Thick divider along `mid_x`.
        assert!(
            sheet.lines.iter().any(|l| l.from == [mid_x, sheet.frame.y + 20.0] && l.to == [mid_x, sheet.frame.y] && l.stroke == StrokeKind::Thick)
        );
    }

    #[test]
    fn rich_text_cell_lays_out_and_exports_to_pdf() {
        use crate::rich_text::{InlineStyle, RichText, TextSpan};
        let mut tpl = eskd_template();
        let fonts = bundled_fonts();
        let rich = RichText {
            lines: vec![vec![
                TextSpan::Text { text: "Лист ".into(), style: InlineStyle::default() },
                TextSpan::Fraction { over: "Б-ПН-{t}".into(), under: "08пс".into(), bar: true, style: InlineStyle::default() },
                TextSpan::Text { text: " ⌀20".into(), style: InlineStyle::default() },
                TextSpan::Fraction { over: "+0,1".into(), under: "-0,05".into(), bar: false, style: InlineStyle::default() },
            ]],
        };
        let mut tb = tpl.title_blocks["form1"].clone();
        tb.cells.push(CellTemplate {
            row: 0,
            col: 5,
            row_span: 1,
            col_span: 1,
            text: String::new(),
            rich: Some(rich),
            borders: None,
            height_mm: Some(3.5),
            slant: None,
            bold: None,
            width_factor: None,
            min_width_factor: None,
            align: Align::Left,
            angle_deg: 0.0,
        });
        tpl.title_blocks.insert("rich_form".into(), tb);
        let props = BTreeMap::from([("t".into(), "2,0".into())]);
        let spec =
            SheetSpec { format: "A4".into(), orientation: None, title_block: Some("rich_form".into()), gap_mm: None, properties: BTreeMap::new() };
        let laid = layout_sheet(&tpl, &spec, &props, &fonts, 0.0).unwrap();
        assert!(laid.texts.iter().any(|t| t.text == "Б-ПН-2,0"));
        assert!(laid.texts.iter().any(|t| t.text == "+0,1"));
        assert!(laid.texts.iter().any(|t| t.text == "-0,05"));
        let pdf = crate::pdf::export(&[crate::pdf::Page { sheet: &laid, strokes: &[] }], &fonts).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
    }

    #[test]
    fn paginate_table_splits_250_rows_across_20_plus_sheets_keeping_header_and_spans() {
        let tpl = eskd_template();
        let fonts = bundled_fonts();
        let mut rows_mm = vec![7.0, 8.0];
        let mut cells = vec![
            CellTemplate {
                row: 0,
                col: 0,
                row_span: 2,
                col_span: 1,
                text: "Поз.".into(),
                rich: None,
                borders: None,
                height_mm: None,
                slant: None,
                bold: None,
                width_factor: None,
                min_width_factor: None,
                align: Align::Center,
                angle_deg: 0.0,
            },
            CellTemplate {
                row: 0,
                col: 1,
                row_span: 1,
                col_span: 1,
                text: "Наименование".into(),
                rich: None,
                borders: None,
                height_mm: None,
                slant: None,
                bold: None,
                width_factor: None,
                min_width_factor: None,
                align: Align::Center,
                angle_deg: 0.0,
            },
        ];
        // Add 250 body rows, including a 2-row merged group at rows 12..14.
        for i in 0..250 {
            rows_mm.push(8.0);
            let row = 2 + i;
            if i == 10 {
                cells.push(CellTemplate {
                    row,
                    col: 0,
                    row_span: 2,
                    col_span: 1,
                    text: "11-12".into(),
                    rich: None,
                    borders: None,
                    height_mm: None,
                    slant: None,
                    bold: None,
                    width_factor: None,
                    min_width_factor: None,
                    align: Align::Center,
                    angle_deg: 0.0,
                });
            }
            cells.push(CellTemplate {
                row,
                col: 1,
                row_span: 1,
                col_span: 1,
                text: format!("Деталь {}", i + 1),
                rich: None,
                borders: None,
                height_mm: None,
                slant: None,
                bold: None,
                width_factor: None,
                min_width_factor: None,
                align: Align::Left,
                angle_deg: 0.0,
            });
        }
        let table = TableTemplate {
            columns_mm: vec![20.0, 80.0],
            rows_mm,
            header_rows: 2,
            auto_merge: false,
            thin_h: vec![ThinHorizontal { row: 1, col_start: 1, col_end: 2 }],
            thin_v: Vec::new(),
            cells,
        };
        let rule = TablePaginationRule::default();
        // First page smaller (e.g. above form1: 15mm header + 80mm = 10 body rows),
        // continuation pages larger (e.g. above form2a: 15mm header + 96mm = 12 body rows).
        let pages = paginate_table(&table, 95.0, 111.0, &rule).unwrap();
        assert!(pages.len() >= 20, "expected 20+ pages, got {}", pages.len());
        assert_eq!(pages[0].header_rows, 2);
        assert_eq!(pages[1].header_rows, 2);
        // Header is repeated on continuation pages.
        assert!(pages[1].cells.iter().any(|c| c.row == 0 && c.text == "Поз."));
        // Merged 2-row body cell "11-12" must stay intact on a single page.
        assert!(pages.iter().any(|p| p.cells.iter().any(|c| c.text == "11-12" && c.row_span == 2)));

        let spec = SheetSpec { format: "A4".into(), orientation: None, title_block: Some("form1".into()), gap_mm: None, properties: BTreeMap::new() };
        let pages = layout_table_pages(&tpl, &spec, &table).unwrap();
        assert!(pages[0].rows_mm.len() < pages[1].rows_mm.len());
        assert_eq!(pages.iter().map(|p| p.rows_mm.len() - p.header_rows).sum::<usize>(), 250);
        let draw = |spec: &SheetSpec, index: usize| {
            let mut sheet = layout_sheet(&tpl, spec, &BTreeMap::new(), &fonts, 210.0 * index as f64).unwrap();
            let area = view_area(&tpl, spec, sheet.frame);
            let hash = sheet.hash;
            let start = sheet.texts.len();
            append_table(&mut sheet, &tpl, spec, &pages[index], &BTreeMap::new(), &fonts).unwrap();
            assert_ne!(sheet.hash, hash);
            let texts = &sheet.texts[start..];
            assert_eq!(texts[0].text, "Поз.");
            assert!(texts.iter().all(|t| t.anchor[0] >= area.x && t.anchor[1] >= area.y && t.anchor[1] <= area.y + area.h));
            sheet
        };
        let l1 = draw(&spec, 0);
        let l2 = draw(&SheetSpec { title_block: Some(rule.continuation_title_block), ..spec.clone() }, 1);
        let mut invalid = table;
        invalid.columns_mm[0] = 200.0;
        assert!(layout_table_pages(&tpl, &spec, &invalid).is_err());
        invalid.columns_mm[0] = 20.0;
        invalid.rows_mm[0] = 300.0;
        invalid.header_rows = invalid.rows_mm.len();
        assert!(layout_table_pages(&tpl, &spec, &invalid).is_err());
        let pdf =
            crate::pdf::export(&[crate::pdf::Page { sheet: &l1, strokes: &[] }, crate::pdf::Page { sheet: &l2, strokes: &[] }], &fonts).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
    }

    #[test]
    fn rotated_cell_text_lays_out_vertically_and_exports_to_pdf() {
        let mut tpl = eskd_template();
        let fonts = bundled_fonts();
        let table = TableTemplate {
            columns_mm: vec![8.0, 50.0],
            rows_mm: vec![25.0],
            header_rows: 1,
            auto_merge: false,
            thin_h: Vec::new(),
            thin_v: Vec::new(),
            cells: vec![
                CellTemplate {
                    row: 0,
                    col: 0,
                    row_span: 1,
                    col_span: 1,
                    text: "Поз.".into(),
                    rich: None,
                    borders: None,
                    height_mm: Some(3.5),
                    slant: None,
                    bold: None,
                    width_factor: None,
                    min_width_factor: None,
                    align: Align::Center,
                    angle_deg: 90.0,
                },
                CellTemplate {
                    row: 0,
                    col: 1,
                    row_span: 1,
                    col_span: 1,
                    text: "Наименование".into(),
                    rich: None,
                    borders: None,
                    height_mm: Some(3.5),
                    slant: None,
                    bold: None,
                    width_factor: Some(0.8),
                    min_width_factor: Some(0.6),
                    align: Align::Center,
                    angle_deg: 0.0,
                },
            ],
        };
        tpl.title_blocks.insert("spec_header".into(), table);
        let spec =
            SheetSpec { format: "A4".into(), orientation: None, title_block: Some("spec_header".into()), gap_mm: None, properties: BTreeMap::new() };
        let laid = layout_sheet(&tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let pos = laid.texts.iter().find(|t| t.text == "Поз.").unwrap();
        assert_eq!(pos.style.angle_deg, 90.0);
        assert_eq!(pos.style.height_mm, 3.5);
        assert!(!pos.compressed);
        let name = laid.texts.iter().find(|t| t.text == "Наименование").unwrap();
        assert_eq!(name.style.width_factor, 0.8);
        let pdf = crate::pdf::export(&[crate::pdf::Page { sheet: &laid, strokes: &[] }], &fonts).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
    }

    #[test]
    fn legacy_spacing_and_precision_can_be_overridden_without_changing_measurements() {
        let mut d: DimensionStyle = serde_json::from_str("{}").unwrap();
        let eskd = eskd_template();
        assert_eq!(d, eskd.dimensions);
        assert_eq!(eskd.table_pagination, TablePaginationRule::default());
        assert_eq!((d.first_offset(), d.spacing_mm, d.extension(3.5), d.stagger_gap(3.5)), (10., 7., 1.75, 10.5));
        assert_eq!(d.format_length(10.126), "10,13");
        d.rounding_mm = Some(0.25);
        assert_eq!(d.format_length(10.126), "10,25");
        d.decimals = 0;
        assert_eq!(d.format_length(100.0), "100");
        d.rounding_mm = Some(0.);
        assert!(!d.valid_rules());
        for invalid in
            [r#"{"decimals":7}"#, r#"{"spacing_mm":0}"#, r#"{"leader_angle_deg":30}"#, r#"{"leader_angle_deg":90}"#, r#"{"text_gap_mm":-1}"#]
        {
            assert!(!serde_json::from_str::<DimensionStyle>(invalid).unwrap().valid_rules());
        }
        assert_eq!(DimensionStyle { first_offset_mm: 5.0, ..Default::default() }.first_offset(), 5.0);
        assert!((DimensionStyle::default().arrow_angle_deg() - 22.619864948).abs() < 1e-6);
        assert!(!serde_json::from_str::<DimensionStyle>(r#"{"extension_gap_mm":-0.1}"#).unwrap().valid_rules());
        assert!(!serde_json::from_str::<DimensionStyle>(r#"{"outside_arrow_tail_mm":-1}"#).unwrap().valid_rules());
        assert!(!serde_json::from_str::<DimensionStyle>(r#"{"broken_past_center_mm":0}"#).unwrap().valid_rules());
        assert!(!serde_json::from_str::<DimensionStyle>(r#"{"dot_diameter_mm":0}"#).unwrap().valid_rules());
        let leaders: LeaderStyle = serde_json::from_str("{}").unwrap();
        assert_eq!(leaders, eskd.leaders);
        assert!(leaders.valid());
        assert_eq!(leaders.contour_ending, LeaderEnding::Arrow);
        assert_eq!(leaders.surface_ending, LeaderEnding::Dot);
        assert_eq!((leaders.line_spacing_factor, leaders.position_text_scale), (1.35, 1.4));
        assert_eq!(leaders.below_text_gap(3.5), leaders.text_gap(3.5));
        assert!(!serde_json::from_str::<LeaderStyle>(r#"{"text_gap_mm":0}"#).unwrap().valid());
        assert!(!serde_json::from_str::<LeaderStyle>(r#"{"min_shelf_length_mm":-1}"#).unwrap().valid());
        assert!(!serde_json::from_str::<LeaderStyle>(r#"{"dot_diameter_mm":0}"#).unwrap().valid());
        assert!(!serde_json::from_str::<LeaderStyle>(r#"{"below_text_gap_mm":0}"#).unwrap().valid());
        assert!(!serde_json::from_str::<LeaderStyle>(r#"{"line_spacing_factor":1.0}"#).unwrap().valid());
        assert!(!serde_json::from_str::<LeaderStyle>(r#"{"position_text_scale":0.9}"#).unwrap().valid());
        let custom: LeaderStyle = serde_json::from_str(
            r#"{"contour_ending":"dot","surface_ending":"none","below_text_gap_mm":1.2,"line_spacing_factor":1.5,"position_text_scale":1.6}"#,
        )
        .unwrap();
        assert!(custom.valid());
        let roundtrip: LeaderStyle = serde_json::from_value(serde_json::to_value(custom).unwrap()).unwrap();
        assert_eq!(roundtrip, custom);
        let old: LeaderStyle = serde_json::from_str(r#"{"ending":"dot","min_shelf_length_mm":5.0}"#).unwrap();
        assert_eq!(old.ending, LeaderEnding::Dot);
        assert_eq!((old.contour_ending, old.surface_ending), (LeaderEnding::Arrow, LeaderEnding::Dot));
        assert_eq!((old.line_spacing_factor, old.position_text_scale), (1.35, 1.4));
        let mut template = eskd_template();
        template.table_pagination.max_body_rows = Some(0);
        assert!(template.validate().is_err());
        template.table_pagination.max_body_rows = None;
        template.table_pagination.continuation_title_block = "missing".into();
        assert!(template.validate().is_err());
    }

    #[test]
    fn sheet_hash_tracks_the_resolved_palette() {
        let mut template = eskd_template();
        let fonts = bundled_fonts();
        let spec = SheetSpec { format: "A4".into(), orientation: None, title_block: None, gap_mm: None, properties: BTreeMap::new() };
        let layout = |tpl: &StandardTemplate| layout_sheet(tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let black = layout(&template);
        template.layers.get_mut("Размеры").unwrap().color = "#0000ff".into();
        let mut blue = layout(&template);
        assert_eq!(blue.color(DrawingElement::DimensionLine), [0, 0, 255]);
        assert_ne!(black.hash, blue.hash);
        let hash = blue.hash;
        blue.append_texts(Vec::new());
        assert_eq!(blue.hash, hash);
    }

    #[test]
    fn layers_validate_styles_and_assignments() {
        let base = eskd_template();
        assert!(base.validate().is_ok());
        assert_eq!(base.layer_for(DrawingElement::DimensionLine).map(|l| l.color.as_str()), Some("#000000"));

        let mut bad_color = base.clone();
        bad_color.layers.get_mut("Размеры").unwrap().color = "blue".into();
        assert!(bad_color.validate().is_err());

        let mut bad_line = base.clone();
        bad_line.layers.get_mut("Размеры").unwrap().line_type = "zigzag".into();
        assert!(bad_line.validate().is_err());

        let mut bad_width = base.clone();
        bad_width.layers.get_mut("Размеры").unwrap().width_mm = 0.0;
        assert!(bad_width.validate().is_err());

        let mut empty_name = base.clone();
        empty_name.layers.insert(" ".into(), LayerStyle { color: "#000000".into(), line_type: "solid".into(), width_mm: 0.35 });
        assert!(empty_name.validate().is_err());

        let mut missing_target = base;
        missing_target.layer_assignments.dimension_text = "Несуществующий".into();
        assert!(missing_target.validate().is_err());
    }

    #[test]
    fn default_bend_table_template_matches_macros_header_and_bends_json() {
        let tpl = default_bend_table_template();
        validate_table("bends", &tpl).unwrap();
        assert_eq!(tpl.columns_mm.len(), 12);
        assert_eq!(tpl.total_width_mm(), 185.0);
        assert_eq!(tpl.rows_mm, vec![6.0, 6.0, 6.0, 6.0]);
        assert_eq!(tpl.header_rows, 3);
        assert!(tpl.auto_merge);

        let find_cell = |row: usize, col: usize| tpl.cells.iter().find(|c| c.row == row && c.col == col).unwrap();
        let assert_cell = |row: usize, col: usize, rspan: usize, cspan: usize, text: &str| {
            let c = find_cell(row, col);
            assert_eq!((c.row_span, c.col_span, c.text.as_str()), (rspan, cspan, text));
            assert_eq!(c.height_mm, Some(2.5));
            assert_eq!(c.slant, Some(Slant::Slanted));
            assert_eq!(c.align, Align::Center);
        };

        assert_cell(0, 0, 3, 1, "№ сгиба");
        assert_cell(0, 1, 3, 1, "Направление");
        assert_cell(0, 2, 3, 1, "Угол сгиба, °");
        assert_cell(0, 3, 3, 1, "R сгиба, мм");
        assert_cell(0, 4, 3, 1, "Код оборудования");
        assert_cell(0, 5, 1, 6, "Инструмент");
        assert_cell(0, 11, 3, 1, "Примеч.");
        assert_cell(1, 5, 1, 3, "Матрица");
        assert_cell(1, 8, 1, 2, "Пуансон");
        assert_cell(1, 10, 2, 1, "L, мм");
        assert_cell(2, 5, 1, 1, "Угол, °");
        assert_cell(2, 6, 1, 1, "R, мм");
        assert_cell(2, 7, 1, 1, "B, мм");
        assert_cell(2, 8, 1, 1, "Угол, °");
        assert_cell(2, 9, 1, 1, "R, мм");

        let fields = [
            "{order}",
            "{direction}",
            "{angle}",
            "{radius}",
            "{equipment}",
            "{die_angle}",
            "{die_radius}",
            "{die_b}",
            "{punch_angle}",
            "{punch_radius}",
            "{length}",
            "{note}",
        ];
        for (col, field) in fields.iter().enumerate() {
            assert_cell(3, col, 1, 1, field);
        }

        // Total cell count: 15 merged header cells + 12 body template cells.
        assert_eq!(tpl.cells.len(), 27);

        let raw: serde_json::Value = serde_json::from_str(include_str!("../../../library/table/bends.json")).unwrap();
        assert_eq!(raw["source"], "bends");
        let loaded: TableTemplate = serde_json::from_value(raw["table"].clone()).unwrap();
        validate_table("bends.json", &loaded).unwrap();
        assert_eq!(loaded, tpl);
    }

    #[test]
    fn merge_adjacent_cells_merges_body_values_respects_header_boundary_and_empty_cells() {
        let mut tpl = default_bend_table_template();
        let make_body = |row: usize, col: usize, text: &str, align: Align| CellTemplate {
            row,
            col,
            row_span: 1,
            col_span: 1,
            text: text.to_string(),
            rich: None,
            borders: None,
            height_mm: Some(2.5),
            slant: Some(Slant::Slanted),
            bold: None,
            width_factor: None,
            min_width_factor: None,
            align,
            angle_deg: 0.0,
        };
        tpl.rows_mm = vec![6.0; 6];
        tpl.cells.retain(|c| c.row < tpl.header_rows);
        // Header cell (2, 5) has "Угол, °" — putting the same text in body row 3 col 5 must NOT merge across boundary.
        let body_rows = [
            ["1", "Вниз", "90", "2", "E1", "Угол, °", "-", "-", "-", "-", "800", ""],
            ["2", "Вниз", "90", "2", "E1", "-", "-", "-", "-", "-", "800", ""],
            ["3", "Вниз", "45", "2", "E2", "-", "-", "-", "-", "-", "800", "   "],
        ];
        for (i, values) in body_rows.iter().enumerate() {
            for (c, &text) in values.iter().enumerate() {
                let align = if i == 0 && c == 1 { Align::Left } else { Align::Center };
                tpl.cells.push(make_body(3 + i, c, text, align));
            }
        }
        tpl.merge_adjacent_cells();
        validate_table("merged_bends", &tpl).unwrap();

        let cell = |r: usize, c: usize| tpl.cells.iter().find(|x| x.row == r && x.col == c).unwrap();
        // Header cell (2, 5) stays 1x1 and body (3, 5) stays 1x1 (no cross-boundary merge).
        assert_eq!((cell(2, 5).row_span, cell(2, 5).col_span, cell(2, 5).text.as_str()), (1, 1, "Угол, °"));
        assert_eq!((cell(3, 5).row_span, cell(3, 5).col_span, cell(3, 5).text.as_str()), (1, 1, "Угол, °"));
        // Vertical merges in body, preserving top-left cell style.
        let dir = cell(3, 1);
        assert_eq!((dir.row_span, dir.col_span, dir.text.as_str(), dir.align), (3, 1, "Вниз", Align::Left));
        assert_eq!((cell(3, 10).row_span, cell(3, 10).col_span, cell(3, 10).text.as_str()), (3, 1, "800"));
        assert_eq!((cell(3, 3).row_span, cell(3, 3).col_span, cell(3, 3).text.as_str()), (3, 1, "2"));
        assert_eq!((cell(3, 2).row_span, cell(3, 2).col_span, cell(3, 2).text.as_str()), (2, 1, "90"));
        // Row 3 cols 6..10 ("-") merge horizontally first (col 5 is "Угол, °"), then expand down all 3 rows into 3x4;
        // remaining "-" cells in rows 4..6 col 5 merge vertically into 2x1.
        assert_eq!((cell(3, 6).row_span, cell(3, 6).col_span, cell(3, 6).text.as_str()), (3, 4, "-"));
        assert_eq!((cell(4, 5).row_span, cell(4, 5).col_span, cell(4, 5).text.as_str()), (2, 1, "-"));
        // Empty and whitespace-only cells remain unmerged 1x1.
        assert_eq!((cell(3, 11).row_span, cell(3, 11).col_span), (1, 1));
        assert_eq!((cell(4, 11).row_span, cell(4, 11).col_span), (1, 1));
        assert_eq!((cell(5, 11).row_span, cell(5, 11).col_span), (1, 1));

        // Idempotency: running merge_adjacent_cells again produces identical output.
        let snapshot = tpl.clone();
        tpl.merge_adjacent_cells();
        assert_eq!(tpl, snapshot);
    }

    #[test]
    fn merged_bend_table_paginates_and_renders_cleanly() {
        let std_tpl = eskd_template();
        let fonts = bundled_fonts();
        let mut tpl = default_bend_table_template();
        tpl.rows_mm = vec![6.0; 3 + 45];
        tpl.cells.retain(|c| c.row < tpl.header_rows);
        for i in 0..45 {
            let row = 3 + i;
            let group = i / 3;
            let values = [
                format!("{}", i + 1),
                if group % 2 == 0 { "Вниз" } else { "Вверх" }.into(),
                format!("{}", 60 + (group % 4) * 15),
                format!("{}", 1 + group % 3),
                format!("P{}", group % 3 + 1),
                if group % 2 == 0 { "-" } else { "88" }.into(),
                if group % 2 == 0 { "-" } else { "1" }.into(),
                if group % 2 == 0 { "-" } else { "12" }.into(),
                if group % 2 == 0 { "-" } else { "86" }.into(),
                if group % 2 == 0 { "-" } else { "1" }.into(),
                format!("{}", 500 + group * 50),
                if i % 5 == 0 { format!("Упор={i}") } else { String::new() },
            ];
            for (c, text) in values.into_iter().enumerate() {
                tpl.cells.push(CellTemplate {
                    row,
                    col: c,
                    row_span: 1,
                    col_span: 1,
                    text,
                    rich: None,
                    borders: None,
                    height_mm: Some(2.5),
                    slant: Some(Slant::Slanted),
                    bold: None,
                    width_factor: None,
                    min_width_factor: None,
                    align: Align::Center,
                    angle_deg: 0.0,
                });
            }
        }
        tpl.merge_adjacent_cells();
        validate_table("bends_merged", &tpl).unwrap();

        let spec = SheetSpec { format: "A4".into(), orientation: None, title_block: Some("form1".into()), gap_mm: None, properties: BTreeMap::new() };
        let pages = layout_table_pages(&std_tpl, &spec, &tpl).unwrap();
        assert!(pages.len() >= 2);
        assert_eq!(pages.iter().map(|p| p.rows_mm.len() - p.header_rows).sum::<usize>(), 45);
        for page in &pages {
            assert_eq!(page.header_rows, 3);
            assert!(page.auto_merge);
            assert!(page.cells.iter().any(|c| c.row == 0 && c.col == 5 && c.text == "Инструмент" && c.col_span == 6));
        }

        let mut sheet = layout_sheet(&std_tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        append_table(&mut sheet, &std_tpl, &spec, &pages[0], &BTreeMap::new(), &fonts).unwrap();
        assert!(sheet.texts.iter().any(|t| t.text == "Инструмент"));
        assert!(sheet.texts.iter().any(|t| t.text == "Матрица"));
        assert!(sheet.texts.iter().any(|t| t.text == "Пуансон"));
        assert!(sheet.texts.iter().any(|t| t.text == "L, мм"));
    }

    #[test]
    fn title_block_width_and_flush_table_above_title_block() {
        let std_tpl = eskd_template();
        let fonts = bundled_fonts();
        let spec_a4 =
            SheetSpec { format: "A4".into(), orientation: None, title_block: Some("form1".into()), gap_mm: None, properties: BTreeMap::new() };
        let mut sheet_a4 = layout_sheet(&std_tpl, &spec_a4, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let tb = title_block_rect(&std_tpl, &spec_a4, sheet_a4.frame).unwrap();
        assert!((title_block_width_mm(&std_tpl, &spec_a4, sheet_a4.frame) - 185.0).abs() < 1e-6);
        assert!((tb.w - 185.0).abs() < 1e-6);

        let spec_no_tb = SheetSpec { title_block: Some(String::new()), ..spec_a4.clone() };
        assert!(title_block_rect(&std_tpl, &spec_no_tb, sheet_a4.frame).is_none());
        assert!((title_block_width_mm(&std_tpl, &spec_no_tb, sheet_a4.frame) - sheet_a4.frame.w).abs() < 1e-6);

        let table = default_bend_table_template();
        let before_lines = sheet_a4.lines.len();
        let before_texts = sheet_a4.texts.len();
        let before_hash = sheet_a4.hash;
        let rect = append_table_above_title_block(&mut sheet_a4, &std_tpl, &spec_a4, &table, &BTreeMap::new(), &fonts).unwrap();

        assert!((rect.y - (tb.y + tb.h)).abs() < 1e-6);
        assert!((rect.x + rect.w - (sheet_a4.frame.x + sheet_a4.frame.w)).abs() < 1e-6);
        assert!((rect.w - 185.0).abs() < 1e-6);
        assert!((rect.h - table.total_height_mm()).abs() < 1e-6);
        assert_ne!(sheet_a4.hash, before_hash);

        let added_lines = &sheet_a4.lines[before_lines..];
        let added_texts = &sheet_a4.texts[before_texts..];
        assert!(!added_lines.is_empty());
        assert!(added_texts.iter().any(|t| t.text == "Инструмент"));
        assert!(added_texts.iter().any(|t| t.text == "L, мм"));

        // Verify nothing emitted for the table overlaps the title block below y = tb.y + tb.h.
        let y_floor = tb.y + tb.h - 1e-6;
        for line in added_lines {
            assert!(line.from[1] >= y_floor && line.to[1] >= y_floor, "table line overlaps title block: {line:?}");
            assert!(line.from[1] <= rect.y + rect.h + 1e-6 && line.to[1] <= rect.y + rect.h + 1e-6);
        }
        for text in added_texts {
            assert!(text.anchor[1] >= y_floor, "table text overlaps title block: {text:?}");
            assert!(text.anchor[1] <= rect.y + rect.h + 1e-6);
        }

        // On A3 landscape the table sits flush against the right inner frame edge, not the left.
        let spec_a3 = SheetSpec {
            format: "A3".into(),
            orientation: Some(Orientation::Landscape),
            title_block: Some("form1".into()),
            gap_mm: None,
            properties: BTreeMap::new(),
        };
        let mut sheet_a3 = layout_sheet(&std_tpl, &spec_a3, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let tb_a3 = title_block_rect(&std_tpl, &spec_a3, sheet_a3.frame).unwrap();
        let rect_a3 = append_table_above_title_block(&mut sheet_a3, &std_tpl, &spec_a3, &table, &BTreeMap::new(), &fonts).unwrap();
        assert!((rect_a3.x + rect_a3.w - (sheet_a3.frame.x + sheet_a3.frame.w)).abs() < 1e-6);
        assert!((rect_a3.x - tb_a3.x).abs() < 1e-6);
        assert!(rect_a3.x > sheet_a3.frame.x);
        assert!((rect_a3.y - (tb_a3.y + tb_a3.h)).abs() < 1e-6);

        // Overflowing table is rejected.
        let mut tall = table.clone();
        tall.rows_mm = vec![60.0; 10];
        let err = append_table_above_title_block(&mut sheet_a4, &std_tpl, &spec_a4, &tall, &BTreeMap::new(), &fonts).unwrap_err();
        assert!(matches!(err, SheetError::InvalidTemplate(_)));
    }

    #[test]
    fn append_table_at_places_and_clamps_inside_frame() {
        let std_tpl = eskd_template();
        let fonts = bundled_fonts();
        let spec_a3 = SheetSpec {
            format: "A3".into(),
            orientation: Some(Orientation::Landscape),
            title_block: Some("form1".into()),
            gap_mm: None,
            properties: BTreeMap::new(),
        };
        let mut sheet = layout_sheet(&std_tpl, &spec_a3, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let frame = sheet.frame;
        let table = default_bend_table_template();
        let tw = table.total_width_mm();
        let th = table.total_height_mm();

        let before_lines = sheet.lines.len();
        let before_texts = sheet.texts.len();
        let placed = append_table_at(&mut sheet, &std_tpl, &spec_a3, &table, [frame.x + 12.0, frame.y + 8.0], &BTreeMap::new(), &fonts).unwrap();
        assert!((placed.x - (frame.x + 12.0)).abs() < 1e-6);
        assert!((placed.y - (frame.y + 8.0)).abs() < 1e-6);
        assert!((placed.w - tw).abs() < 1e-6);
        assert!((placed.h - th).abs() < 1e-6);
        for line in &sheet.lines[before_lines..] {
            assert!(line.from[0] >= placed.x - 1e-6 && line.from[0] <= placed.x + placed.w + 1e-6);
            assert!(line.from[1] >= placed.y - 1e-6 && line.from[1] <= placed.y + placed.h + 1e-6);
            assert!(line.to[0] >= placed.x - 1e-6 && line.to[0] <= placed.x + placed.w + 1e-6);
            assert!(line.to[1] >= placed.y - 1e-6 && line.to[1] <= placed.y + placed.h + 1e-6);
        }
        assert!(sheet.texts.len() > before_texts);

        // Out-of-bounds negative origin clamps to bottom-left of frame.
        let clamped_low = append_table_at(&mut sheet, &std_tpl, &spec_a3, &table, [-50.0, -30.0], &BTreeMap::new(), &fonts).unwrap();
        assert!((clamped_low.x - frame.x).abs() < 1e-6);
        assert!((clamped_low.y - frame.y).abs() < 1e-6);

        // Out-of-bounds high origin clamps to top-right inside frame.
        let clamped_high = append_table_at(&mut sheet, &std_tpl, &spec_a3, &table, [1000.0, 1000.0], &BTreeMap::new(), &fonts).unwrap();
        assert!((clamped_high.x - (frame.x + frame.w - tw)).abs() < 1e-6);
        assert!((clamped_high.y - (frame.y + frame.h - th)).abs() < 1e-6);
    }

    #[test]
    fn table_symbols_are_drawn_without_text_and_deterministically() {
        let std_tpl = eskd_template();
        let fonts = bundled_fonts();
        let spec = SheetSpec { format: "A4".into(), orientation: None, title_block: Some("form1".into()), gap_mm: None, properties: BTreeMap::new() };
        let make_cell = |row: usize, col: usize, text: &str| CellTemplate {
            row,
            col,
            row_span: 1,
            col_span: 1,
            text: text.into(),
            rich: None,
            borders: None,
            height_mm: Some(2.5),
            slant: Some(Slant::Slanted),
            bold: None,
            width_factor: None,
            min_width_factor: None,
            align: Align::Center,
            angle_deg: 0.0,
        };
        let table = TableTemplate {
            columns_mm: vec![12.0, 12.0],
            rows_mm: vec![8.0, 8.0],
            header_rows: 0,
            auto_merge: false,
            thin_h: Vec::new(),
            thin_v: Vec::new(),
            cells: vec![make_cell(0, 0, ""), make_cell(0, 1, ""), make_cell(1, 0, "X"), make_cell(1, 1, "")],
        };
        let origin = [std_tpl.margins_mm.left + 20.0, std_tpl.margins_mm.bottom + 90.0];

        let mut plain = layout_sheet(&std_tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let plain_rect = append_table_at(&mut plain, &std_tpl, &spec, &table, origin, &BTreeMap::new(), &fonts).unwrap();
        let mut empty_symbols_sheet = layout_sheet(&std_tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let empty_rect =
            append_table_at_with_symbols(&mut empty_symbols_sheet, &std_tpl, &spec, &table, origin, &BTreeMap::new(), &fonts, &BTreeMap::new())
                .unwrap();
        assert_eq!(empty_rect, plain_rect);
        assert_eq!(empty_symbols_sheet.lines, plain.lines);
        assert_eq!(empty_symbols_sheet.texts, plain.texts);
        assert_eq!(empty_symbols_sheet.hash, plain.hash);

        let symbols = BTreeMap::from([((1, 0), HoleSummarySymbol::Quadrant)]);
        let mut with_symbol = layout_sheet(&std_tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let symbol_rect =
            append_table_at_with_symbols(&mut with_symbol, &std_tpl, &spec, &table, origin, &BTreeMap::new(), &fonts, &symbols).unwrap();
        assert_eq!(symbol_rect, plain_rect);
        let expected_segments = summary_symbol_segments(HoleSummarySymbol::Quadrant, [6.0, 4.0], 0.55 * 8.0).len();
        assert_eq!(expected_segments, 38);
        assert_eq!(with_symbol.lines.len(), plain.lines.len() + expected_segments);
        assert_eq!(&with_symbol.lines[..plain.lines.len()], &plain.lines[..]);
        let added = &with_symbol.lines[plain.lines.len()..];
        assert!(added.iter().all(|line| line.element == DrawingElement::Thin && line.stroke == StrokeKind::Thin));
        let slanted = added.iter().filter(|l| (l.to[0] - l.from[0]).abs() > 1e-9 && (l.to[1] - l.from[1]).abs() > 1e-9).count();
        assert!(slanted > 2, "quadrant sign must include diagonal fan strokes, got {slanted}");
        assert!(!with_symbol.texts.iter().any(|t| t.text == "X"));
        assert!(plain.texts.iter().any(|t| t.text == "X"));

        // Entries for missing cells are ignored.
        let mut ignored = symbols.clone();
        ignored.insert((5, 0), HoleSummarySymbol::Half);
        let mut out_of_range = layout_sheet(&std_tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        append_table_at_with_symbols(&mut out_of_range, &std_tpl, &spec, &table, origin, &BTreeMap::new(), &fonts, &ignored).unwrap();
        assert_eq!(out_of_range.lines, with_symbol.lines);

        // Symbols in merged cells are ignored too.
        let merged = TableTemplate { cells: vec![CellTemplate { row_span: 2, ..make_cell(0, 0, "") }], ..table.clone() };
        let mut merged_plain = layout_sheet(&std_tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        append_table_at(&mut merged_plain, &std_tpl, &spec, &merged, origin, &BTreeMap::new(), &fonts).unwrap();
        let mut merged_symbol = layout_sheet(&std_tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        append_table_at_with_symbols(
            &mut merged_symbol,
            &std_tpl,
            &spec,
            &merged,
            origin,
            &BTreeMap::new(),
            &fonts,
            &BTreeMap::from([((0, 0), HoleSummarySymbol::Quadrant)]),
        )
        .unwrap();
        assert_eq!(merged_symbol.lines, merged_plain.lines);

        // Repeated calls are deterministic.
        let mut repeated = layout_sheet(&std_tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        append_table_at_with_symbols(&mut repeated, &std_tpl, &spec, &table, origin, &BTreeMap::new(), &fonts, &symbols).unwrap();
        assert_eq!(repeated.lines, with_symbol.lines);
        assert_eq!(repeated.texts, with_symbol.texts);
        assert_eq!(repeated.hash, with_symbol.hash);

        // The flush-above-title-block wrapper forwards symbols as well.
        let mut above = layout_sheet(&std_tpl, &spec, &BTreeMap::new(), &fonts, 0.0).unwrap();
        let above_rect =
            append_table_above_title_block_with_symbols(&mut above, &std_tpl, &spec, &table, &BTreeMap::new(), &fonts, &symbols).unwrap();
        assert!(above_rect.w > 0.0 && above_rect.h > 0.0);
        assert!(!above.texts.iter().any(|t| t.text == "X"));
        assert!(above.lines.iter().any(|l| (l.to[0] - l.from[0]).abs() > 1e-9 && (l.to[1] - l.from[1]).abs() > 1e-9));
    }

    #[test]
    fn smart_view_settings_defaults_and_validation() {
        let defaults = SmartViewSettings::default();
        assert!(defaults.valid());
        assert_eq!(defaults.inside_default, SmartViewInsideMode::Detail);
        assert!(defaults.stay_active_after_place);
        assert_eq!(defaults.effective_cycle(), SmartViewInsideMode::ALL.to_vec());

        // All ESKD standard formats A4..A0 have non-empty portrait and landscape anchors inside sheet bounds.
        let tpl = eskd_template();
        assert!(tpl.validate().is_ok());
        for name in SmartViewSettings::STANDARD_FORMATS {
            let fmt = tpl.formats.get(name).expect("ESKD format");
            let anchors = defaults.format_anchors.get(name).expect("default format anchors");
            for orientation in [Orientation::Portrait, Orientation::Landscape] {
                let [w, h] = orient_dims(fmt.short_mm, fmt.long_mm, orientation);
                let pts = anchors.for_orientation(orientation);
                assert!(!pts.is_empty(), "{name} {orientation:?} must have anchors");
                for &[x, y] in pts {
                    assert!(x > 0.0 && x < w && y > 0.0 && y < h, "{name} {orientation:?} anchor [{x}, {y}] out of [{w}, {h}]");
                }
            }
        }

        // Changing inside_default rotates effective_cycle so it starts with inside_default.
        let mut custom = defaults.clone();
        custom.inside_default = SmartViewInsideMode::Section;
        assert!(custom.valid());
        assert_eq!(custom.effective_cycle()[0], SmartViewInsideMode::Section);

        // JSON round-trip preserves settings.
        let json = serde_json::to_string(&custom).unwrap();
        let decoded: SmartViewSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, custom);

        // Fallback for multiple formats uses proportional view_area coordinates.
        let area = SheetRect { x: 20.0, y: 60.0, w: 600.0, h: 230.0 };
        let multi = defaults.anchors_for("A4x3", Orientation::Landscape, area);
        assert_eq!(multi.len(), 5);
        for [x, y] in multi {
            assert!(x > area.x && x < area.x + area.w);
            assert!(y > area.y && y < area.y + area.h);
        }

        // Validation catches duplicate cycle items, invalid gap, and negative anchor coordinates.
        let mut bad = defaults.clone();
        bad.inside_cycle.push(SmartViewInsideMode::Detail);
        assert!(!bad.valid());

        let mut bad_gap = defaults.clone();
        bad_gap.auto_place_gap_mm = 0.0;
        assert!(!bad_gap.valid());

        let mut bad_anchor = defaults;
        bad_anchor.format_anchors.get_mut("A4").unwrap().portrait.push([-5.0, 100.0]);
        assert!(!bad_anchor.valid());
    }

    #[test]
    fn title_cell_override_round_trip_empty_and_keys() {
        let empty = TitleCellOverride::default();
        assert!(empty.is_empty());
        assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");

        let ov = TitleCellOverride {
            text: Some("1".into()),
            rich: None,
            height_mm: Some(2.5),
            slant: Some(Slant::Slanted),
            bold: Some(true),
            align: Some(Align::Center),
            width_factor: Some(0.85),
        };
        assert!(!ov.is_empty());
        let json = serde_json::to_string(&ov).unwrap();
        assert!(!json.contains("rich"));
        let decoded: TitleCellOverride = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, ov);

        // Unknown fields are rejected.
        assert!(serde_json::from_str::<TitleCellOverride>(r#"{"unknown":1}"#).is_err());

        // Key helpers handle valid coordinates and reject malformed inputs.
        assert_eq!(title_cell_override_key(0, 0), "0,0");
        assert_eq!(title_cell_override_key(12, 34), "12,34");
        assert_eq!(parse_title_cell_override_key("0,0"), Some((0, 0)));
        assert_eq!(parse_title_cell_override_key("12,34"), Some((12, 34)));
        for bad in ["", "0", ",0", "0,", " 0,0", "0,0 ", "0, 0", "+0,1", "-1,2", "1,2,3", "a,b", "999999999999999999999999999,0"] {
            assert_eq!(parse_title_cell_override_key(bad), None, "expected None for `{bad}`");
        }
    }

    #[test]
    fn apply_title_block_overrides_borrows_and_updates_cells_deterministically() {
        let tpl = eskd_template();
        let form1 = &tpl.title_blocks["form1"];

        // Empty, all-empty, invalid, and out-of-bounds maps borrow without cloning.
        assert!(matches!(apply_title_block_overrides(form1, &BTreeMap::new()), Cow::Borrowed(_)));
        let non_applying = BTreeMap::from([
            (title_cell_override_key(0, 0), TitleCellOverride::default()),
            ("bad key".into(), TitleCellOverride { text: Some("x".into()), ..Default::default() }),
            (title_cell_override_key(99, 0), TitleCellOverride { text: Some("oob".into()), ..Default::default() }),
            (title_cell_override_key(0, 99), TitleCellOverride { text: Some("oob".into()), ..Default::default() }),
        ]);
        assert!(matches!(apply_title_block_overrides(form1, &non_applying), Cow::Borrowed(_)));

        // Style override on {title} preserves text placeholder; revision row gets new cells;
        // cell (4, 5) is covered by {title}'s span (row 3..8, col 5) and must NOT be inserted.
        let overrides = BTreeMap::from([
            (
                title_cell_override_key(3, 5),
                TitleCellOverride {
                    height_mm: Some(7.0),
                    slant: Some(Slant::Regular),
                    bold: Some(true),
                    align: Some(Align::Right),
                    width_factor: Some(0.9),
                    ..Default::default()
                },
            ),
            (title_cell_override_key(4, 5), TitleCellOverride { text: Some("ignored-inside-span".into()), ..Default::default() }),
            (title_cell_override_key(0, 0), TitleCellOverride { text: Some("1".into()), align: Some(Align::Center), ..Default::default() }),
            (title_cell_override_key(0, 2), TitleCellOverride { text: Some("Изм. 01".into()), height_mm: Some(2.5), ..Default::default() }),
            (title_cell_override_key(0, 4), TitleCellOverride { text: Some("01.02".into()), align: Some(Align::Center), ..Default::default() }),
        ]);

        let updated = apply_title_block_overrides(form1, &overrides);
        assert!(matches!(updated, Cow::Owned(_)));

        let title_cell = updated.cells.iter().find(|c| c.row == 3 && c.col == 5).unwrap();
        assert_eq!(title_cell.text, "{title}");
        assert_eq!(title_cell.height_mm, Some(7.0));
        assert_eq!(title_cell.slant, Some(Slant::Regular));
        assert_eq!(title_cell.bold, Some(true));
        assert_eq!(title_cell.align, Align::Right);
        assert_eq!(title_cell.width_factor, Some(0.9));

        assert!(updated.cells.iter().all(|c| !(c.row == 4 && c.col == 5)));
        assert_eq!(updated.cells.iter().find(|c| c.row == 0 && c.col == 0).unwrap().text, "1");
        assert_eq!(updated.cells.iter().find(|c| c.row == 0 && c.col == 2).unwrap().text, "Изм. 01");
        assert_eq!(updated.cells.iter().find(|c| c.row == 0 && c.col == 4).unwrap().text, "01.02");

        // Cells remain sorted deterministically by (row, col).
        assert!(updated.cells.windows(2).all(|w| (w[0].row, w[0].col) <= (w[1].row, w[1].col)));

        // Text override clears existing rich text; rich override sets rich text.
        let mut with_rich = form1.clone();
        let target = with_rich.cells.iter_mut().find(|c| c.row == 3 && c.col == 5).unwrap();
        target.rich = Some(RichText::from_legacy_text("rich original"));
        let clear_rich = BTreeMap::from([(title_cell_override_key(3, 5), TitleCellOverride { text: Some("plain".into()), ..Default::default() })]);
        let cleared = apply_title_block_overrides(&with_rich, &clear_rich);
        let c = cleared.cells.iter().find(|c| c.row == 3 && c.col == 5).unwrap();
        assert_eq!(c.text, "plain");
        assert!(c.rich.is_none());

        let replacement_rich = RichText::from_legacy_text("new rich");
        let set_rich = BTreeMap::from([(
            title_cell_override_key(3, 5),
            TitleCellOverride { text: Some("ignored".into()), rich: Some(replacement_rich.clone()), ..Default::default() },
        )]);
        let replaced = apply_title_block_overrides(&with_rich, &set_rich);
        let c = replaced.cells.iter().find(|c| c.row == 3 && c.col == 5).unwrap();
        assert_eq!(c.rich.as_ref(), Some(&replacement_rich));
        assert_eq!(c.text, "{title}");
    }

    #[test]
    fn layout_sheet_with_overrides_renders_style_revision_cells_deterministically_and_exports_pdf() {
        let tpl = eskd_template();
        let fonts = bundled_fonts();
        let spec = SheetSpec { format: "A4".into(), orientation: None, title_block: Some("form1".into()), gap_mm: None, properties: BTreeMap::new() };
        let props = BTreeMap::from([("title".into(), "Крышка".into())]);

        let base = layout_sheet(&tpl, &spec, &props, &fonts, 0.0).unwrap();
        let empty_ov = layout_sheet_with_overrides(&tpl, &spec, &props, &BTreeMap::new(), &fonts, 0.0).unwrap();
        assert_eq!(base, empty_ov);

        let overrides = BTreeMap::from([
            (
                title_cell_override_key(3, 5),
                TitleCellOverride {
                    height_mm: Some(7.0),
                    slant: Some(Slant::Regular),
                    bold: Some(true),
                    align: Some(Align::Right),
                    width_factor: Some(0.9),
                    ..Default::default()
                },
            ),
            (title_cell_override_key(0, 0), TitleCellOverride { text: Some("1".into()), align: Some(Align::Center), ..Default::default() }),
            (title_cell_override_key(0, 1), TitleCellOverride { text: Some("2".into()), align: Some(Align::Center), ..Default::default() }),
            (title_cell_override_key(0, 2), TitleCellOverride { text: Some("ИЗМ-001".into()), height_mm: Some(2.5), ..Default::default() }),
            (title_cell_override_key(0, 3), TitleCellOverride { text: Some("Сим.".into()), height_mm: Some(2.5), ..Default::default() }),
            (title_cell_override_key(0, 4), TitleCellOverride { text: Some("05.06".into()), align: Some(Align::Center), ..Default::default() }),
        ]);

        let laid_a = layout_sheet_with_overrides(&tpl, &spec, &props, &overrides, &fonts, 0.0).unwrap();
        let laid_b = layout_sheet_with_overrides(&tpl, &spec, &props, &overrides, &fonts, 0.0).unwrap();
        assert_eq!(laid_a, laid_b);
        assert_eq!(laid_a.hash, laid_b.hash);
        assert_ne!(laid_a.hash, base.hash);

        let title = laid_a.texts.iter().find(|t| t.text == "Крышка").unwrap();
        assert_eq!(title.style.height_mm, 7.0);
        assert_eq!(title.style.slant, Slant::Regular);
        assert!(title.style.bold);
        assert_eq!(title.align, Align::Right);
        assert_eq!(title.style.width_factor, 0.9);

        for expected in ["1", "2", "ИЗМ-001", "Сим.", "05.06"] {
            assert!(laid_a.texts.iter().any(|t| t.text == expected), "missing overridden revision cell `{expected}`");
        }

        let pdf_bytes = crate::pdf::export(&[crate::pdf::Page { sheet: &laid_a, strokes: &[] }], &fonts).unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-"));
        assert!(pdf_bytes.len() > 256);
    }

    #[test]
    fn reference_dim_style_defaults_roundtrip_and_automation_checks_default_on() {
        let style = ReferenceDimStyle::default();
        assert_eq!(style.reference_note_single, "* Размер для справок");
        assert_eq!(style.reference_note_plural, "* Размеры для справок");
        assert_eq!(style.all_reference_note, "Размеры для справок");
        assert_eq!(style.approx_symbol, "≈");
        assert_eq!(style.tool_controlled_mark, "*");
        assert_eq!(style.tool_controlled_note, "Размер обеспечивается инструментом");
        assert_eq!(style.fitting_allowance_mark, "*");
        assert_eq!(style.fitting_allowance_note, "Размер с припуском на пригонку");
        assert_eq!(NormcontrolHintMode::default(), NormcontrolHintMode::BadgeAndPanel);
        for mode in [NormcontrolHintMode::BadgeAndPanel, NormcontrolHintMode::PanelOnly, NormcontrolHintMode::Quiet] {
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(serde_json::from_str::<NormcontrolHintMode>(&json).unwrap(), mode);
            assert!(json.starts_with('"'));
        }
        assert!(style.valid());
        let encoded = serde_json::to_string(&style).unwrap();
        assert_eq!(serde_json::from_str::<ReferenceDimStyle>(&encoded).unwrap(), style);

        let automation = DrawingAutomationSettings::default();
        assert!(automation.tt_check_all_reference_mode);
        assert!(automation.tt_check_tool_and_fitting_notes);
        assert!(automation.dim_check_approx_no_tolerance);
        assert!(automation.dim_check_duplicates);
        assert!(automation.dim_check_closed_chains);
        assert!(automation.dim_check_machined_unmachined);
        assert!(automation.tt_check_dimension_refs);
        assert_eq!(automation.normcontrol_hint_mode, NormcontrolHintMode::BadgeAndPanel);
        let legacy: DrawingAutomationSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy, automation);
        assert_eq!(serde_json::from_str::<ReferenceDimStyle>("{}").unwrap(), style);

        let mut template = eskd_template();
        template.reference_dim = style.clone();
        let back = StandardTemplate::from_json(&serde_json::to_string(&template).unwrap()).unwrap();
        assert_eq!(back.reference_dim, style);
        template.reference_dim.approx_symbol = "~".into();
        template.reference_dim.tool_controlled_mark = "tool".into();
        assert!(template.reference_dim.valid());
        template.reference_dim.approx_symbol = "1\n2".into();
        assert!(!template.reference_dim.valid());
    }
}
