//! Standalone drawing files (D398). Resolve the source only for calculation.
//! The combined graph is transient and must never be saved as the part.
use std::path::{Component, Path, PathBuf};

use mcadr_drawing::sheet::{Orientation, StandardTemplate};
use mcadr_graph::{Evaluation, Evaluator, Graph};
use mcadr_ops::{DrawingOrientation, Op};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use super::{
    BEND_CALLOUTS_KEY, BEND_TABLE_KEY, BEND_TABLE_ORIGIN_KEY, CalloutOverride, DimensionView, DrawingView, FLAT_KEY, FRAGMENTS_KEY,
    HOLE_CALLOUTS_KEY, HOLE_TABLE_KEY, HOLE_TABLE_ORIGIN_KEY, HoleTableConfig, ProjectionDirection, SKETCH_VIEWS_KEY, STANDARD_KEY, SectionView,
    VIEWS_KEY, ViewReference, callout_overrides_value, expected_section_side, load_standard, next_free_section_letter, parse_callout_overrides,
    resolve_standard, resolve_view_links, valid_section_letter,
};
use crate::session::UNDO_DEPTH;
use crate::{add_feature, build_graph, patch_sketch};
use mcadr_math::expr::parameter_values;

const DRAWING_FORMAT: &str = "mcadr-drawing/1";
const LEGACY_DRAWING_FORMAT: &str = "datum-drawing/1";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct DrawingFile {
    format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<PathBuf>,
    /// Optional explicit primary model path for title-block property inheritance when multiple
    /// models appear on the drawing (relative to the drawing file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title_block_source: Option<PathBuf>,
    /// Drawing-wide metadata properties shared across all sheets (override model/project values).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    properties: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sketches: BTreeMap<String, mcadr_sketch::Sketch>,
    sheets: Vec<Map<String, Value>>,
}

/// One local sketch instance on a sheet (D453): lower-left sheet position of the sketch origin
/// and the sketch's model millimetres per paper millimetre, as for a projected view.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LocalFragment {
    /// Stable ID of a document-level local sketch.
    pub sketch: String,
    pub origin: [f64; 2],
    pub scale: f64,
}

/// A root view selects an output in a specific model configuration.
/// Face and plane IDs on DrawingView are scoped to this reference.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViewSource {
    pub document: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    pub output: ViewReference,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub occurrences: Vec<ViewReference>,
}

/// A flat pattern (`Op::Unfold`) placed on a sheet of a standalone drawing.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlatView {
    pub source: ViewSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rotated_90: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub breaks: Vec<super::PartBreak>,
}

/// Outcome of [`DrawingSession::auto_layout_flat`].
#[derive(Clone, Debug, PartialEq)]
pub struct FlatAutoLayoutOutcome {
    pub target_sheet: usize,
    pub created_new_sheet: bool,
    pub rotated_90: bool,
    pub scale: f64,
    pub breaks: usize,
}

/// Where to place the flat pattern during sheet auto-layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlatPlacementMode {
    /// Follow standard rules: place on sheet 2 when populating an empty drawing, or overflow when tight.
    #[default]
    Auto,
    /// Place the flat pattern on sheet 1 alongside 3D views (overflowing to sheet 2 only if it does not fit).
    Sheet1,
    /// Always place the flat pattern on a dedicated sheet 2 with the bend table.
    Sheet2,
}

/// Per-run overrides for [`DrawingSession::auto_layout_sheet_with_options`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutoLayoutOptions {
    /// Override flat pattern orientation (`None` inherits `automation.flat_orientation`).
    pub flat_orientation: Option<mcadr_drawing::sheet::FlatViewOrientation>,
    /// Override sheet 1 format (e.g. `"A4"`, `"A3"`, `"A2"`, `"A1"`, `"A0"`). `None` keeps current format.
    pub sheet1_format: Option<String>,
    /// Override sheet 2 (flat sheet) format. `None` inherits sheet 1 format.
    pub sheet2_format: Option<String>,
    /// Where to place the flat pattern (`Auto`, `Sheet1`, or `Sheet2`).
    pub flat_placement: FlatPlacementMode,
}

impl FlatView {
    fn validate(&self) -> Result<(), String> {
        if self.source.document.as_os_str().is_empty()
            || self.source.document.components().any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        {
            return Err("expected a relative flat view source".into());
        }
        if self.source.level.as_deref().is_some_and(|level| level.trim().is_empty()) {
            return Err("flat view level cannot be empty".into());
        }
        if let Some(origin) = self.origin
            && !origin.iter().all(|v| v.is_finite())
        {
            return Err("flat view origin must be finite".into());
        }
        if let Some(scale) = self.scale
            && (!scale.is_finite() || scale <= 0.0)
        {
            return Err("flat view scale must be positive and finite".into());
        }
        Ok(())
    }
}

/// An enabled unfold feature offered for placement as a flat pattern view.
#[derive(Clone, Debug, PartialEq)]
pub struct FlatChoice {
    pub name: String,
    pub source: ViewSource,
    pub size: [f64; 2],
}

impl ViewSource {
    /// The model document this source names, resolved beside `drawing` and lexically
    /// normalized to an absolute path without reading the model.
    pub fn resolved_document(&self, drawing: &Path) -> Result<PathBuf, String> {
        absolute_path(&drawing.with_file_name(&self.document))
    }
}

/// A sheet's root view and its explicit model source, listed without loading the model.
#[derive(Clone, Debug, PartialEq)]
pub struct RootSource {
    /// Sheet index in document order.
    pub sheet: usize,
    pub sheet_name: String,
    /// Root view key on the sheet.
    pub view: DimensionView,
    pub source: ViewSource,
}

/// One linked model sketch placed on a sheet (D481): the relative model document, optional
/// execution, the sketch feature ID, the sheet origin and the sketch model millimetres per paper
/// millimetre, matching a local fragment's placement and scale.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SketchView {
    pub document: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    pub sketch: ViewReference,
    pub origin: [f64; 2],
    pub scale: f64,
}

impl SketchView {
    /// Build a linked sketch view with `document` stored relative to the drawing file, as for a
    /// `ViewSource`.
    pub fn new(drawing: &Path, model: &Path, level: Option<String>, sketch: ViewReference, origin: [f64; 2], scale: f64) -> Result<Self, String> {
        let document = relative_path(drawing, model)?;
        check_path(drawing, &document)?;
        let view = Self { document, level, sketch, origin, scale };
        view.validate()?;
        Ok(view)
    }

    fn validate(&self) -> Result<(), String> {
        if self.document.as_os_str().is_empty() || self.document.components().any(|c| matches!(c, Component::Prefix(_) | Component::RootDir)) {
            return Err("expected a relative linked sketch source".into());
        }
        if self.level.as_deref().is_some_and(|level| level.trim().is_empty()) {
            return Err("linked sketch level cannot be empty".into());
        }
        if !self.scale.is_finite() || self.scale <= 0.0 {
            return Err("linked sketch scale must be positive and finite".into());
        }
        if !self.origin.iter().all(|value| value.is_finite()) {
            return Err("linked sketch origin must be finite".into());
        }
        Ok(())
    }
}

/// A sketch choice of a model configuration offered for a linked sketch view (D481).
#[derive(Clone, Debug, PartialEq)]
pub struct SketchChoice {
    pub name: String,
    pub reference: ViewReference,
}

/// Outputs of an explicit transfer of embedded drawing sheets to files on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedDrawing {
    pub model: PathBuf,
    pub drawing: PathBuf,
    pub sheets: usize,
}

/// One work plane in an evaluated source configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewChoicePlane {
    pub name: String,
    pub reference: ViewReference,
    pub direction: ProjectionDirection,
    pub plane: mcadr_ops::SketchPlane,
}

/// Body outputs and work planes of one evaluated source configuration.
pub struct ViewChoices {
    pub outputs: Vec<(String, ViewSource, mcadr_graph::ValueRef)>,
    pub planes: Vec<ViewChoicePlane>,
}

type Sheet = Map<String, Value>;

pub(super) fn prepare_local_sketch(sketch: &mcadr_sketch::Sketch) -> Result<(mcadr_sketch::Sketch, mcadr_ops::Placed), String> {
    let lookup = |name: &str| Err(mcadr_math::expr::ExprError::Unknown(name.to_string()));
    let resolved = sketch.resolve(&lookup)?;
    let source = |_: Option<&str>| Err(mcadr_brep::BrepError::Sketch("a local drawing sketch projects nothing".into()));
    let placed = mcadr_ops::place(&resolved, None, None, None, None, &BTreeMap::new(), &source, None).map_err(|e| e.to_string())?;
    Ok((resolved, placed))
}

fn sheet_items<T: serde::de::DeserializeOwned>(sheet: &Sheet, key: &str) -> Result<Vec<T>, String> {
    match sheet.get("metadata").and_then(|metadata| metadata.get(key)) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(value) => Vec::deserialize(value).map_err(|e| format!("{key}: {e}")),
    }
}

fn set_sheet_items<T: Serialize>(sheet: &mut Sheet, key: &str, items: &[T]) -> Result<(), String> {
    if items.is_empty() && !sheet.get("metadata").is_some_and(|metadata| metadata.get(key).is_some()) {
        return Ok(());
    }
    let metadata = sheet.entry("metadata").or_insert_with(|| Value::Object(Map::new())).as_object_mut().ok_or("invalid sheet metadata")?;
    if items.is_empty() {
        metadata.remove(key);
    } else {
        metadata.insert(key.into(), serde_json::to_value(items).map_err(|e| e.to_string())?);
    }
    Ok(())
}

fn sheet_fragments(sheet: &Sheet) -> Result<Vec<LocalFragment>, String> {
    sheet_items(sheet, FRAGMENTS_KEY)
}

fn sheet_sketch_views(sheet: &Sheet) -> Result<Vec<SketchView>, String> {
    sheet_items(sheet, SKETCH_VIEWS_KEY)
}

fn sheet_flat(sheet: &Sheet) -> Result<Option<FlatView>, String> {
    match sheet.get("metadata").and_then(|metadata| metadata.get(FLAT_KEY)) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => FlatView::deserialize(value).map(Some).map_err(|e| format!("{FLAT_KEY}: {e}")),
    }
}

fn set_sheet_flat(sheet: &mut Sheet, flat: Option<&FlatView>) -> Result<(), String> {
    if flat.is_none() && !sheet.get("metadata").is_some_and(|metadata| metadata.get(FLAT_KEY).is_some()) {
        return Ok(());
    }
    let metadata = sheet.entry("metadata").or_insert_with(|| Value::Object(Map::new())).as_object_mut().ok_or("invalid sheet metadata")?;
    match flat {
        None => {
            metadata.remove(FLAT_KEY);
        }
        Some(flat) => {
            metadata.insert(FLAT_KEY.into(), serde_json::to_value(flat).map_err(|e| e.to_string())?);
        }
    }
    Ok(())
}

fn sheet_bend_table(sheet: &Sheet) -> Option<bool> {
    sheet.get("metadata").and_then(|metadata| metadata.get(BEND_TABLE_KEY)).and_then(Value::as_bool)
}

fn set_sheet_bend_table(sheet: &mut Sheet, show: Option<bool>) -> Result<(), String> {
    if show.is_none() && !sheet.get("metadata").is_some_and(|metadata| metadata.get(BEND_TABLE_KEY).is_some()) {
        return Ok(());
    }
    let metadata = sheet.entry("metadata").or_insert_with(|| Value::Object(Map::new())).as_object_mut().ok_or("invalid sheet metadata")?;
    match show {
        None => {
            metadata.remove(BEND_TABLE_KEY);
        }
        Some(show) => {
            metadata.insert(BEND_TABLE_KEY.into(), Value::Bool(show));
        }
    }
    Ok(())
}

fn set_sheet_bend_table_origin(sheet: &mut Sheet, origin: Option<[f64; 2]>) -> Result<(), String> {
    if origin.is_none() && !sheet.get("metadata").is_some_and(|metadata| metadata.get(BEND_TABLE_ORIGIN_KEY).is_some()) {
        return Ok(());
    }
    let metadata = sheet.entry("metadata").or_insert_with(|| Value::Object(Map::new())).as_object_mut().ok_or("invalid sheet metadata")?;
    match origin {
        None => {
            metadata.remove(BEND_TABLE_ORIGIN_KEY);
        }
        Some([x, y]) => {
            if !x.is_finite() || !y.is_finite() {
                return Err("bend table origin must be finite coordinates".into());
            }
            metadata.insert(BEND_TABLE_ORIGIN_KEY.into(), serde_json::json!([x, y]));
        }
    }
    Ok(())
}

fn checked_callout_key(key: &str) -> Result<String, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("callout key must not be empty".into());
    }
    Ok(key.to_owned())
}

fn update_callout_overrides(sheet: &mut Sheet, metadata_key: &str, edit: impl FnOnce(&mut BTreeMap<String, CalloutOverride>)) -> Result<(), String> {
    let mut map = parse_callout_overrides(sheet.get("metadata").and_then(|metadata| metadata.get(metadata_key)));
    edit(&mut map);
    let value = callout_overrides_value(&map);
    let has_key = sheet.get("metadata").is_some_and(|metadata| metadata.get(metadata_key).is_some());
    if value.is_none() && !has_key {
        return Ok(());
    }
    let metadata = sheet.entry("metadata").or_insert_with(|| Value::Object(Map::new())).as_object_mut().ok_or("invalid sheet metadata")?;
    match value {
        Some(value) => {
            metadata.insert(metadata_key.into(), value);
        }
        None => {
            metadata.remove(metadata_key);
        }
    }
    Ok(())
}

fn set_sheet_hole_table(sheet: &mut Sheet, table: Option<HoleTableConfig>) -> Result<(), String> {
    let has_table = sheet.get("metadata").is_some_and(|metadata| metadata.get(HOLE_TABLE_KEY).is_some());
    let has_origin = sheet.get("metadata").is_some_and(|metadata| metadata.get(HOLE_TABLE_ORIGIN_KEY).is_some());
    match table {
        Some(mut table) => {
            if let Some(anchor) = &mut table.datum {
                let id = anchor.id.trim().to_owned();
                if id.is_empty() || mcadr_brep::TopoId::parse(&id).is_none() {
                    return Err("hole table datum must reference a valid anchor id".into());
                }
                anchor.id = id;
            }
            let value = serde_json::to_value(&table).map_err(|e| e.to_string())?;
            let metadata = sheet.entry("metadata").or_insert_with(|| Value::Object(Map::new())).as_object_mut().ok_or("invalid sheet metadata")?;
            metadata.insert(HOLE_TABLE_KEY.into(), value);
        }
        None => {
            if !has_table && !has_origin {
                return Ok(());
            }
            let metadata = sheet.entry("metadata").or_insert_with(|| Value::Object(Map::new())).as_object_mut().ok_or("invalid sheet metadata")?;
            metadata.remove(HOLE_TABLE_KEY);
            metadata.remove(HOLE_TABLE_ORIGIN_KEY);
        }
    }
    Ok(())
}

fn set_sheet_hole_table_origin(sheet: &mut Sheet, origin: Option<[f64; 2]>) -> Result<(), String> {
    if origin.is_none() && !sheet.get("metadata").is_some_and(|metadata| metadata.get(HOLE_TABLE_ORIGIN_KEY).is_some()) {
        return Ok(());
    }
    if let Some([x, y]) = origin
        && (!x.is_finite() || !y.is_finite())
    {
        return Err("hole table origin must be finite coordinates".into());
    }
    let metadata = sheet.entry("metadata").or_insert_with(|| Value::Object(Map::new())).as_object_mut().ok_or("invalid sheet metadata")?;
    match origin {
        None => {
            metadata.remove(HOLE_TABLE_ORIGIN_KEY);
        }
        Some([x, y]) => {
            metadata.insert(HOLE_TABLE_ORIGIN_KEY.into(), serde_json::json!([x, y]));
        }
    }
    Ok(())
}

#[derive(Default)]
struct Sources {
    roots: BTreeMap<DimensionView, ViewSource>,
    parents: BTreeMap<DimensionView, DimensionView>,
    keys: Vec<DimensionView>,
}

fn take_sources(sheet: &mut Sheet, path: &Path) -> Result<Sources, String> {
    let Some(data) = sheet.get_mut("metadata").and_then(|m| m.get_mut(VIEWS_KEY)) else { return Ok(Sources::default()) };
    let views = data.as_array_mut().ok_or("expected drawing.views array")?;
    let mut result = Sources::default();
    let mut sources = Vec::new();
    for (i, view) in views.iter_mut().enumerate() {
        let root = view.get("parent").is_none_or(Value::is_null);

        if let Some(value) = view.as_object_mut().and_then(|v| v.remove("source")) {
            if !root {
                return Err(format!("views[{i}]: derived views inherit the parent source"));
            }
            let source: ViewSource = serde_json::from_value(value).map_err(|e| format!("views[{i}]: {e}"))?;
            check_path(path, &source.document)?;
            sources.push((i, source));
        }
    }
    if !sources.is_empty() {
        let mut parsed: Vec<DrawingView> = serde::Deserialize::deserialize(&*data).map_err(|e| e.to_string())?;
        resolve_view_links(&mut parsed)?;
        for (i, source) in sources {
            result.roots.insert(parsed[i].key(), source);
        }
        for view in parsed {
            result.keys.push(view.key());
            if let Some(parent) = view.parent {
                result.parents.insert(view.key(), parent);
            } else if !result.roots.contains_key(&view.key()) {
                return Err("each root view needs a source".into());
            }
        }
    }
    Ok(result)
}

fn check_path(path: &Path, source: &Path) -> Result<(), String> {
    if source.as_os_str().is_empty() || source.components().any(|c| matches!(c, Component::Prefix(_) | Component::RootDir)) {
        return Err("expected a relative drawing source".into());
    }
    if path.with_file_name(source) == path {
        return Err("circular drawing source".into());
    }
    Ok(())
}

/// Editable drawing data. Relative references stay anchored to the opened file.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawingDocument {
    path: PathBuf,
    file: DrawingFile,
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Write `bytes` beside `path` into a freshly created temporary file and rename it over `path`.
/// `create_new` never follows an existing link, and `rename` replaces the directory entry rather
/// than the inode a hard link or symlink points at; an existing foreign temporary file is left
/// untouched.
pub(super) fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
    let written = file.write_all(bytes);
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(format!("{}: {error}", path.display()));
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("{}: {error}", path.display()));
    }
    Ok(())
}

pub(super) fn absolute_path(path: &Path) -> Result<PathBuf, String> {
    let joined = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().map_err(|e| e.to_string())?.join(path) };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => out.push(component.as_os_str()),
        }
    }
    Ok(out)
}

/// Relative reference from the folder of `drawing` to `model`, with `..` where needed.
fn relative_path(drawing: &Path, model: &Path) -> Result<PathBuf, String> {
    let base = absolute_path(drawing.parent().unwrap_or(Path::new("")))?;
    let target = absolute_path(model)?;
    if base == target {
        return Err("circular drawing source".into());
    }
    let base: Vec<_> = base.components().collect();
    let target: Vec<_> = target.components().collect();
    let common = base.iter().zip(&target).take_while(|(a, b)| a == b).count();
    let mut relative = PathBuf::new();
    for _ in common..base.len() {
        relative.push("..");
    }
    for component in &target[common..] {
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            return Err("expected a relative drawing source".into());
        }
        relative.push(component.as_os_str());
    }
    Ok(relative)
}

fn sheet_fields(name: &str, standard: &str, format: &str) -> Sheet {
    let mut sheet = Sheet::new();
    sheet.insert("name".into(), Value::String(name.into()));
    sheet.insert("op".into(), Value::String("drawing_sheet".into()));
    sheet.insert("standard".into(), Value::String(standard.into()));
    sheet.insert("format".into(), Value::String(format.into()));
    sheet
}

impl DrawingDocument {
    /// Open without loading the source, even when it is offline.
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = serde_json::from_str(&read(path)?).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::new(path, file)
    }

    /// New standalone drawing with one default sheet; nothing is written until `save`.
    pub fn new_empty(path: &Path) -> Result<Self, String> {
        let file = DrawingFile {
            format: DRAWING_FORMAT.into(),
            source: None,
            title_block_source: None,
            properties: BTreeMap::new(),
            sketches: BTreeMap::new(),
            sheets: vec![sheet_fields("sheet", "ESKD", "A4")],
        };
        Self::new(path, file)
    }

    /// New standalone drawing with a relative model source and one default sheet.
    pub fn new_from_model(path: &Path, model: &Path) -> Result<Self, String> {
        let source = relative_path(path, model).map_err(|e| format!("{}: {e}", path.display()))?;
        let file = DrawingFile {
            format: DRAWING_FORMAT.into(),
            source: Some(source),
            title_block_source: None,
            properties: BTreeMap::new(),
            sketches: BTreeMap::new(),
            sheets: vec![sheet_fields("sheet", "ESKD", "A4")],
        };
        Self::new(path, file)
    }

    /// Drawing-wide metadata properties (shared across all sheets of this drawing).
    pub fn properties(&self) -> &BTreeMap<String, String> {
        &self.file.properties
    }

    /// Mutable access to drawing-wide metadata properties.
    pub fn properties_mut(&mut self) -> &mut BTreeMap<String, String> {
        &mut self.file.properties
    }

    /// Explicit primary model source path for title block inheritance (relative to drawing file).
    pub fn title_block_source(&self) -> Option<&Path> {
        self.file.title_block_source.as_deref()
    }

    /// Set or clear the explicit primary model source for title block inheritance.
    pub fn set_title_block_source(&mut self, source: Option<PathBuf>) {
        self.file.title_block_source = source;
    }

    /// Resolves the primary model `(absolute_path, level)` used for title-block property inheritance:
    /// explicit `title_block_source` → first root view or flat view across sheets → document `source`.
    pub fn primary_title_block_model(&self) -> Option<(PathBuf, Option<String>)> {
        let resolve = |rel: &Path| -> PathBuf {
            let joined = self.path.parent().unwrap_or_else(|| Path::new("")).join(rel);
            absolute_path(&joined).unwrap_or(joined)
        };
        if let Some(ref rel) = self.file.title_block_source {
            return Some((resolve(rel), None));
        }
        for sheet in &self.file.sheets {
            if let Some(views) = sheet.get("metadata").and_then(|m| m.get(VIEWS_KEY)).and_then(Value::as_array) {
                for view in views {
                    if let Some(src_val) = view.get("source")
                        && let Ok(src) = serde_json::from_value::<ViewSource>(src_val.clone())
                    {
                        return Some((resolve(&src.document), src.level));
                    }
                }
            }
            if let Some(flat_val) = sheet.get("metadata").and_then(|m| m.get(FLAT_KEY))
                && let Ok(flat) = serde_json::from_value::<FlatView>(flat_val.clone())
            {
                return Some((resolve(&flat.source.document), flat.source.level));
            }
        }
        self.file.source.as_deref().map(|rel| (resolve(rel), None))
    }

    /// Builds the property inheritance context (model metadata + computed mass/material + drawing properties).
    pub(super) fn build_property_context(
        &self,
        models: &Models,
        project: Option<&Path>,
        lookup: &Lookup<'_>,
    ) -> super::properties::DrawingPropertyContext {
        let mut ctx = super::properties::DrawingPropertyContext { drawing: self.file.properties.clone(), ..Default::default() };
        let Some((model_path, level)) = self.primary_title_block_model() else {
            return ctx;
        };
        let display_name = model_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| model_path.display().to_string());
        ctx.model_source = Some(super::properties::TitleBlockModelSource { path: Some(model_path.clone()), level: level.clone(), display_name });

        let loaded_doc = lookup(&model_path).cloned().or_else(|| {
            let text = fs::read_to_string(&model_path).ok()?;
            crate::parse_doc(&text).ok()
        });
        if let Some(doc) = loaded_doc {
            ctx.model_root = doc.properties.clone();
            if let Some(ref lvl) = level {
                ctx.model_level = doc.level_property_overrides(lvl).unwrap_or_default();
            }
            // Find matching evaluated (Graph, Evaluation) in `models.loaded` (checking exact or canonical path).
            let evaluated = models
                .loaded
                .iter()
                .find(|((p, l), _)| l == &level && (p == &model_path || absolute_path(p).ok().as_deref() == Some(model_path.as_path())));
            if let Some((_, (g, eval))) = evaluated {
                ctx.computed_model = super::properties::compute_model_properties(&doc, level.as_deref(), g, eval, project);
            }
        }
        ctx
    }

    /// Applies drawing-level and sheet-level title-block edits (properties + per-cell overrides).
    /// Project and linked-model write-backs are performed separately so each file keeps its own undo/save lifecycle.
    pub fn apply_title_block_edit(&mut self, edit: &super::properties::TitleBlockEdit) -> Result<(), String> {
        for key in &edit.drawing_remove {
            self.file.properties.remove(key);
        }
        for (k, v) in &edit.drawing_set {
            self.file.properties.insert(k.clone(), v.clone());
        }
        let sheet = self
            .file
            .sheets
            .iter_mut()
            .find(|s| s.get("name").and_then(Value::as_str) == Some(edit.sheet.as_str()))
            .ok_or_else(|| format!("unknown drawing sheet `{}`", edit.sheet))?;

        if !edit.sheet_set.is_empty() || !edit.sheet_remove.is_empty() {
            let props_val = sheet.entry("properties").or_insert_with(|| serde_json::json!({}));
            let props = props_val.as_object_mut().ok_or("sheet `properties` must be an object")?;
            for key in &edit.sheet_remove {
                props.remove(key);
            }
            for (k, v) in &edit.sheet_set {
                props.insert(k.clone(), Value::String(v.clone()));
            }
            if props.is_empty() {
                sheet.remove("properties");
            }
        }

        let cleaned: BTreeMap<String, mcadr_drawing::sheet::TitleCellOverride> =
            edit.cell_overrides.iter().filter(|(_, ov)| !ov.is_empty()).map(|(k, v)| (k.clone(), v.clone())).collect();
        if cleaned.is_empty() {
            if let Some(meta) = sheet.get_mut("metadata").and_then(Value::as_object_mut) {
                meta.remove(super::TITLE_BLOCK_OVERRIDES_KEY);
                if meta.is_empty() {
                    sheet.remove("metadata");
                }
            }
        } else {
            let meta =
                sheet.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet `metadata` must be an object")?;
            meta.insert(super::TITLE_BLOCK_OVERRIDES_KEY.into(), serde_json::to_value(&cleaned).map_err(|e| e.to_string())?);
        }
        Ok(())
    }

    fn new(path: &Path, file: DrawingFile) -> Result<Self, String> {
        let doc = Self { path: path.into(), file };
        doc.validate().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(doc)
    }

    /// A document-wide source on an empty drawing is a default for the first view.
    /// Existing legacy model inputs must not be silently discarded.
    fn append_view(&mut self, index: usize, view: DrawingView, source: Option<&ViewSource>) -> Result<(), String> {
        if view.parent.is_some() == source.is_some() {
            return Err("only a root view requires a source".into());
        }
        let mut entry = serde_json::to_value(view).map_err(|e| e.to_string())?;
        if let Some(source) = source {
            if self.source().is_some() {
                let mut earlier = BTreeSet::new();
                for sheet in self.sheets() {
                    if sheet
                        .get("inputs")
                        .and_then(Value::as_array)
                        .is_some_and(|inputs| inputs.iter().any(|v| !earlier.contains(v.as_str().unwrap_or_default())))
                        || sheet.get("metadata").and_then(|m| m.get(VIEWS_KEY)).and_then(Value::as_array).is_some_and(|v| !v.is_empty())
                    {
                        return Err("existing document-wide model inputs require migration".into());
                    }
                    earlier.insert(sheet["name"].as_str().ok_or("missing sheet name")?);
                }
                self.file.source = None;
            }
            entry["source"] = serde_json::to_value(source).map_err(|e| e.to_string())?;
        }
        let sheet = self.sheets_mut().get_mut(index).ok_or("unknown sheet")?;
        let metadata = sheet.entry("metadata").or_insert_with(|| Value::Object(Map::new())).as_object_mut().ok_or("invalid sheet metadata")?;
        metadata.entry(VIEWS_KEY).or_insert_with(|| Value::Array(Vec::new())).as_array_mut().ok_or("invalid drawing views")?.push(entry);
        Ok(())
    }

    pub fn next_view_id(&self, index: usize) -> Result<u32, String> {
        let sheet = self.sheets().get(index).ok_or("unknown drawing sheet")?;
        let entries = sheet.get("metadata").and_then(|m| m.get(VIEWS_KEY)).and_then(Value::as_array);
        entries
            .into_iter()
            .flatten()
            .filter_map(|v| v.get("id")?.as_u64())
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| "view IDs exhausted".into())
    }

    /// Build a child from the actual rendered parent, including its source variant and roll.
    pub fn projected_view(
        &self,
        index: usize,
        page: &super::DrawingPage,
        key: DimensionView,
        side: super::ProjectionSide,
    ) -> Result<DrawingView, String> {
        self.projected_view_with_breaks(index, page, key, side, Vec::new(), None)
    }

    /// Like [`Self::projected_view`], pre-attaching `breaks` and optional `min_gap_mm` so long broken profiles fit cleanly.
    pub fn projected_view_with_breaks(
        &self,
        index: usize,
        page: &super::DrawingPage,
        key: DimensionView,
        side: super::ProjectionSide,
        breaks: Vec<super::PartBreak>,
        min_gap_mm: Option<f64>,
    ) -> Result<DrawingView, String> {
        use super::ProjectionSide::*;
        let parent = page.views.iter().find(|v| v.key() == key).ok_or("missing parent view")?;
        let target = page.targets.get(&key).ok_or("missing parent output")?;
        let direction = parent.direction.projected(side)?;
        let projection = page.project_body(target.value.body().ok_or("missing body")?, direction)?;
        let has_breaks = !breaks.is_empty();
        let mut view = DrawingView {
            id: Some(self.next_view_id(index)?),
            direction,
            scale: parent.scale,
            parent: Some(key),
            section: None,
            complex_section: None,
            auxiliary: None,
            local: None,
            detail: None,
            crop: None,
            local_sections: Vec::new(),
            breaks,
            side: Some(side),
            legacy_key: None,
            origin: parent.origin,
            support: None,
            plane: None,
            detached: false,
            label_note: None,
            label_offset: None,
            arrow_offset: None,
        };
        let template = self.sheet_standard(index)?;
        let gap = min_gap_mm.map_or(template.view_gap_mm, |g| template.view_gap_mm.max(g));
        let mut child = projection.view_size(&view);
        if has_breaks {
            for brk in &mut view.breaks {
                let base_coord = match brk.axis {
                    super::BreakAxis::Horizontal => projection.geometry.minimum[0],
                    super::BreakAxis::Vertical => projection.geometry.minimum[1],
                };
                brk.start += base_coord;
                brk.end += base_coord;
                let cut_paper = (brk.end - brk.start).max(0.0) / view.scale;
                let gap_mm = brk.gap_mm.unwrap_or(template.part_break.gap_mm);
                match brk.axis {
                    super::BreakAxis::Horizontal => child[0] = (child[0] - cut_paper + gap_mm).max(gap_mm),
                    super::BreakAxis::Vertical => child[1] = (child[1] - cut_paper + gap_mm).max(gap_mm),
                }
            }
        }
        match side {
            Above => view.origin[1] += target.size[1] + gap,
            Below => view.origin[1] -= gap + child[1],
            Right => view.origin[0] += target.size[0] + gap,
            Left => view.origin[0] -= gap + child[0],
        }
        if !has_breaks && !projection.fits_placement(page, &view) {
            return Err("projected view does not fit on the sheet or overlaps another view".into());
        }
        Ok(view)
    }

    fn orient_view(&mut self, index: usize, key: DimensionView, direction: ProjectionDirection) -> Result<BTreeSet<DimensionView>, String> {
        direction.frame()?;
        let sheet = self.sheets_mut().get_mut(index).ok_or("unknown drawing sheet")?;
        let entries = sheet.get_mut("metadata").and_then(|m| m.get_mut(VIEWS_KEY)).and_then(Value::as_array_mut).ok_or("missing views")?;
        let mut views = Vec::with_capacity(entries.len());
        for entry in entries.iter_mut() {
            let source = entry.as_object_mut().ok_or("invalid drawing view")?.remove("source");
            let view = serde::Deserialize::deserialize(&*entry).map_err(|e: serde_json::Error| e.to_string())?;
            if let Some(source) = source {
                entry["source"] = source;
            }
            views.push(view);
        }
        // Recover old sides while the original root direction is still available.
        resolve_view_links(&mut views)?;
        let branch = super::deletion::view_branch(&views, key).ok_or("unknown view")?;
        if branch[0].parent.is_some() {
            return Err("change the orientation of the base view".into());
        }
        let keys: BTreeSet<_> = branch.iter().map(|v| v.key()).collect();
        let root = views.iter_mut().find(|v| v.key() == key).ok_or("unknown view")?;
        root.reorient(direction);
        root.support = None;
        root.plane = None;
        resolve_view_links(&mut views)?;
        for (entry, view) in entries.iter_mut().zip(views) {
            if keys.contains(&view.key()) {
                let source = entry.as_object_mut().and_then(|e| e.remove("source"));
                *entry = serde_json::to_value(view).map_err(|e| e.to_string())?;
                if let Some(source) = source {
                    entry["source"] = source;
                }
            }
        }
        Ok(keys)
    }

    /// Replace the cutting-plane supports and viewing side of an existing section contour view.
    pub fn update_section_view(
        &mut self,
        index: usize,
        key: DimensionView,
        direction: ProjectionDirection,
        section: SectionView,
    ) -> Result<(), String> {
        let allowed = self.sheet_standard(index)?.section_mark.allowed_letters();
        let sheet = self.sheets_mut().get_mut(index).ok_or("unknown drawing sheet")?;
        let entries = sheet.get_mut("metadata").and_then(|m| m.get_mut(VIEWS_KEY)).and_then(Value::as_array_mut).ok_or("missing views")?;
        let mut views = Vec::with_capacity(entries.len());
        for entry in entries.iter() {
            let mut value = entry.clone();
            if let Some(object) = value.as_object_mut() {
                object.remove("source");
            }
            views.push(serde::Deserialize::deserialize(&value).map_err(|e: serde_json::Error| e.to_string())?);
        }
        resolve_view_links(&mut views)?;
        let position = views.iter().position(|view| view.key() == key).ok_or("unknown view")?;
        if views[position].section.is_none() {
            return Err("view is not a section contour".into());
        }
        let old_side = views[position].side;
        let old_detached = views[position].detached;
        let old_direction = views[position].direction;
        views[position].direction = direction;
        let mut section = section;
        // The stored letter is the single source of truth; renaming goes through `rename_section`.
        section.letter = views[position].section.as_ref().and_then(|existing| existing.letter.clone());
        if let Some(letter) = section.letter.as_deref()
            && !valid_section_letter(letter, &allowed)
        {
            return Err(format!("invalid section letter `{letter}`"));
        }
        views[position].section = Some(section);
        let direction_changed = old_direction != direction;
        views[position].detached = old_detached;
        if old_side.is_some() {
            if let Some(expected) = expected_section_side(direction) {
                views[position].side = Some(expected);
                if direction_changed && !old_detached {
                    // The view stayed on the paper side of the old direction; changing the view
                    // breaks the projection link, so it becomes freely placed.
                    views[position].detached = true;
                }
            } else if !old_detached {
                // Keep the old side so resolve_view_links rejects the unsupported direction.
                views[position].side = old_side;
            } else {
                views[position].side = old_side;
            }
        }
        resolve_view_links(&mut views)?;
        let source = entries[position].as_object_mut().and_then(|object| object.remove("source"));
        entries[position] = serde_json::to_value(&views[position]).map_err(|e| e.to_string())?;
        if let Some(source) = source {
            entries[position]["source"] = source;
        }
        Ok(())
    }

    fn mutate_view(
        &mut self,
        index: usize,
        view: DimensionView,
        mutate: impl FnOnce(&mut DrawingView) -> Result<bool, String>,
    ) -> Result<(), String> {
        let sheet = self.file.sheets.get(index).ok_or("unknown drawing sheet")?;
        let entries = sheet.get("metadata").and_then(|metadata| metadata.get(VIEWS_KEY)).and_then(Value::as_array).ok_or("missing views")?;
        let mut views = Vec::with_capacity(entries.len());
        for entry in entries {
            let mut value = entry.clone();
            if let Some(object) = value.as_object_mut() {
                object.remove("source");
            }
            views.push(serde::Deserialize::deserialize(&value).map_err(|e: serde_json::Error| e.to_string())?);
        }
        resolve_view_links(&mut views)?;
        let position = views.iter().position(|candidate| candidate.key() == view).ok_or("unknown view")?;
        if !mutate(&mut views[position])? {
            return Ok(());
        }
        resolve_view_links(&mut views)?;
        let target = self.sheets_mut().get_mut(index).ok_or("unknown drawing sheet")?;
        let entries =
            target.get_mut("metadata").and_then(|metadata| metadata.get_mut(VIEWS_KEY)).and_then(Value::as_array_mut).ok_or("missing views")?;
        let source = entries[position].as_object_mut().and_then(|object| object.remove("source"));
        entries[position] = serde_json::to_value(&views[position]).map_err(|e| e.to_string())?;
        if let Some(source) = source {
            entries[position]["source"] = source;
        }
        Ok(())
    }

    /// Replace the long-part breaks on a view (empty `breaks` restores the full view length).
    pub fn set_view_breaks(&mut self, index: usize, view: DimensionView, breaks: Vec<super::PartBreak>) -> Result<(), String> {
        self.mutate_view(index, view, |target| {
            if target.breaks == breaks {
                return Ok(false);
            }
            target.breaks = breaks;
            Ok(true)
        })
    }

    /// Replace the partial-view crop break on a view (`None` clears the crop).
    pub fn set_view_crop(&mut self, index: usize, view: DimensionView, crop: Option<super::ViewBreak>) -> Result<(), String> {
        self.mutate_view(index, view, |target| {
            if target.crop == crop {
                return Ok(false);
            }
            target.crop = crop;
            Ok(true)
        })
    }

    /// Replace the local sections on a view (empty clears all local sections).
    pub fn set_view_local_sections(&mut self, index: usize, view: DimensionView, local_sections: Vec<super::LocalSection>) -> Result<(), String> {
        self.mutate_view(index, view, |target| {
            if target.local_sections == local_sections {
                return Ok(false);
            }
            target.local_sections = local_sections;
            Ok(true)
        })
    }

    /// Update the auxiliary view parameters and optional `detached` flag on a view.
    pub fn set_view_auxiliary(
        &mut self,
        index: usize,
        view: DimensionView,
        auxiliary: Option<super::AuxiliaryView>,
        detached: Option<bool>,
    ) -> Result<(), String> {
        self.mutate_view(index, view, |target| {
            let new_detached = detached.unwrap_or(target.detached);
            if target.auxiliary == auxiliary && target.detached == new_detached {
                return Ok(false);
            }
            target.auxiliary = auxiliary;
            target.detached = new_detached;
            Ok(true)
        })
    }

    /// Update the local view parameters and optional `detached` flag on a view.
    pub fn set_view_local(
        &mut self,
        index: usize,
        view: DimensionView,
        local: Option<super::LocalView>,
        detached: Option<bool>,
    ) -> Result<(), String> {
        self.mutate_view(index, view, |target| {
            let new_detached = detached.unwrap_or(target.detached);
            if target.local == local && target.detached == new_detached {
                return Ok(false);
            }
            target.local = local;
            target.detached = new_detached;
            Ok(true)
        })
    }

    /// Update the detail view parameters and optional scale on a view.
    pub fn set_view_detail(
        &mut self,
        index: usize,
        view: DimensionView,
        detail: Option<super::DetailView>,
        scale: Option<f64>,
    ) -> Result<(), String> {
        if let Some(scale) = scale
            && (!scale.is_finite() || scale <= 0.0)
        {
            return Err("view scale must be positive and finite".into());
        }
        self.mutate_view(index, view, |target| {
            let new_scale = scale.unwrap_or(target.scale);
            if target.detail == detail && target.scale == new_scale {
                return Ok(false);
            }
            target.detail = detail;
            target.scale = new_scale;
            Ok(true)
        })
    }

    /// Remove a view, its linked descendants, and all dimensions attached to them.
    pub fn delete_view(&mut self, index: usize, view: DimensionView) -> Result<(), String> {
        let sheet = self.file.sheets.get(index).ok_or("unknown drawing sheet")?;
        let implicit_defaults = sheet.get("metadata").and_then(|metadata| metadata.get(VIEWS_KEY)).and_then(Value::as_array).is_none();
        let default_entries = || {
            let scale = sheet.get("scale").and_then(Value::as_f64).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0);
            vec![
                serde_json::json!({"direction": "front", "origin": [40.0, 120.0], "scale": scale}),
                serde_json::json!({"direction": "top", "parent": "front", "origin": [40.0, 40.0], "scale": scale}),
                serde_json::json!({"direction": "left", "parent": "front", "origin": [120.0, 120.0], "scale": scale}),
            ]
        };
        let entries_owned: Vec<Value> = if implicit_defaults {
            default_entries()
        } else {
            sheet.get("metadata").and_then(|metadata| metadata.get(VIEWS_KEY)).and_then(Value::as_array).ok_or("missing views")?.clone()
        };
        let mut views = Vec::with_capacity(entries_owned.len());
        for entry in &entries_owned {
            let mut value = entry.clone();
            if let Some(object) = value.as_object_mut() {
                object.remove("source");
            }
            views.push(serde::Deserialize::deserialize(&value).map_err(|e: serde_json::Error| e.to_string())?);
        }
        resolve_view_links(&mut views)?;
        let branch = super::deletion::view_branch(&views, view).ok_or("unknown view")?;
        let keys: BTreeSet<DimensionView> = branch.iter().map(DrawingView::key).collect();
        let keep: Vec<bool> = views.iter().map(|v| !keys.contains(&v.key())).collect();
        let target = self.sheets_mut().get_mut(index).ok_or("unknown drawing sheet")?;
        let metadata = target.entry("metadata").or_insert_with(|| Value::Object(serde_json::Map::new()));
        let metadata = metadata.as_object_mut().ok_or("invalid sheet metadata")?;
        let mut retained = Vec::with_capacity(entries_owned.len());
        for (idx, entry) in entries_owned.into_iter().enumerate() {
            if keep.get(idx).copied().unwrap_or(false) {
                retained.push(entry);
            }
        }
        // Keep an explicit empty array `[]` when the sheet had implicit default views (or a flat
        // pattern) so default orthogonal views do not reappear; remove the key on standalone empty
        // sheets so they remain valid empty sheets.
        let keep_empty = implicit_defaults || metadata.contains_key(FLAT_KEY);
        if retained.is_empty() && !keep_empty {
            metadata.remove(VIEWS_KEY);
        } else {
            metadata.insert(VIEWS_KEY.to_owned(), Value::Array(retained));
        }
        if let Some(dims) = metadata.get_mut(super::dimensions::METADATA_KEY).and_then(Value::as_array_mut) {
            dims.retain(|entry| match serde_json::from_value::<super::DrawingAnnotation>(entry.clone()) {
                Ok(ann) => !keys.contains(&ann.view()),
                Err(_) => true,
            });
            if dims.is_empty() {
                metadata.remove(super::dimensions::METADATA_KEY);
            }
        }
        Ok(())
    }

    /// Replace the complex section definition on a view (`None` clears it).
    pub fn set_view_complex_section(
        &mut self,
        index: usize,
        view: DimensionView,
        complex_section: Option<super::ComplexSection>,
    ) -> Result<(), String> {
        self.mutate_view(index, view, |target| {
            if target.complex_section == complex_section {
                return Ok(false);
            }
            target.complex_section = complex_section;
            Ok(true)
        })
    }

    /// Update the optional label note and label/arrow paper offsets on a view.
    pub fn set_view_callout(
        &mut self,
        index: usize,
        view: DimensionView,
        label_note: Option<String>,
        label_offset: Option<[f64; 2]>,
        arrow_offset: Option<[f64; 2]>,
    ) -> Result<(), String> {
        let label_note = label_note.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let normalize_offset =
            |off: Option<[f64; 2]>| off.filter(|o| o[0].is_finite() && o[1].is_finite() && (o[0].abs() > 1e-6 || o[1].abs() > 1e-6));
        let label_offset = normalize_offset(label_offset);
        let arrow_offset = normalize_offset(arrow_offset);
        self.mutate_view(index, view, |target| {
            if target.label_note == label_note && target.label_offset == label_offset && target.arrow_offset == arrow_offset {
                return Ok(false);
            }
            target.label_note = label_note;
            target.label_offset = label_offset;
            target.arrow_offset = arrow_offset;
            Ok(true)
        })
    }

    /// Every root view and its explicit source on every sheet, in sheet order and root key
    /// order. Lists the document without loading any model.
    pub fn root_sources(&self) -> Result<Vec<RootSource>, String> {
        let mut out = Vec::new();
        for (sheet, fields) in self.file.sheets.iter().enumerate() {
            let sheet_name = fields.get("name").and_then(Value::as_str).ok_or("missing sheet name")?.to_owned();
            let mut fields = fields.clone();
            for (view, source) in take_sources(&mut fields, &self.path)?.roots {
                out.push(RootSource { sheet, sheet_name: sheet_name.clone(), view, source });
            }
        }
        Ok(out)
    }

    /// Root view key and explicit source of `view`, following projection links without loading
    /// the model. Legacy drawings use the document-wide source instead.
    pub fn view_source_with_root(&self, sheet: usize, view: DimensionView) -> Result<Option<(DimensionView, ViewSource)>, String> {
        let mut fields = self.sheets().get(sheet).ok_or("unknown sheet")?.clone();
        let mut sources = take_sources(&mut fields, &self.path)?;
        if sources.roots.is_empty() {
            return Ok(None);
        }
        let root = sources.root(view);
        sources.roots.remove(&root).map(|source| Some((root, source))).ok_or_else(|| format!("unknown view {root:?}"))
    }

    /// Explicit view source, following projection links without loading the model.
    /// Legacy drawings use the document-wide source instead.
    pub fn view_source(&self, sheet: usize, view: DimensionView) -> Result<Option<ViewSource>, String> {
        Ok(self.view_source_with_root(sheet, view)?.map(|(_, source)| source))
    }

    /// Legacy document-wide source.
    pub fn source(&self) -> Option<&Path> {
        self.file.source.as_deref()
    }

    /// Every model file the drawing reads: the document-wide legacy source, each root view's
    /// source or a linked sketch view's model.
    pub fn source_paths(&self) -> Result<Vec<PathBuf>, String> {
        let mut paths = Vec::new();
        if let Some(source) = self.source() {
            paths.push(self.path.with_file_name(source));
        }
        for sheet in &self.file.sheets {
            let mut fields = sheet.clone();
            for source in take_sources(&mut fields, &self.path)?.roots.into_values() {
                paths.push(self.path.with_file_name(source.document));
            }
            for view in sheet_sketch_views(sheet)? {
                paths.push(self.path.with_file_name(view.document));
            }
            if let Some(flat) = sheet_flat(sheet)? {
                paths.push(self.path.with_file_name(flat.source.document));
            }
        }
        Ok(paths)
    }

    pub fn sheets(&self) -> &[Map<String, Value>] {
        &self.file.sheets
    }

    pub fn sheets_mut(&mut self) -> &mut [Map<String, Value>] {
        &mut self.file.sheets
    }

    /// Document-level local sketches by stable ID.
    pub fn local_sketches(&self) -> &BTreeMap<String, mcadr_sketch::Sketch> {
        &self.file.sketches
    }

    /// One local sketch by ID.
    pub fn local_sketch(&self, id: &str) -> Option<&mcadr_sketch::Sketch> {
        self.file.sketches.get(id)
    }

    /// Local sketch instances placed on sheet `index`.
    pub fn local_fragments(&self, index: usize) -> Result<Vec<LocalFragment>, String> {
        let sheet = self.file.sheets.get(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
        sheet_fragments(sheet)
    }

    /// Linked model sketch instances placed on sheet `index`.
    pub fn sketch_views(&self, index: usize) -> Result<Vec<SketchView>, String> {
        let sheet = self.file.sheets.get(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
        sheet_sketch_views(sheet)
    }

    /// Flat pattern (`Op::Unfold`) placed on sheet `index`, if any.
    pub fn sheet_flat(&self, index: usize) -> Result<Option<FlatView>, String> {
        let sheet = self.file.sheets.get(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
        sheet_flat(sheet)
    }

    /// Set or clear the flat pattern (`Op::Unfold`) placed on sheet `index`.
    pub fn set_sheet_flat(&mut self, index: usize, flat: Option<FlatView>) -> Result<(), String> {
        if let Some(ref flat) = flat {
            check_path(&self.path, &flat.source.document)?;
            flat.validate()?;
        }
        let target = self.file.sheets.get_mut(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
        set_sheet_flat(target, flat.as_ref())
    }

    /// The file this document was opened or will be saved to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The standard template of the sheet, including its accepted snapshot in metadata.
    pub fn sheet_standard(&self, index: usize) -> Result<StandardTemplate, String> {
        let sheet = self.file.sheets.get(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
        let standard = sheet.get("standard").and_then(Value::as_str).ok_or("expected sheet standard")?;
        let snapshot = sheet.get("metadata").and_then(|metadata| metadata.get(STANDARD_KEY));
        standard_template(self, standard, snapshot)
    }

    /// Formats of the sheet's accepted standard, longest first.
    pub fn sheet_formats(&self, index: usize) -> Result<Vec<String>, String> {
        Ok(self.sheet_standard(index)?.formats.into_keys().rev().collect())
    }

    /// The explicit sheet orientation or the accepted standard format's default.
    pub fn sheet_orientation(&self, index: usize) -> Result<Orientation, String> {
        let sheet = self.file.sheets.get(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
        if let Some(value) = sheet.get("orientation") {
            return serde_json::from_value::<Orientation>(value.clone()).map_err(|e| format!("invalid orientation: {e}"));
        }
        let format = sheet.get("format").and_then(Value::as_str).ok_or("expected sheet format")?;
        let template = self.sheet_standard(index)?;
        Ok(template.formats.get(format).map_or(Orientation::Portrait, |spec| spec.default_orientation))
    }

    fn validate(&self) -> Result<(), String> {
        if !matches!(self.file.format.as_str(), DRAWING_FORMAT | LEGACY_DRAWING_FORMAT) {
            return Err(format!("unsupported drawing format {}", self.file.format));
        }
        if let Some(source) = self.source() {
            check_path(&self.path, source)?;
        }
        if self.sheets().is_empty() {
            return Err("expected at least one drawing sheet".into());
        }
        let mut section_letters = BTreeSet::new();
        for (index, sheet) in self.sheets().iter().enumerate() {
            let Some(views) = sheet.get("metadata").and_then(|metadata| metadata.get(VIEWS_KEY)).and_then(Value::as_array) else { continue };
            let allowed = self.sheet_standard(index)?.section_mark.allowed_letters();
            for (position, view) in views.iter().enumerate() {
                let Some(section) = view.get("section").or_else(|| view.get("complex_section")).and_then(Value::as_object) else { continue };
                let Some(letter) = section.get("letter").filter(|value| !value.is_null()) else { continue };
                let Some(letter) = letter.as_str() else {
                    return Err(format!("sheets[{index}]: views[{position}]: section letter must be a string"));
                };
                if !valid_section_letter(letter, &allowed) {
                    return Err(format!("sheets[{index}]: views[{position}]: invalid section letter `{letter}`"));
                }
                if !section_letters.insert(letter.to_owned()) {
                    return Err(format!("sheets[{index}]: duplicate section letter `{letter}`"));
                }
            }
        }
        for (id, sketch) in &self.file.sketches {
            if id.trim().is_empty() {
                return Err("local sketch ID cannot be empty".into());
            }
            prepare_local_sketch(sketch).map_err(|error| format!("local sketch `{id}`: {error}"))?;
        }
        let mut local = Graph::default();
        for (index, sheet) in self.sheets().iter().enumerate() {
            if sheet.get("op").and_then(Value::as_str) != Some("drawing_sheet") {
                return Err(format!("sheets[{index}]: expected drawing_sheet"));
            }
            for (position, fragment) in sheet_fragments(sheet).map_err(|e| format!("sheets[{index}]: {e}"))?.into_iter().enumerate() {
                if !self.file.sketches.contains_key(&fragment.sketch) {
                    return Err(format!("sheets[{index}]: local fragment {position} references unknown sketch `{}`", fragment.sketch));
                }
                if !fragment.scale.is_finite() || fragment.scale <= 0.0 {
                    return Err(format!("sheets[{index}]: local fragment {position} needs a positive finite scale"));
                }
                if !fragment.origin.iter().all(|value| value.is_finite()) {
                    return Err(format!("sheets[{index}]: local fragment {position} needs finite origin coordinates"));
                }
            }
            for (position, view) in sheet_sketch_views(sheet).map_err(|e| format!("sheets[{index}]: {e}"))?.into_iter().enumerate() {
                check_path(&self.path, &view.document)
                    .and_then(|()| view.validate())
                    .map_err(|e| format!("sheets[{index}]: sketch view {position}: {e}"))?;
            }
            if let Some(flat) = sheet_flat(sheet).map_err(|e| format!("sheets[{index}]: {e}"))? {
                check_path(&self.path, &flat.source.document)
                    .and_then(|()| flat.validate())
                    .map_err(|e| format!("sheets[{index}]: flat view: {e}"))?;
            }
            let mut fields = sheet.clone();
            let bound = !take_sources(&mut fields, &self.path).map_err(|e| format!("sheets[{index}]: {e}"))?.roots.is_empty();
            if !bound
                && self.source().is_none()
                && fields.get("metadata").and_then(|m| m.get(VIEWS_KEY)).and_then(Value::as_array).is_some_and(|v| !v.is_empty())
            {
                return Err(format!("sheets[{index}]: missing view source"));
            }
            if bound && self.source().is_some() {
                return Err(format!("sheets[{index}]: conflicting document and view sources"));
            }
            if let Some(inputs) = fields.remove("inputs") {
                let names: Vec<String> = serde_json::from_value(inputs).map_err(|e| format!("sheets[{index}]: inputs: {e}"))?;
                match names.as_slice() {
                    [] => (),
                    [name] if local.find(name).is_some() || self.source().is_some() => (),
                    [previous, _] if local.find(previous).is_some() && self.source().is_some() => (),
                    _ => return Err(format!("sheets[{index}]: expected an earlier sheet or a model source")),
                }
            }
            add_feature(&mut local, fields).map_err(|e| format!("sheets[{index}]: {e}"))?;
        }
        Ok(())
    }

    /// Assign a deterministic free letter to every section view missing one (legacy files).
    /// Explicit letters are kept and must already be valid and unique across the document.
    pub fn materialize_section_letters(&mut self) -> Result<(), String> {
        let allowed_per_sheet: Vec<Option<Vec<char>>> = (0..self.file.sheets.len())
            .map(|index| {
                let has_views =
                    self.file.sheets[index].get("metadata").and_then(|metadata| metadata.get(VIEWS_KEY)).and_then(Value::as_array).is_some();
                if !has_views {
                    return Ok(None);
                }
                Ok(Some(self.sheet_standard(index)?.section_mark.allowed_letters()))
            })
            .collect::<Result<_, String>>()?;
        let mut used = BTreeSet::new();
        for (index, sheet) in self.file.sheets.iter().enumerate() {
            let Some(views) = sheet.get("metadata").and_then(|metadata| metadata.get(VIEWS_KEY)).and_then(Value::as_array) else { continue };
            let allowed = allowed_per_sheet[index].as_deref().ok_or("missing views")?;
            for (position, view) in views.iter().enumerate() {
                let Some(section) = view.get("section").or_else(|| view.get("complex_section")).and_then(Value::as_object) else { continue };
                let Some(letter) = section.get("letter").filter(|value| !value.is_null()) else { continue };
                let Some(letter) = letter.as_str() else {
                    return Err(format!("sheets[{index}]: views[{position}]: section letter must be a string"));
                };
                if !valid_section_letter(letter, allowed) {
                    return Err(format!("sheets[{index}]: views[{position}]: invalid section letter `{letter}`"));
                }
                if !used.insert(letter.to_owned()) {
                    return Err(format!("sheets[{index}]: duplicate section letter `{letter}`"));
                }
            }
        }
        for (index, sheet) in self.file.sheets.iter_mut().enumerate() {
            let allowed = allowed_per_sheet[index].as_deref();
            let Some(views) = sheet.get_mut("metadata").and_then(|metadata| metadata.get_mut(VIEWS_KEY)).and_then(Value::as_array_mut) else {
                continue;
            };
            let allowed = allowed.ok_or("missing views")?;
            for (position, view) in views.iter_mut().enumerate() {
                let Some(section) = view
                    .as_object_mut()
                    .and_then(|object| if object.contains_key("section") { object.get_mut("section") } else { object.get_mut("complex_section") })
                    .and_then(Value::as_object_mut)
                else {
                    continue;
                };
                match section.get("letter").filter(|value| !value.is_null()) {
                    Some(Value::String(_)) => {}
                    Some(_) => return Err(format!("sheets[{index}]: views[{position}]: section letter must be a string")),
                    None => {
                        let letter = next_free_section_letter(&used, allowed).ok_or("section letters exhausted")?;
                        used.insert(letter.clone());
                        section.insert("letter".into(), Value::String(letter));
                    }
                }
            }
        }
        Ok(())
    }

    /// Explicit view/section letters used across all sheets of the document.
    pub fn used_section_letters(&self) -> Result<BTreeSet<String>, String> {
        let mut used = BTreeSet::new();
        for (index, sheet) in self.file.sheets.iter().enumerate() {
            let Some(views) = sheet.get("metadata").and_then(|metadata| metadata.get(VIEWS_KEY)).and_then(Value::as_array) else { continue };
            let allowed = self.sheet_standard(index)?.section_mark.allowed_letters();
            for (position, view) in views.iter().enumerate() {
                for field in ["section", "complex_section", "auxiliary", "local", "detail"] {
                    let Some(obj) = view.get(field).and_then(Value::as_object) else { continue };
                    let Some(letter) = obj.get("letter").filter(|value| !value.is_null()) else { continue };
                    let Some(letter) = letter.as_str() else {
                        return Err(format!("sheets[{index}]: views[{position}]: section letter must be a string"));
                    };
                    if matches!(field, "section" | "complex_section") && !valid_section_letter(letter, &allowed) {
                        return Err(format!("sheets[{index}]: views[{position}]: invalid section letter `{letter}`"));
                    }
                    if valid_section_letter(letter, &allowed) {
                        used.insert(letter.to_owned());
                    }
                }
            }
        }
        Ok(used)
    }

    /// First free section letter for the sheet's standard, accounting for every explicit letter
    /// across the document.
    pub fn next_section_letter(&self, index: usize) -> Result<String, String> {
        let allowed = self.sheet_standard(index)?.section_mark.allowed_letters();
        next_free_section_letter(&self.used_section_letters()?, &allowed).ok_or_else(|| "section letters exhausted".into())
    }

    /// Rename a section view's designation letter after checking its format and uniqueness across
    /// the whole document. Repeating the same letter for the same view is a no-op.
    pub fn rename_section(&mut self, index: usize, view: DimensionView, letter: &str) -> Result<(), String> {
        let allowed = self.sheet_standard(index)?.section_mark.allowed_letters();
        if !valid_section_letter(letter, &allowed) {
            return Err(format!("invalid section letter `{letter}`"));
        }
        let sheet = self.file.sheets.get(index).ok_or("unknown drawing sheet")?;
        let entries = sheet.get("metadata").and_then(|metadata| metadata.get(VIEWS_KEY)).and_then(Value::as_array).ok_or("missing views")?;
        let mut views = Vec::with_capacity(entries.len());
        for entry in entries {
            let mut value = entry.clone();
            if let Some(object) = value.as_object_mut() {
                object.remove("source");
            }
            views.push(serde::Deserialize::deserialize(&value).map_err(|e: serde_json::Error| e.to_string())?);
        }
        resolve_view_links(&mut views)?;
        let position = views.iter().position(|candidate| candidate.key() == view).ok_or("unknown view")?;
        if views[position].section.is_none() {
            return Err("view is not a section contour".into());
        }
        let existing = views[position].section.as_ref().and_then(|section| section.letter.clone());
        if existing.as_deref() == Some(letter) {
            return Ok(());
        }
        for (sheet_index, other_sheet) in self.file.sheets.iter().enumerate() {
            let Some(other_views) = other_sheet.get("metadata").and_then(|metadata| metadata.get(VIEWS_KEY)).and_then(Value::as_array) else {
                continue;
            };
            for (other_position, other) in other_views.iter().enumerate() {
                if sheet_index == index && other_position == position {
                    continue;
                }
                if other.get("section").and_then(Value::as_object).and_then(|section| section.get("letter")).and_then(Value::as_str) == Some(letter) {
                    return Err(format!("section letter `{letter}` is already used"));
                }
            }
        }
        views[position].section.as_mut().ok_or("view is not a section contour")?.letter = Some(letter.to_owned());
        let target = self.sheets_mut().get_mut(index).ok_or("unknown drawing sheet")?;
        let entries =
            target.get_mut("metadata").and_then(|metadata| metadata.get_mut(VIEWS_KEY)).and_then(Value::as_array_mut).ok_or("missing views")?;
        let source = entries[position].as_object_mut().and_then(|object| object.remove("source"));
        entries[position] = serde_json::to_value(&views[position]).map_err(|e| e.to_string())?;
        if let Some(source) = source {
            entries[position]["source"] = source;
        }
        Ok(())
    }

    fn rebase_sources(&mut self, new_path: &Path) -> Result<(), String> {
        let old_dir = absolute_path(self.path.parent().unwrap_or(Path::new("")))?;
        let new_dir = absolute_path(new_path.parent().unwrap_or(Path::new("")))?;
        if old_dir == new_dir {
            return Ok(());
        }
        let old_path = self.path.clone();
        let rebase = |relative: &Path| -> Result<PathBuf, String> {
            check_path(&old_path, relative)?;
            let target = old_path.with_file_name(relative);
            let rebased = relative_path(new_path, &target)?;
            check_path(new_path, &rebased)?;
            Ok(rebased)
        };
        if let Some(source) = self.file.source.take() {
            self.file.source = Some(rebase(&source)?);
        }
        for sheet in &mut self.file.sheets {
            let Some(metadata) = sheet.get_mut("metadata").and_then(Value::as_object_mut) else { continue };
            if let Some(views) = metadata.get_mut(VIEWS_KEY).and_then(Value::as_array_mut) {
                for item in views {
                    if let Some(document) = item.get_mut("source").and_then(Value::as_object_mut).and_then(|source| source.get_mut("document")) {
                        let current = document.as_str().ok_or("expected string view source document")?;
                        let rebased = rebase(Path::new(current))?;
                        *document = serde_json::to_value(rebased).map_err(|e| e.to_string())?;
                    }
                }
            }
            if let Some(sketches) = metadata.get_mut(SKETCH_VIEWS_KEY).and_then(Value::as_array_mut) {
                for item in sketches {
                    if let Some(document) = item.get_mut("document") {
                        let current = document.as_str().ok_or("expected string linked sketch source document")?;
                        let rebased = rebase(Path::new(current))?;
                        *document = serde_json::to_value(rebased).map_err(|e| e.to_string())?;
                    }
                }
            }
            if let Some(document) = metadata
                .get_mut(FLAT_KEY)
                .and_then(Value::as_object_mut)
                .and_then(|flat| flat.get_mut("source"))
                .and_then(Value::as_object_mut)
                .and_then(|source| source.get_mut("document"))
            {
                let current = document.as_str().ok_or("expected string flat view source document")?;
                let rebased = rebase(Path::new(current))?;
                *document = serde_json::to_value(rebased).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// Validate edits before replacing the drawing. Never serialize the PDF graph.
    pub fn save(&self) -> Result<(), String> {
        let mut materialized = self.clone();
        materialized.materialize_section_letters()?;
        materialized.validate()?;
        let mut bytes = serde_json::to_vec_pretty(&materialized.file).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        write_file_atomic(&self.path, &bytes)
    }

    /// Save the drawing to `new_path`, rebasing relative source paths when moving to a
    /// different directory. Leaves `self` unchanged if validation or writing fails.
    pub fn save_as(&mut self, new_path: &Path) -> Result<(), String> {
        let mut candidate = self.clone();
        candidate.rebase_sources(new_path)?;
        candidate.path = new_path.to_path_buf();
        candidate.materialize_section_letters()?;
        candidate.save()?;
        *self = candidate;
        Ok(())
    }

    /// Resolve only models. A drawing cannot be another drawing's source.
    pub fn pdf_graph(&self, level: Option<&str>) -> Result<Graph, String> {
        self.validate()?;
        self.resolve(level, &|_| None)
    }

    fn resolve(&self, level: Option<&str>, lookup: &Lookup<'_>) -> Result<Graph, String> {
        let mut sheets = self.file.sheets.clone();
        let mut selected = self.source().map(|p| (p.to_owned(), level.map(str::to_owned)));
        let mut outputs = BTreeMap::new();
        for (index, sheet) in sheets.iter_mut().enumerate() {
            for (view, source) in take_sources(sheet, &self.path)?.roots {
                source.check_pdf(level).map_err(|e| format!("sheets[{index}] {view:?}: {e}"))?;
                let key = (source.document, source.level);
                if selected.as_ref().is_some_and(|s| s != &key) || outputs.insert(index, source.output).is_some_and(|id| id != source.output) {
                    return Err(format!("sheets[{index}] {view:?}: multiple sources require write_pdf_files"));
                }
                selected = Some(key);
            }
            if let Some(flat) = sheet_flat(sheet).map_err(|e| format!("sheets[{index}]: {e}"))? {
                flat.source.check_pdf(level).map_err(|e| format!("sheets[{index}] flat: {e}"))?;
                let key = (flat.source.document, flat.source.level);
                if selected.as_ref().is_some_and(|s| s != &key) || outputs.contains_key(&index) {
                    return Err(format!("sheets[{index}] flat: multiple sources require write_pdf_files"));
                }
                selected = Some(key);
                outputs.insert(index, flat.source.output);
            }
        }
        let graph = if let Some((source, level)) = selected {
            let path = self.path.with_file_name(source);
            model_graph(&path, level.as_deref(), lookup)?
        } else {
            Graph::default()
        };
        attach_sheets(graph, sheets, outputs)
    }
}

/// Explicitly move embedded model drawing sheets to a new pair beside the source: `model` is a
/// copy without `drawing_sheet` features and `drawing` is a standalone drawing whose `source` is
/// the relative path to that copy. The source stays unchanged; existing outputs are never
/// overwritten; a failure leaves neither output behind.
pub fn extract_embedded_drawing(source: &Path, model: &Path, drawing: &Path) -> Result<ExtractedDrawing, String> {
    let source_abs = absolute_path(source)?;
    let model_abs = absolute_path(model)?;
    let drawing_abs = absolute_path(drawing)?;
    if model_abs == source_abs {
        return Err(format!("{}: model output would overwrite the source; choose another path", model.display()));
    }
    if drawing_abs == source_abs {
        return Err(format!("{}: drawing output would overwrite the source; choose another path", drawing.display()));
    }
    if model_abs == drawing_abs {
        return Err(format!("{}: model and drawing outputs are the same file", model.display()));
    }
    if model.exists() {
        return Err(format!("{}: already exists, refusing to overwrite", model.display()));
    }
    if drawing.exists() {
        return Err(format!("{}: already exists, refusing to overwrite", drawing.display()));
    }
    let text = read(source)?;
    let mut tree: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", source.display()))?;
    let format = tree.get("format").and_then(Value::as_str).ok_or_else(|| format!("{}: expected a model file", source.display()))?;
    if matches!(format, DRAWING_FORMAT | LEGACY_DRAWING_FORMAT) {
        return Err(format!("{}: expected a model with embedded sheets, found a standalone drawing", source.display()));
    }
    if !crate::is_supported_format(format) {
        return Err(format!("{}: unsupported model format `{format}`", source.display()));
    }
    crate::parse_doc(&text).map_err(|e| format!("{}: {e}", source.display()))?;
    let object = tree.as_object_mut().ok_or_else(|| format!("{}: expected a model object", source.display()))?;
    let features =
        object.get_mut("features").and_then(Value::as_array_mut).ok_or_else(|| format!("{}: expected a model features array", source.display()))?;
    let mut sheets = Vec::new();
    let mut sheet_names = BTreeSet::new();
    let mut kept = Vec::with_capacity(features.len());
    for feature in std::mem::take(features) {
        if feature.get("op").and_then(Value::as_str) == Some("drawing_sheet") {
            let sheet = feature.as_object().ok_or_else(|| format!("{}: drawing sheet must be an object", source.display()))?.clone();
            let name =
                sheet.get("name").and_then(Value::as_str).ok_or_else(|| format!("{}: embedded drawing sheet has no name", source.display()))?;
            sheet_names.insert(name.to_owned());
            sheets.push(sheet);
        } else {
            kept.push(feature);
        }
    }
    *features = kept;
    if sheets.is_empty() {
        return Err(format!("{}: no embedded drawing sheets", source.display()));
    }
    if let Some(levels) = object.get("levels").and_then(Value::as_object) {
        for (level_name, level) in levels {
            let changes_sheet = level.get("features").and_then(Value::as_array).is_some_and(|features| {
                features.iter().any(|feature| {
                    feature.get("op").and_then(Value::as_str) == Some("drawing_sheet")
                        || feature.get("name").and_then(Value::as_str).is_some_and(|name| sheet_names.contains(name))
                })
            });
            if changes_sheet {
                return Err(format!(
                    "{}: level `{level_name}` changes an embedded drawing sheet; extracting sheets from levels is unsupported",
                    source.display()
                ));
            }
        }
    }
    let mut model_text = serde_json::to_string_pretty(&tree).map_err(|e| e.to_string())?;
    model_text.push('\n');
    let copy = crate::parse_doc(&model_text).map_err(|e| format!("{}: {e}", model.display()))?;
    let source_path = relative_path(drawing, model)?;
    check_path(drawing, &source_path)?;
    let file = DrawingFile {
        format: DRAWING_FORMAT.into(),
        source: Some(source_path),
        title_block_source: None,
        properties: BTreeMap::new(),
        sketches: BTreeMap::new(),
        sheets,
    };
    let doc = DrawingDocument::new(drawing, file)?;
    let lookup = |path: &Path| absolute_path(path).ok().filter(|path| path == &model_abs).map(|_| &copy);
    doc.resolve(None, &lookup).map_err(|e| format!("{}: {e}", drawing.display()))?;
    let mut drawing_bytes = serde_json::to_vec_pretty(&doc.file).map_err(|e| e.to_string())?;
    drawing_bytes.push(b'\n');
    write_new_file(model, model_text.as_bytes())?;
    if let Err(error) = write_new_file(drawing, &drawing_bytes) {
        let _ = fs::remove_file(model);
        return Err(error);
    }
    Ok(ExtractedDrawing { model: model.to_path_buf(), drawing: drawing.to_path_buf(), sheets: doc.file.sheets.len() })
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            format!("{}: already exists, refusing to overwrite", path.display())
        } else {
            format!("{}: {error}", path.display())
        }
    })?;
    let written = file.write_all(bytes);
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(path);
        return Err(format!("{}: {error}", path.display()));
    }
    Ok(())
}

/// Editable standalone drawing with undo, redo and a saved snapshot.
#[derive(Debug)]
pub struct DrawingSession {
    doc: DrawingDocument,
    saved: DrawingFile,
    undo: Vec<DrawingDocument>,
    redo: Vec<DrawingDocument>,
}

fn standard_template(doc: &DrawingDocument, standard: &str, snapshot: Option<&Value>) -> Result<StandardTemplate, String> {
    match snapshot {
        Some(snapshot) => resolve_standard(snapshot),
        None => load_standard(standard, crate::workspace::project_root(&doc.path).as_deref()),
    }
}

fn next_sheet_name(doc: &DrawingDocument) -> String {
    let taken: BTreeSet<String> = doc
        .file
        .sheets
        .iter()
        .flat_map(|sheet| {
            let name = sheet.get("name").and_then(Value::as_str).map(str::to_owned);
            let title = sheet.get("title").and_then(Value::as_str).map(|title| title.trim().to_owned()).filter(|title| !title.is_empty());
            name.into_iter().chain(title)
        })
        .collect();
    if !taken.contains("sheet") {
        return "sheet".into();
    }
    let mut number = 2_u64;
    loop {
        let candidate = format!("sheet{number}");
        if !taken.contains(&candidate) {
            return candidate;
        }
        number += 1;
    }
}

impl DrawingSession {
    pub fn open(path: &Path) -> Result<Self, String> {
        Ok(Self::new(DrawingDocument::open(path)?))
    }

    pub fn new_empty(path: &Path) -> Result<Self, String> {
        Ok(Self::new(DrawingDocument::new_empty(path)?))
    }

    pub fn new_from_model(path: &Path, model: &Path) -> Result<Self, String> {
        Ok(Self::new(DrawingDocument::new_from_model(path, model)?))
    }

    /// A scratch session on a copy of `doc`, with its own empty history.
    pub fn from_document(doc: DrawingDocument) -> Result<Self, String> {
        doc.validate()?;
        Ok(Self::new(doc))
    }

    /// A scratch session that starts with a new empty local sketch `id`; dismissing the scratch
    /// session leaves the main drawing completely unchanged.
    pub fn begin_local_sketch(mut doc: DrawingDocument, id: &str) -> Result<Self, String> {
        if id.trim().is_empty() {
            return Err("local sketch ID cannot be empty".into());
        }
        if doc.file.sketches.contains_key(id) {
            return Err(format!("local sketch `{id}` already exists"));
        }
        doc.validate()?;
        doc.file.sketches.insert(id.into(), mcadr_sketch::Sketch::default());
        doc.validate()?;
        Ok(Self::new(doc))
    }

    fn new(doc: DrawingDocument) -> Self {
        let saved = doc.file.clone();
        Self { doc, saved, undo: Vec::new(), redo: Vec::new() }
    }

    pub fn doc(&self) -> &DrawingDocument {
        &self.doc
    }

    pub fn is_modified(&self) -> bool {
        self.doc.file != self.saved
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> Result<(), String> {
        let previous = self.undo.pop().ok_or("nothing to undo")?;
        let current = std::mem::replace(&mut self.doc, previous);
        self.redo.push(current);
        Ok(())
    }

    pub fn redo(&mut self) -> Result<(), String> {
        let next = self.redo.pop().ok_or("nothing to redo")?;
        let current = std::mem::replace(&mut self.doc, next);
        self.undo.push(current);
        Ok(())
    }

    /// Apply a change to a copy; only a changed, validated document becomes a history step.
    /// Legacy sections without a letter are materialized on the first successful edit.
    pub fn edit<R>(&mut self, edit: impl FnOnce(&mut DrawingDocument) -> Result<R, String>) -> Result<R, String> {
        let mut candidate = self.doc.clone();
        candidate.materialize_section_letters()?;
        let result = edit(&mut candidate)?;
        candidate.materialize_section_letters()?;
        candidate.validate()?;
        if candidate.file == self.doc.file {
            return Ok(result);
        }
        let previous = std::mem::replace(&mut self.doc, candidate);
        self.undo.push(previous);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
        Ok(result)
    }

    pub fn save(&mut self) -> Result<(), String> {
        let mut candidate = self.doc.clone();
        candidate.materialize_section_letters()?;
        candidate.save()?;
        self.doc = candidate;
        self.saved = self.doc.file.clone();
        Ok(())
    }

    pub fn save_as(&mut self, new_path: &Path) -> Result<(), String> {
        let mut candidate = self.doc.clone();
        candidate.save_as(new_path)?;
        self.doc = candidate;
        self.saved = self.doc.file.clone();
        Ok(())
    }

    pub fn add_view(&mut self, index: usize, view: DrawingView, source: Option<&ViewSource>) -> Result<(), String> {
        self.edit(|doc| doc.append_view(index, view, source))
    }

    /// Render a candidate section edit and verify its layout, support and fit before keeping it.
    fn check_section_view(
        doc: &DrawingDocument,
        index: usize,
        key: DimensionView,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<(), String> {
        let result = preview.render_with(doc, lookup)?;
        let name = doc.sheets().get(index).ok_or("unknown drawing sheet")?["name"].as_str().ok_or("missing sheet name")?.to_owned();
        if let Some(reason) = result.unavailable.get(&(name.clone(), key)) {
            return Err(reason.clone());
        }
        let page = result.pages.iter().find(|page| page.name == name).ok_or("missing drawing page")?;
        let placed = page.views.iter().find(|v| v.key() == key).ok_or("missing placed view")?;
        if let Some(reason) = page.lost_supports.get(&key) {
            return Err(format!("section contours lost support: {reason:?}"));
        }
        if !page.view_fits_placement(placed) {
            return Err("section contours do not fit on the sheet or overlap another view".into());
        }
        Ok(())
    }

    /// Add a section contour view only after its layout and fit checks succeed. A missing letter
    /// is assigned the first free one; an explicit invalid or duplicate letter is an error.
    pub fn add_section_view(&mut self, index: usize, mut view: DrawingView, preview: &mut DrawingPreview, lookup: &Lookup<'_>) -> Result<(), String> {
        self.edit(|doc| {
            let key = view.key();
            let allowed = doc.sheet_standard(index)?.section_mark.allowed_letters();
            let used = doc.used_section_letters()?;
            let section = view.section.as_mut().ok_or("view is not a section contour")?;
            match &section.letter {
                Some(letter) => {
                    if !valid_section_letter(letter, &allowed) {
                        return Err(format!("invalid section letter `{letter}`"));
                    }
                    if used.contains(letter) {
                        return Err(format!("section letter `{letter}` is already used"));
                    }
                }
                None => {
                    section.letter = Some(next_free_section_letter(&used, &allowed).ok_or("section letters exhausted")?);
                }
            }
            doc.append_view(index, view, None)?;
            Self::check_section_view(doc, index, key, preview, lookup)
        })
    }

    pub fn orient_view(
        &mut self,
        index: usize,
        view: DimensionView,
        direction: ProjectionDirection,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<(), String> {
        self.edit(|doc| {
            let branch = doc.orient_view(index, view, direction)?;
            let result = preview.render_with(doc, lookup)?;
            let name = doc.sheets()[index]["name"].as_str().ok_or("missing sheet name")?;
            if let Some(reason) = result.unavailable.get(&(name.to_string(), view)) {
                return Err(reason.clone());
            }
            let page = result.pages.iter().find(|p| p.name == name).ok_or("missing drawing page")?;
            for v in page.views.iter().filter(|v| branch.contains(&v.key())) {
                if let Some(reason) = page.lost_supports.get(&v.key()) {
                    return Err(format!("reoriented view lost its support: {reason:?}"));
                }
                if !page.view_fits_placement(v) {
                    return Err("reoriented view does not fit on the sheet or overlaps another view".into());
                }
            }
            Ok(())
        })
    }

    /// Change a section contour's viewing side or offset only after it lays out and fits.
    pub fn update_section(
        &mut self,
        index: usize,
        view: DimensionView,
        direction: ProjectionDirection,
        section: SectionView,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<(), String> {
        self.edit(|doc| {
            doc.update_section_view(index, view, direction, section)?;
            Self::check_section_view(doc, index, view, preview, lookup)
        })
    }

    /// Rename a section designation letter as one undoable edit after layout/fit verification.
    pub fn rename_section(
        &mut self,
        index: usize,
        view: DimensionView,
        letter: &str,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<(), String> {
        self.edit(|doc| {
            doc.rename_section(index, view, letter)?;
            Self::check_section_view(doc, index, view, preview, lookup)
        })
    }

    /// Replace the long-part breaks on a view as one undoable edit (empty clears breaks).
    pub fn set_view_breaks(&mut self, index: usize, view: DimensionView, breaks: Vec<super::PartBreak>) -> Result<(), String> {
        self.edit(|doc| doc.set_view_breaks(index, view, breaks))
    }

    /// Replace the partial-view crop break on a view as one undoable edit.
    pub fn set_view_crop(&mut self, index: usize, view: DimensionView, crop: Option<super::ViewBreak>) -> Result<(), String> {
        self.edit(|doc| doc.set_view_crop(index, view, crop))
    }

    /// Replace the local sections on a view as one undoable edit.
    pub fn set_view_local_sections(&mut self, index: usize, view: DimensionView, local_sections: Vec<super::LocalSection>) -> Result<(), String> {
        self.edit(|doc| doc.set_view_local_sections(index, view, local_sections))
    }

    /// Update the auxiliary view parameters and optional `detached` flag as one undoable edit.
    pub fn set_view_auxiliary(
        &mut self,
        index: usize,
        view: DimensionView,
        auxiliary: Option<super::AuxiliaryView>,
        detached: Option<bool>,
    ) -> Result<(), String> {
        self.edit(|doc| doc.set_view_auxiliary(index, view, auxiliary, detached))
    }

    /// Update the local view parameters and optional `detached` flag as one undoable edit.
    pub fn set_view_local(
        &mut self,
        index: usize,
        view: DimensionView,
        local: Option<super::LocalView>,
        detached: Option<bool>,
    ) -> Result<(), String> {
        self.edit(|doc| doc.set_view_local(index, view, local, detached))
    }

    /// Update the detail view parameters and optional scale as one undoable edit.
    pub fn set_view_detail(
        &mut self,
        index: usize,
        view: DimensionView,
        detail: Option<super::DetailView>,
        scale: Option<f64>,
    ) -> Result<(), String> {
        self.edit(|doc| doc.set_view_detail(index, view, detail, scale))
    }

    /// Replace the complex section definition on a view as one undoable edit.
    pub fn set_view_complex_section(
        &mut self,
        index: usize,
        view: DimensionView,
        complex_section: Option<super::ComplexSection>,
    ) -> Result<(), String> {
        self.edit(|doc| doc.set_view_complex_section(index, view, complex_section))
    }

    /// Update the optional label note and label/arrow paper offsets as one undoable edit.
    pub fn set_view_callout(
        &mut self,
        index: usize,
        view: DimensionView,
        label_note: Option<String>,
        label_offset: Option<[f64; 2]>,
        arrow_offset: Option<[f64; 2]>,
    ) -> Result<(), String> {
        self.edit(|doc| doc.set_view_callout(index, view, label_note, label_offset, arrow_offset))
    }

    /// Delete a view, its linked descendants, and their dimensions as one undoable edit.
    pub fn delete_view(&mut self, index: usize, view: DimensionView) -> Result<(), String> {
        self.edit(|doc| doc.delete_view(index, view))
    }

    pub fn add_sheet(&mut self, standard: &str, format: &str) -> Result<usize, String> {
        self.edit(|doc| {
            let template = standard_template(doc, standard, None)?;
            if !template.formats.contains_key(format) {
                return Err(format!("`{format}` is not a format of standard `{}`", template.name));
            }
            let name = next_sheet_name(doc);
            let index = doc.file.sheets.len();
            doc.file.sheets.push(sheet_fields(&name, standard, format));
            Ok(index)
        })
    }

    pub fn remove_sheet(&mut self, index: usize) -> Result<(), String> {
        self.edit(|doc| {
            if index >= doc.file.sheets.len() {
                return Err(format!("unknown drawing sheet {index}"));
            }
            if doc.file.sheets.len() == 1 {
                return Err("cannot remove the last drawing sheet".into());
            }
            doc.file.sheets.remove(index);
            Ok(())
        })
    }

    pub fn rename_sheet(&mut self, index: usize, name: &str) -> Result<(), String> {
        self.edit(|doc| {
            let old = doc
                .file
                .sheets
                .get(index)
                .ok_or_else(|| format!("unknown drawing sheet {index}"))?
                .get("name")
                .and_then(Value::as_str)
                .ok_or("expected sheet name")?
                .to_owned();
            if name.trim().is_empty() {
                return Err("sheet name cannot be empty".into());
            }
            if old == name {
                return Ok(());
            }
            for (other_index, other) in doc.file.sheets.iter().enumerate() {
                if other_index == index {
                    continue;
                }
                let same_name = other.get("name").and_then(Value::as_str) == Some(name);
                let same_title = other.get("title").and_then(Value::as_str).is_some_and(|title| title.trim() == name);
                if same_name || same_title {
                    return Err(format!("sheet `{name}` already exists"));
                }
            }
            doc.file.sheets[index].insert("name".into(), Value::String(name.into()));
            for sheet in &mut doc.file.sheets {
                let Some(inputs) = sheet.get_mut("inputs").and_then(Value::as_array_mut) else { continue };
                for input in inputs {
                    if input.as_str() == Some(&old) {
                        *input = Value::String(name.into());
                    }
                }
            }
            Ok(())
        })
    }

    pub fn update_sheet_format(&mut self, index: usize, format: &str, orientation: Option<&str>) -> Result<(), String> {
        self.edit(|doc| {
            let template = doc.sheet_standard(index)?;
            let orientation = orientation
                .map(|value| {
                    serde_json::from_value::<DrawingOrientation>(Value::String(value.into())).map_err(|e| format!("invalid orientation: {e}"))
                })
                .transpose()?;
            if !template.formats.contains_key(format) {
                return Err(format!("`{format}` is not a format of standard `{}`", template.name));
            }
            let sheet = doc.file.sheets.get_mut(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
            sheet.insert("format".into(), Value::String(format.into()));
            if let Some(orientation) = orientation {
                sheet.insert("orientation".into(), serde_json::to_value(orientation).map_err(|e| e.to_string())?);
            }
            Ok(())
        })
    }

    pub fn update_sheet_standard(&mut self, index: usize, standard: &str) -> Result<(), String> {
        self.edit(|doc| {
            let format = doc
                .file
                .sheets
                .get(index)
                .ok_or_else(|| format!("unknown drawing sheet {index}"))?
                .get("format")
                .and_then(Value::as_str)
                .ok_or("expected sheet format")?
                .to_owned();
            let template = load_standard(standard, crate::workspace::project_root(&doc.path).as_deref())?;
            if !template.formats.contains_key(&format) {
                return Err(format!("`{format}` is not a format of standard `{}`", template.name));
            }
            let sheet = doc.file.sheets.get_mut(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
            sheet.insert("standard".into(), Value::String(standard.into()));
            if let Some(metadata) = sheet.get_mut("metadata").and_then(Value::as_object_mut)
                && metadata.contains_key(STANDARD_KEY)
            {
                metadata.insert(STANDARD_KEY.into(), serde_json::to_value(&template).map_err(|e| e.to_string())?);
            }
            Ok(())
        })
    }

    /// Transfer one local sketch by stable ID into this document as one history step, leaving
    /// the rest of the document (path, sheets, other sketches and fragments) untouched.
    pub fn replace_local_sketch(&mut self, id: &str, sketch: mcadr_sketch::Sketch) -> Result<(), String> {
        if id.trim().is_empty() {
            return Err("local sketch ID cannot be empty".into());
        }
        self.edit(|target| {
            target.file.sketches.insert(id.into(), sketch);
            Ok(())
        })
    }

    /// Add a named empty local sketch, or one with the given content.
    pub fn add_local_sketch(&mut self, id: &str, sketch: mcadr_sketch::Sketch) -> Result<(), String> {
        if id.trim().is_empty() {
            return Err("local sketch ID cannot be empty".into());
        }
        self.edit(|doc| {
            if doc.file.sketches.contains_key(id) {
                return Err(format!("local sketch `{id}` already exists"));
            }
            doc.file.sketches.insert(id.into(), sketch);
            Ok(())
        })
    }

    /// Create an empty local sketch with a fresh stable ID.
    pub fn create_local_sketch(&mut self) -> Result<String, String> {
        self.edit(|doc| {
            let id = (1..).map(|k| format!("fragment{k}")).find(|id| !doc.file.sketches.contains_key(id)).ok_or("no free local sketch ID")?;
            doc.file.sketches.insert(id.clone(), mcadr_sketch::Sketch::default());
            Ok(id)
        })
    }

    /// Apply an `edit_sketch` patch to local sketch `id` as one history step.
    pub fn edit_local_sketch(&mut self, id: &str, params: &Map<String, Value>) -> Result<(), String> {
        self.edit(|doc| {
            let sketch = doc.file.sketches.get(id).ok_or_else(|| format!("unknown local sketch `{id}`"))?.clone();
            let mut fields = Map::new();
            fields.insert("sketch".into(), serde_json::to_value(&sketch).map_err(|e| e.to_string())?);
            patch_sketch(&mut fields, params)?;
            let sketch: mcadr_sketch::Sketch =
                serde_json::from_value(fields.remove("sketch").unwrap_or(Value::Null)).map_err(|e| format!("local sketch `{id}`: {e}"))?;
            doc.file.sketches.insert(id.into(), sketch);
            Ok(())
        })
    }

    /// Place a local sketch instance on sheet `sheet` at sheet `origin` and `scale`.
    pub fn place_local_fragment(&mut self, sheet: usize, sketch: &str, origin: [f64; 2], scale: f64) -> Result<usize, String> {
        self.edit(|doc| {
            if !doc.file.sketches.contains_key(sketch) {
                return Err(format!("unknown local sketch `{sketch}`"));
            }
            if !scale.is_finite() || scale <= 0.0 {
                return Err("local fragment scale must be positive and finite".into());
            }
            if !origin.iter().all(|value| value.is_finite()) {
                return Err("local fragment origin must be finite".into());
            }
            let target = doc.file.sheets.get_mut(sheet).ok_or_else(|| format!("unknown drawing sheet {sheet}"))?;
            let mut fragments = sheet_fragments(target)?;
            fragments.push(LocalFragment { sketch: sketch.into(), origin, scale });
            let index = fragments.len() - 1;
            set_sheet_items(target, FRAGMENTS_KEY, &fragments)?;
            Ok(index)
        })
    }

    /// Move or rescale one placed local fragment as one history step.
    pub fn update_local_fragment(&mut self, sheet: usize, index: usize, origin: Option<[f64; 2]>, scale: Option<f64>) -> Result<(), String> {
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet).ok_or_else(|| format!("unknown drawing sheet {sheet}"))?;
            let mut fragments = sheet_fragments(target)?;
            let fragment = fragments.get_mut(index).ok_or_else(|| format!("unknown local fragment {index}"))?;
            if let Some(origin) = origin {
                if !origin.iter().all(|value| value.is_finite()) {
                    return Err("local fragment origin must be finite".into());
                }
                fragment.origin = origin;
            }
            if let Some(scale) = scale {
                if !scale.is_finite() || scale <= 0.0 {
                    return Err("local fragment scale must be positive and finite".into());
                }
                fragment.scale = scale;
            }
            set_sheet_items(target, FRAGMENTS_KEY, &fragments)
        })
    }

    /// Place a linked model sketch instance on sheet `sheet` as one history step (D481).
    pub fn place_sketch_view(&mut self, sheet: usize, view: SketchView) -> Result<usize, String> {
        view.validate()?;
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet).ok_or_else(|| format!("unknown drawing sheet {sheet}"))?;
            let mut views = sheet_sketch_views(target)?;
            views.push(view);
            let index = views.len() - 1;
            set_sheet_items(target, SKETCH_VIEWS_KEY, &views)?;
            Ok(index)
        })
    }

    /// Move or rescale one linked sketch view as one history step (D481).
    pub fn update_sketch_view(&mut self, sheet: usize, index: usize, origin: Option<[f64; 2]>, scale: Option<f64>) -> Result<(), String> {
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet).ok_or_else(|| format!("unknown drawing sheet {sheet}"))?;
            let mut views = sheet_sketch_views(target)?;
            let view = views.get_mut(index).ok_or_else(|| format!("unknown sketch view {index}"))?;
            if let Some(origin) = origin {
                view.origin = origin;
            }
            if let Some(scale) = scale {
                view.scale = scale;
            }
            view.validate()?;
            set_sheet_items(target, SKETCH_VIEWS_KEY, &views)
        })
    }

    /// Remove one linked sketch view as one history step (D481).
    pub fn remove_sketch_view(&mut self, sheet: usize, index: usize) -> Result<(), String> {
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet).ok_or_else(|| format!("unknown drawing sheet {sheet}"))?;
            let mut views = sheet_sketch_views(target)?;
            if index >= views.len() {
                return Err(format!("unknown sketch view {index}"));
            }
            views.remove(index);
            set_sheet_items(target, SKETCH_VIEWS_KEY, &views)
        })
    }

    /// Set or clear the flat pattern (`Op::Unfold`) placed on sheet `index` as one history step.
    pub fn set_sheet_flat(&mut self, index: usize, flat: Option<FlatView>) -> Result<(), String> {
        self.edit(|doc| doc.set_sheet_flat(index, flat))
    }

    /// Automatically orients, scales (largest ESKD scale by short side), breaks (`PartBreak`),
    /// and positions the flat pattern on sheet `index`, overflowing to a new sheet if configured
    /// and the current sheet lacks free space.
    pub fn auto_layout_flat(&mut self, index: usize, preview: &mut DrawingPreview, lookup: &Lookup<'_>) -> Result<FlatAutoLayoutOutcome, String> {
        self.auto_layout_flat_with_options(index, &AutoLayoutOptions::default(), preview, lookup)
    }

    /// Like [`Self::auto_layout_flat`], applying per-run orientation / sheet-2 format overrides.
    pub fn auto_layout_flat_with_options(
        &mut self,
        index: usize,
        options: &AutoLayoutOptions,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<FlatAutoLayoutOutcome, String> {
        let flat_view = self.doc.sheet_flat(index)?.ok_or_else(|| format!("sheet {index} has no flat pattern to auto-layout"))?;
        let sheet = self.doc.file.sheets.get(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
        let sheet_name = sheet.get("name").and_then(Value::as_str).ok_or("missing sheet name")?.to_owned();
        let standard = sheet.get("standard").and_then(Value::as_str).unwrap_or("ESKD").to_owned();
        let format = sheet.get("format").and_then(Value::as_str).unwrap_or("A4").to_owned();
        let overflow_format = options.sheet2_format.as_deref().unwrap_or(&format).to_owned();
        let mut template = self.doc.sheet_standard(index)?;
        if let Some(orient) = options.flat_orientation {
            template.automation.flat_orientation = orient;
        }

        let (_, models) = self.doc.clone().prepare_row(None, &preview.evaluator, None, lookup)?;
        let rendered = preview.render_with(&self.doc, lookup)?;
        let page = rendered.pages.iter().find(|p| p.name == sheet_name).ok_or("missing drawing page")?;
        let flat_entry = models.flats.get(&sheet_name).ok_or_else(|| format!("missing resolved flat pattern on sheet `{sheet_name}`"))?;

        let plan = super::automation::plan_flat_auto_layout(&flat_entry.flat, page, &template)
            .ok_or_else(|| format!("flat pattern on sheet `{sheet_name}` does not fit at supported ESKD scales"))?;
        let breaks_count = plan.breaks.len();
        let updated = FlatView {
            source: flat_view.source,
            origin: Some(plan.origin),
            scale: Some(plan.scale),
            rotated_90: plan.rotated_90,
            breaks: plan.breaks,
        };

        let (target_sheet, created_new_sheet) = if plan.overflow_to_new_sheet {
            let target_sheet = self.add_sheet(&standard, &overflow_format)?;
            self.set_sheet_flat(target_sheet, Some(updated))?;
            self.set_sheet_flat(index, None)?;
            self.set_sheet_bend_table(target_sheet, Some(true))?;
            (target_sheet, true)
        } else {
            self.set_sheet_flat(index, Some(updated))?;
            (index, false)
        };

        // Materialize editable `DrawingAnnotation::Linear` dimensions on `DimensionView::Flat`
        // so the user can select, drag, edit, and delete every overall and bend dimension on the flat sheet.
        let target_name = self.doc.file.sheets[target_sheet].get("name").and_then(Value::as_str).unwrap_or(&sheet_name).to_owned();
        if let Ok(rendered_flat) = preview.render_with(&self.doc, lookup)
            && let Some(flat_page) = rendered_flat.pages.iter().find(|p| p.name == target_name)
        {
            let oriented_flat: std::borrow::Cow<'_, mcadr_ops::Flat> = if plan.rotated_90 {
                std::borrow::Cow::Owned(flat_entry.flat.rotated_90_ccw())
            } else {
                std::borrow::Cow::Borrowed(&flat_entry.flat)
            };
            let existing_flat_dims = flat_page.annotations().iter().filter(|a| a.view() == DimensionView::Flat).count();
            let rotation_changed = flat_view.rotated_90 != plan.rotated_90;
            if existing_flat_dims == 0 || rotation_changed {
                let synth_dims = super::automation::synthesize_flat_dimensions(oriented_flat.as_ref(), flat_page, &template, true);
                if !synth_dims.is_empty()
                    && let Ok(values) = synth_dims.iter().map(serde_json::to_value).collect::<Result<Vec<_>, _>>()
                {
                    // Preview-check clearance on a candidate copy so flat auto-dimensions never block PDF export.
                    let mut candidate = self.doc.clone();
                    let prev_len = if let Some(target) = candidate.file.sheets.get_mut(target_sheet)
                        && let Some(meta) = target.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut()
                        && let Some(dims) = meta.entry(super::dimensions::METADATA_KEY).or_insert_with(|| serde_json::json!([])).as_array_mut()
                    {
                        if rotation_changed {
                            dims.retain(|v| v.get("view").and_then(Value::as_str) != Some("flat") && v.get("view").is_some());
                        }
                        let prev = dims.len();
                        dims.extend(values.clone());
                        Some(prev)
                    } else {
                        None
                    };
                    let blocked: BTreeSet<usize> = prev_len
                        .and_then(|prev| {
                            preview
                                .render_with(&candidate, lookup)
                                .ok()
                                .and_then(|res| res.pages.into_iter().find(|p| p.name == target_name))
                                .map(|p| super::automation::blocked_new_annotation_indices(&p, prev))
                        })
                        .unwrap_or_default();
                    let base_prev = prev_len.unwrap_or(0);
                    let kept_values: Vec<Value> =
                        values.into_iter().enumerate().filter(|(k, _)| !blocked.contains(&(base_prev + k))).map(|(_, v)| v).collect();
                    if !kept_values.is_empty() {
                        let _ = self.edit(|doc| {
                            let target = doc.file.sheets.get_mut(target_sheet).ok_or_else(|| format!("unknown drawing sheet {target_sheet}"))?;
                            let meta = target
                                .entry("metadata")
                                .or_insert_with(|| serde_json::json!({}))
                                .as_object_mut()
                                .ok_or("sheet metadata must be an object")?;
                            let dims = meta
                                .entry(super::dimensions::METADATA_KEY)
                                .or_insert_with(|| serde_json::json!([]))
                                .as_array_mut()
                                .ok_or("drawing dimensions must be an array")?;
                            if rotation_changed {
                                dims.retain(|v| v.get("view").and_then(Value::as_str) != Some("flat") && v.get("view").is_some());
                            }
                            dims.extend(kept_values);
                            Ok(())
                        });
                    }
                }
            }
        }

        Ok(FlatAutoLayoutOutcome { target_sheet, created_new_sheet, rotated_90: plan.rotated_90, scale: plan.scale, breaks: breaks_count })
    }

    /// One-click sheet auto-layout: if the sheet is empty and a part source is available
    /// (`default_model` from split-view or the drawing's linked `source`), creates the main and
    /// projected 3D views on this sheet, adds a second sheet with the flat pattern and bend table
    /// (for sheet-metal parts), lays out the flat pattern, and dimensions 3D bends on this sheet.
    pub fn auto_layout_sheet(
        &mut self,
        index: usize,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<(usize, Option<FlatAutoLayoutOutcome>), String> {
        self.auto_layout_sheet_with_options(index, None, &AutoLayoutOptions::default(), preview, lookup)
    }

    /// Like [`Self::auto_layout_sheet`], also accepting an open part `(path, level)` (e.g. the
    /// active part tab in split 3D + drawing mode) to populate an empty sheet automatically.
    pub fn auto_layout_sheet_with_default(
        &mut self,
        index: usize,
        default_model: Option<(&Path, Option<&str>)>,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<(usize, Option<FlatAutoLayoutOutcome>), String> {
        self.auto_layout_sheet_with_options(index, default_model, &AutoLayoutOptions::default(), preview, lookup)
    }

    /// Full sheet auto-layout with optional open-part source and per-run overrides (flat orientation,
    /// sheet 1 / sheet 2 formats, and flat placement on sheet 1 vs sheet 2).
    pub fn auto_layout_sheet_with_options(
        &mut self,
        index: usize,
        default_model: Option<(&Path, Option<&str>)>,
        options: &AutoLayoutOptions,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<(usize, Option<FlatAutoLayoutOutcome>), String> {
        if let Some(ref fmt1) = options.sheet1_format {
            let cur_fmt = self.doc.file.sheets.get(index).and_then(|s| s.get("format")).and_then(Value::as_str);
            if cur_fmt != Some(fmt1.as_str()) {
                self.update_sheet_format(index, fmt1, None)?;
            }
        }
        let sheet = self.doc.file.sheets.get(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
        let sheet_name = sheet.get("name").and_then(Value::as_str).ok_or("missing sheet name")?.to_owned();
        let standard = sheet.get("standard").and_then(Value::as_str).unwrap_or("ESKD").to_owned();
        let format = sheet.get("format").and_then(Value::as_str).unwrap_or("A4").to_owned();
        let flat_sheet_format = options.sheet2_format.as_deref().unwrap_or(&format).to_owned();
        let has_views = sheet.get("metadata").and_then(|m| m.get(VIEWS_KEY)).and_then(Value::as_array).is_some_and(|v| !v.is_empty())
            || sheet.get("inputs").and_then(Value::as_array).is_some_and(|v| !v.is_empty());
        let has_flat = self.doc.sheet_flat(index)?.is_some();

        let mut flat_outcome: Option<FlatAutoLayoutOutcome> = None;

        if !has_views && !has_flat {
            let resolved_source: Option<(PathBuf, Option<String>)> = match default_model {
                Some((path, level)) => Some((path.to_path_buf(), level.map(str::to_owned))),
                None => self.doc.source_paths()?.into_iter().next().map(|p| (p, None)),
            };
            let (model_path, level) =
                resolved_source.ok_or_else(|| format!("sheet `{sheet_name}` has no views and no open or linked part to auto-layout"))?;
            let model_doc: std::borrow::Cow<'_, crate::levels::Doc> = if let Some(doc) = lookup(&model_path) {
                std::borrow::Cow::Borrowed(doc)
            } else {
                let text = fs::read_to_string(&model_path).map_err(|e| format!("{}: {e}", model_path.display()))?;
                std::borrow::Cow::Owned(crate::parse_doc(&text).map_err(|e| format!("{}: {e}", model_path.display()))?)
            };
            let choices = ViewSource::choices(self.doc.path(), &model_path, model_doc.as_ref(), level.as_deref())?;
            let (_, view_source, value) = choices
                .outputs
                .into_iter()
                .next()
                .ok_or_else(|| format!("part `{}` has no 3D body to place on sheet `{sheet_name}`", model_path.display()))?;
            let body = value.body().ok_or("expected 3D body output for initial sheet auto-layout")?;
            let template = self.doc.sheet_standard(index)?;
            let rendered = preview.render_with(&self.doc, lookup)?;
            let page = rendered.pages.iter().find(|p| p.name == sheet_name).ok_or("missing drawing page")?;
            let plan = super::automation::plan_initial_sheet_views(body, page.view_area, &template)
                .ok_or_else(|| format!("part `{}` does not fit on sheet `{sheet_name}` at supported ESKD scales", model_path.display()))?;

            let base_id = self.doc.next_view_id(index)?;
            let base_view = DrawingView {
                id: Some(base_id),
                direction: plan.base_direction,
                scale: plan.scale,
                parent: None,
                section: None,
                complex_section: None,
                auxiliary: None,
                local: None,
                detail: None,
                crop: None,
                local_sections: Vec::new(),
                breaks: Vec::new(),
                side: None,
                legacy_key: None,
                origin: plan.base_origin,
                support: None,
                plane: None,
                detached: false,
                label_note: None,
                label_offset: None,
                arrow_offset: None,
            };
            let base_key = base_view.key();
            self.add_view(index, base_view, Some(&view_source))?;

            // Add the aligned projection view (Right or Below) derived from the placed base view,
            // applying any planned `PartBreak`s for long extruded profiles.
            if let Ok(rendered_base) = preview.render_with(&self.doc, lookup)
                && let Some(base_page) = rendered_base.pages.iter().find(|p| p.name == sheet_name)
                && let Ok(child_view) = self.doc.projected_view_with_breaks(
                    index,
                    base_page,
                    base_key,
                    plan.projection_side,
                    plan.projection_breaks.clone(),
                    Some(plan.view_gap_mm),
                )
            {
                let _ = self.add_view(index, child_view, None);
            }

            // If this is a sheet-metal part with a flat pattern and no sheet yet carries a flat,
            // place it on sheet 1 or dedicated sheet 2 according to `options.flat_placement`.
            let any_sheet_has_flat = (0..self.doc.file.sheets.len()).any(|si| self.doc.sheet_flat(si).ok().flatten().is_some());
            if !any_sheet_has_flat
                && let Ok(flats) = ViewSource::flat_choices(self.doc.path(), &model_path, model_doc.as_ref(), level.as_deref())
                && let Some(flat_choice) = flats.into_iter().next()
            {
                let flat_view = FlatView { source: flat_choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() };
                match options.flat_placement {
                    FlatPlacementMode::Sheet1 => {
                        self.set_sheet_flat(index, Some(flat_view))?;
                        self.set_sheet_bend_table(index, Some(true))?;
                        if let Ok(outcome) = self.auto_layout_flat_with_options(index, options, preview, lookup) {
                            flat_outcome = Some(outcome);
                        }
                    }
                    FlatPlacementMode::Auto | FlatPlacementMode::Sheet2 => {
                        let flat_sheet = self.add_sheet(&standard, &flat_sheet_format)?;
                        self.set_sheet_flat(flat_sheet, Some(flat_view))?;
                        self.set_sheet_bend_table(flat_sheet, Some(true))?;
                        if let Ok(mut outcome) = self.auto_layout_flat_with_options(flat_sheet, options, preview, lookup) {
                            outcome.created_new_sheet = false;
                            flat_outcome = Some(outcome);
                        }
                    }
                }
            }
        } else if has_flat {
            if options.flat_placement == FlatPlacementMode::Sheet2 && has_views {
                let existing_flat = self.doc.sheet_flat(index)?.ok_or("missing flat")?;
                let flat_sheet = self.add_sheet(&standard, &flat_sheet_format)?;
                self.set_sheet_flat(flat_sheet, Some(existing_flat))?;
                self.set_sheet_flat(index, None)?;
                self.set_sheet_bend_table(flat_sheet, Some(true))?;
                flat_outcome = Some(self.auto_layout_flat_with_options(flat_sheet, options, preview, lookup)?);
            } else {
                flat_outcome = Some(self.auto_layout_flat_with_options(index, options, preview, lookup)?);
            }
        } else if let Some(flat_sheet) = (0..self.doc.file.sheets.len()).find(|&si| si != index && self.doc.sheet_flat(si).ok().flatten().is_some()) {
            // Re-layout an existing separate flat sheet when the user changes sheet 2 format or flat orientation.
            if let Some(ref fmt2) = options.sheet2_format {
                let cur_fmt2 = self.doc.file.sheets.get(flat_sheet).and_then(|s| s.get("format")).and_then(Value::as_str);
                if cur_fmt2 != Some(fmt2.as_str()) {
                    self.update_sheet_format(flat_sheet, fmt2, None)?;
                }
            }
            if options.flat_placement == FlatPlacementMode::Sheet1 {
                if let Some(existing_flat) = self.doc.sheet_flat(flat_sheet)? {
                    self.set_sheet_flat(index, Some(existing_flat))?;
                    self.set_sheet_flat(flat_sheet, None)?;
                    self.set_sheet_bend_table(index, Some(true))?;
                    if let Ok(outcome) = self.auto_layout_flat_with_options(index, options, preview, lookup) {
                        flat_outcome = Some(outcome);
                    }
                }
            } else if let Ok(mut outcome) = self.auto_layout_flat_with_options(flat_sheet, options, preview, lookup) {
                outcome.created_new_sheet = false;
                flat_outcome = Some(outcome);
            }
        }

        let added = match self.auto_dimension_bends(index, preview, lookup) {
            Ok(n) => n,
            Err(_) if flat_outcome.is_some() => 0,
            Err(e) => return Err(e),
        };
        Ok((added, flat_outcome))
    }

    /// Run deterministic norm-control checks on standalone drawing sheet `index`.
    pub fn check_normcontrol(
        &self,
        index: usize,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<super::automation::NormcontrolReport, String> {
        let sheet_name = self
            .doc
            .file
            .sheets
            .get(index)
            .ok_or_else(|| format!("unknown drawing sheet {index}"))?
            .get("name")
            .and_then(Value::as_str)
            .ok_or("missing sheet name")?
            .to_owned();
        let template = self.doc.sheet_standard(index)?;
        let rendered = preview.render_with(&self.doc, lookup)?;
        let page = rendered.pages.iter().find(|page| page.name == sheet_name).ok_or_else(|| format!("missing drawing page `{sheet_name}`"))?;
        Ok(super::automation::analyze_leaders_and_tt_normcontrol(page, &template.automation))
    }

    /// Set technical requirements lines on standalone drawing sheet `index` as one undoable edit.
    pub fn set_technical_requirements(&mut self, index: usize, lines: Vec<String>) -> Result<(), String> {
        use super::dimensions::TECHNICAL_REQUIREMENTS_KEY;
        self.edit(|doc| {
            let sheet = doc.file.sheets.get_mut(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
            let metadata =
                sheet.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            let cleaned: Vec<String> = lines.into_iter().map(|line| line.trim().to_owned()).filter(|line| !line.is_empty()).collect();
            if cleaned.is_empty() {
                metadata.remove(TECHNICAL_REQUIREMENTS_KEY);
            } else {
                metadata.insert(TECHNICAL_REQUIREMENTS_KEY.into(), serde_json::to_value(cleaned).map_err(|e| e.to_string())?);
            }
            Ok(())
        })
    }

    /// Set reference flag, role and qualifier of a dimension annotation on standalone sheet `index`.
    #[allow(clippy::too_many_arguments)]
    pub fn set_dimension_semantics(
        &mut self,
        sheet_index: usize,
        annotation_index: usize,
        reference: Option<bool>,
        role: Option<mcadr_drawing::dimension::DimensionRole>,
        qualifier: Option<mcadr_drawing::dimension::DimensionQualifier>,
        surface_link: Option<mcadr_drawing::dimension::SurfaceLink>,
    ) -> Result<(), String> {
        use super::dimensions::METADATA_KEY;
        self.edit(|doc| {
            let sheet = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata = sheet.get_mut("metadata").and_then(Value::as_object_mut).ok_or("sheet metadata is missing")?;
            let annotations = metadata.get_mut(METADATA_KEY).and_then(Value::as_array_mut).ok_or("drawing annotations are missing")?;
            let entry =
                annotations.get_mut(annotation_index).ok_or_else(|| format!("drawing annotation index {annotation_index} is out of range"))?;
            let mut annotation: super::dimensions::DrawingAnnotation =
                serde_json::from_value(entry.clone()).map_err(|e| format!("invalid drawing annotation: {e}"))?;
            if matches!(annotation, super::dimensions::DrawingAnnotation::Leader(_)) {
                return Err("leaders have no dimension semantics".into());
            }
            if let Some(reference) = reference {
                annotation.set_reference(reference);
            }
            if let Some(role) = role {
                annotation.set_role(role);
            }
            if let Some(qualifier) = qualifier {
                annotation.set_qualifier(qualifier);
            }
            if let Some(surface_link) = surface_link {
                annotation.set_surface_link(surface_link);
            }
            *entry = serde_json::to_value(annotation).map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    /// Set or clear structured limit deviations / tolerance field / fit of one dimension annotation.
    pub fn set_dimension_tolerance(
        &mut self,
        sheet_index: usize,
        annotation_index: usize,
        tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
    ) -> Result<(), String> {
        if let Some(tolerance) = &tolerance
            && !tolerance.is_valid()
        {
            return Err("invalid dimension tolerance".into());
        }
        use super::dimensions::METADATA_KEY;
        self.edit(|doc| {
            let sheet = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata = sheet.get_mut("metadata").and_then(Value::as_object_mut).ok_or("sheet metadata is missing")?;
            let annotations = metadata.get_mut(METADATA_KEY).and_then(Value::as_array_mut).ok_or("drawing annotations are missing")?;
            let entry =
                annotations.get_mut(annotation_index).ok_or_else(|| format!("drawing annotation index {annotation_index} is out of range"))?;
            let mut annotation: super::dimensions::DrawingAnnotation =
                serde_json::from_value(entry.clone()).map_err(|e| format!("invalid drawing annotation: {e}"))?;
            if !annotation.set_tolerance(tolerance) {
                return Err("this annotation does not support limit deviations".into());
            }
            *entry = serde_json::to_value(annotation).map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    /// Set or clear the general tolerance record of sheet `sheet_index` and keep its technical
    /// requirements item in sync without duplicates.
    pub fn set_general_tolerance(&mut self, sheet_index: usize, tolerance: Option<mcadr_drawing::tolerance::GeneralTolerance>) -> Result<(), String> {
        if let Some(tolerance) = &tolerance
            && !tolerance.is_valid()
        {
            return Err("invalid general tolerance".into());
        }
        use super::dimensions::TECHNICAL_REQUIREMENTS_KEY;
        self.edit(|doc| {
            let sheet = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata =
                sheet.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            let old_record = metadata
                .get(super::GENERAL_TOLERANCE_KEY)
                .cloned()
                .map(serde_json::from_value::<Option<mcadr_drawing::tolerance::GeneralTolerance>>)
                .transpose()
                .map_err(|e| format!("invalid general tolerance: {e}"))?
                .flatten()
                .map(|general| general.record_text());
            let mut lines: Vec<String> = metadata
                .get(TECHNICAL_REQUIREMENTS_KEY)
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| format!("invalid technical requirements: {e}"))?
                .unwrap_or_default();
            if let Some(old_record) = &old_record {
                let normalize = |line: &str| line.trim().trim_end_matches('.').trim().to_lowercase();
                let old_key = normalize(old_record);
                lines.retain(|line| normalize(line) != old_key);
            }
            match &tolerance {
                Some(general) => {
                    metadata.insert(super::GENERAL_TOLERANCE_KEY.into(), serde_json::to_value(general).map_err(|e| e.to_string())?);
                    let record = general.record_text();
                    let normalize = |line: &str| line.trim().trim_end_matches('.').trim().to_lowercase();
                    let key = normalize(&record);
                    if !lines.iter().any(|line| normalize(line) == key) {
                        lines.push(record);
                    }
                }
                None => {
                    metadata.remove(super::GENERAL_TOLERANCE_KEY);
                }
            }
            if lines.is_empty() {
                metadata.remove(TECHNICAL_REQUIREMENTS_KEY);
            } else {
                metadata.insert(TECHNICAL_REQUIREMENTS_KEY.into(), serde_json::to_value(lines).map_err(|e| e.to_string())?);
            }
            Ok(())
        })
    }

    /// Set or remove (`None`) the limit-deviation table configuration of sheet `sheet_index`.
    pub fn set_sheet_tolerance_table(&mut self, sheet_index: usize, table: Option<super::ToleranceTableConfig>) -> Result<(), String> {
        if let Some(table) = &table
            && !table.is_valid()
        {
            return Err("tolerance table origin must be finite".into());
        }
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata =
                target.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            match table {
                Some(table) => {
                    metadata.insert(super::TOLERANCE_TABLE_KEY.into(), serde_json::to_value(&table).map_err(|e| e.to_string())?);
                }
                None => {
                    metadata.remove(super::TOLERANCE_TABLE_KEY);
                    metadata.remove(super::TOLERANCE_TABLE_ORIGIN_KEY);
                }
            }
            Ok(())
        })
    }

    /// Override the tolerance table bottom-left origin in sheet mm (`None` restores automatic placement).
    pub fn set_sheet_tolerance_table_origin(&mut self, sheet_index: usize, origin: Option<[f64; 2]>) -> Result<(), String> {
        if let Some(origin) = origin
            && !origin.iter().all(|value| value.is_finite())
        {
            return Err("tolerance table origin must be finite".into());
        }
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata =
                target.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            match origin {
                Some(origin) => {
                    metadata.insert(super::TOLERANCE_TABLE_ORIGIN_KEY.into(), serde_json::to_value(origin).map_err(|e| e.to_string())?);
                    if !metadata.contains_key(super::TOLERANCE_TABLE_KEY) {
                        metadata.insert(
                            super::TOLERANCE_TABLE_KEY.into(),
                            serde_json::to_value(super::ToleranceTableConfig::default()).map_err(|e| e.to_string())?,
                        );
                    }
                }
                None => {
                    metadata.remove(super::TOLERANCE_TABLE_ORIGIN_KEY);
                    if let Some(config) = metadata.get_mut(super::TOLERANCE_TABLE_KEY).and_then(Value::as_object_mut) {
                        config.remove("origin");
                    }
                }
            }
            Ok(())
        })
    }

    /// Replace all zone boundaries between surface portions with different deviations (cl. 6.9).
    pub fn set_tolerance_zone_boundaries(&mut self, sheet_index: usize, boundaries: Vec<super::ToleranceZoneBoundary>) -> Result<(), String> {
        if let Some(boundary) = boundaries.iter().find(|boundary| !boundary.is_valid()) {
            return Err(format!("invalid tolerance zone boundary at {:?}", boundary.points));
        }
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata =
                target.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            if boundaries.is_empty() {
                metadata.remove(super::TOLERANCE_ZONE_BOUNDARIES_KEY);
            } else {
                metadata.insert(super::TOLERANCE_ZONE_BOUNDARIES_KEY.into(), serde_json::to_value(&boundaries).map_err(|e| e.to_string())?);
            }
            Ok(())
        })
    }

    /// Replace technical-requirement tolerance notes (scatter, accumulated error, hole axes, cl. 6.10/6.12).
    pub fn set_tolerance_notes(&mut self, sheet_index: usize, notes: Vec<super::ToleranceNote>) -> Result<(), String> {
        if notes.iter().any(|note| !note.is_valid()) {
            return Err("tolerance note text must not be empty".into());
        }
        use super::dimensions::TECHNICAL_REQUIREMENTS_KEY;
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata =
                target.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            let old_notes: Vec<super::ToleranceNote> = metadata
                .get(super::TOLERANCE_NOTES_KEY)
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| format!("invalid tolerance notes: {e}"))?
                .unwrap_or_default();
            let mut lines: Vec<String> = metadata
                .get(TECHNICAL_REQUIREMENTS_KEY)
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| format!("invalid technical requirements: {e}"))?
                .unwrap_or_default();
            let normalize = |line: &str| line.trim().trim_end_matches('.').trim().to_lowercase();
            let old_keys: std::collections::BTreeSet<String> = old_notes.iter().map(|note| normalize(&note.record_text())).collect();
            lines.retain(|line| !old_keys.contains(&normalize(line)));
            for note in &notes {
                let record = note.record_text();
                let key = normalize(&record);
                if !lines.iter().any(|line| normalize(line) == key) {
                    lines.push(record);
                }
            }
            if notes.is_empty() {
                metadata.remove(super::TOLERANCE_NOTES_KEY);
            } else {
                metadata.insert(super::TOLERANCE_NOTES_KEY.into(), serde_json::to_value(&notes).map_err(|e| e.to_string())?);
            }
            if lines.is_empty() {
                metadata.remove(TECHNICAL_REQUIREMENTS_KEY);
            } else {
                metadata.insert(TECHNICAL_REQUIREMENTS_KEY.into(), serde_json::to_value(lines).map_err(|e| e.to_string())?);
            }
            Ok(())
        })
    }

    /// Switch all-reference sheet mode on standalone sheet `index`.
    pub fn set_all_dimensions_reference(&mut self, sheet_index: usize, enabled: bool) -> Result<(), String> {
        use super::dimensions::ALL_DIMENSIONS_REFERENCE_KEY;
        self.edit(|doc| {
            let sheet = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata =
                sheet.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            if enabled {
                metadata.insert(ALL_DIMENSIONS_REFERENCE_KEY.into(), Value::Bool(true));
            } else {
                metadata.remove(ALL_DIMENSIONS_REFERENCE_KEY);
            }
            Ok(())
        })
    }

    /// Mute or unmute one norm-control issue on standalone sheet `index`.
    pub fn mute_normcontrol_issue(&mut self, sheet_index: usize, key: &str, muted: bool) -> Result<(), String> {
        use super::dimensions::MUTED_NORMCONTROL_ISSUES_KEY;
        let key = key.trim();
        if key.is_empty() {
            return Err("muted norm-control issue key must not be empty".into());
        }
        self.edit(|doc| {
            let sheet = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata =
                sheet.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            let mut keys: std::collections::BTreeSet<String> = metadata
                .get(MUTED_NORMCONTROL_ISSUES_KEY)
                .cloned()
                .map(serde_json::from_value::<Vec<String>>)
                .transpose()
                .map_err(|e| format!("invalid muted norm-control issue list: {e}"))?
                .unwrap_or_default()
                .into_iter()
                .collect();
            if muted {
                keys.insert(key.to_owned());
            } else {
                keys.remove(key);
            }
            if keys.is_empty() {
                metadata.remove(MUTED_NORMCONTROL_ISSUES_KEY);
            } else {
                let values: Vec<String> = keys.into_iter().collect();
                metadata.insert(MUTED_NORMCONTROL_ISSUES_KEY.into(), serde_json::to_value(values).map_err(|e| e.to_string())?);
            }
            Ok(())
        })
    }

    /// Unmute all norm-control issues on standalone sheet `index`.
    pub fn clear_muted_normcontrol_issues(&mut self, sheet_index: usize) -> Result<(), String> {
        use super::dimensions::MUTED_NORMCONTROL_ISSUES_KEY;
        self.edit(|doc| {
            let sheet = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            if let Some(metadata) = sheet.get_mut("metadata").and_then(Value::as_object_mut) {
                metadata.remove(MUTED_NORMCONTROL_ISSUES_KEY);
            }
            Ok(())
        })
    }

    /// Remove one annotation from standalone drawing sheet `index` as one undoable edit.
    pub fn remove_annotation(&mut self, index: usize, annotation: &super::dimensions::DrawingAnnotation) -> Result<(), String> {
        use super::dimensions::METADATA_KEY;
        let expected = serde_json::to_value(annotation).map_err(|e| e.to_string())?;
        self.edit(|doc| {
            let sheet = doc.file.sheets.get_mut(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
            let metadata = sheet.get_mut("metadata").and_then(Value::as_object_mut).ok_or("sheet metadata is missing")?;
            let annotations = metadata.get_mut(METADATA_KEY).and_then(Value::as_array_mut).ok_or("drawing annotations are missing")?;
            let position = annotations
                .iter()
                .position(|entry| {
                    serde_json::from_value::<super::dimensions::DrawingAnnotation>(entry.clone())
                        .ok()
                        .and_then(|parsed| serde_json::to_value(parsed).ok())
                        .is_some_and(|value| value == expected)
                })
                .ok_or("the annotation was not found on the sheet")?;
            annotations.remove(position);
            Ok(())
        })
    }

    /// Add a leader/note annotation to sheet `index` as one undoable edit after verifying its
    /// supports resolve on the rendered sheet.
    pub fn add_leader(
        &mut self,
        index: usize,
        leader: super::dimensions::LeaderAnnotation,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<(), String> {
        use super::dimensions::{DrawingAnnotation, METADATA_KEY};
        let sheet_name = self
            .doc
            .file
            .sheets
            .get(index)
            .ok_or_else(|| format!("unknown drawing sheet {index}"))?
            .get("name")
            .and_then(Value::as_str)
            .ok_or("missing sheet name")?
            .to_owned();
        let leader_value = serde_json::to_value(&leader).map_err(|e| e.to_string())?;
        self.edit(|doc| {
            {
                let target = doc.file.sheets.get_mut(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
                let meta =
                    target.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
                if meta.contains_key(super::TABLE_KEY) {
                    return Err("Cannot add leaders to a linked table sheet".into());
                }
                let dims =
                    meta.entry(METADATA_KEY).or_insert_with(|| serde_json::json!([])).as_array_mut().ok_or("drawing annotations must be an array")?;
                dims.push(leader_value.clone());
            }
            let rendered = preview.render_with(doc, lookup)?;
            let page = rendered.pages.iter().find(|p| p.name == sheet_name).ok_or_else(|| format!("missing drawing page `{sheet_name}`"))?;
            if !page.dimension_resolves(&DrawingAnnotation::Leader(leader.clone())) {
                return Err(format!("drawing leader has invalid anchors or support on sheet `{sheet_name}`"));
            }
            Ok(())
        })
    }

    /// Add a local roughness designation to sheet `index` as one undoable edit after verifying
    /// its support resolves on the rendered sheet.
    pub fn add_roughness(
        &mut self,
        index: usize,
        roughness: super::dimensions::RoughnessAnnotation,
        preview: &mut DrawingPreview,
        lookup: &Lookup<'_>,
    ) -> Result<(), String> {
        use super::dimensions::{DrawingAnnotation, METADATA_KEY};
        let sheet_name = self
            .doc
            .file
            .sheets
            .get(index)
            .ok_or_else(|| format!("unknown drawing sheet {index}"))?
            .get("name")
            .and_then(Value::as_str)
            .ok_or("missing sheet name")?
            .to_owned();
        let value = serde_json::to_value(&roughness).map_err(|e| e.to_string())?;
        self.edit(|doc| {
            let new_index;
            {
                let target = doc.file.sheets.get_mut(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
                let meta =
                    target.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
                if meta.contains_key(super::TABLE_KEY) {
                    return Err("Cannot add roughness to a linked table sheet".into());
                }
                let dims =
                    meta.entry(METADATA_KEY).or_insert_with(|| serde_json::json!([])).as_array_mut().ok_or("drawing annotations must be an array")?;
                dims.push(value.clone());
                new_index = dims.len() - 1;
            }
            for _ in 0..8 {
                let rendered = preview.render_with(doc, lookup)?;
                let page = rendered.pages.iter().find(|p| p.name == sheet_name).ok_or_else(|| format!("missing drawing page `{sheet_name}`"))?;
                if !page.dimension_resolves(&DrawingAnnotation::Roughness(roughness.clone())) {
                    return Err(format!("drawing roughness has invalid anchors or support on sheet `{sheet_name}`"));
                }
                let Some(mark) = page.roughness_marks.iter().find(|mark| mark.annotation == new_index) else { break };
                let mark_rect = mark.rect;
                let metadata = doc
                    .file
                    .sheets
                    .get_mut(index)
                    .and_then(|sheet| sheet.get_mut("metadata"))
                    .and_then(Value::as_object_mut)
                    .ok_or("sheet metadata is missing")?;
                let dims = metadata.get_mut(METADATA_KEY).and_then(Value::as_array_mut).ok_or("drawing annotations are missing")?;
                if !crate::drawing::nudge_dimensions_away_from_roughness(page, mark_rect, new_index, dims)? {
                    break;
                }
            }
            Ok(())
        })
    }

    /// Set or clear the overall roughness in the sheet's top-right corner as one undoable edit.
    pub fn set_overall_roughness(&mut self, sheet_index: usize, overall: Option<super::OverallRoughness>) -> Result<(), String> {
        if let Some(overall) = &overall
            && overall.placement.is_some_and(|p| !p.iter().all(|v| v.is_finite()))
        {
            return Err("overall roughness placement must be finite".into());
        }
        self.edit(|doc| {
            let sheet = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata =
                sheet.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            match overall {
                Some(overall) => {
                    metadata.insert(super::OVERALL_ROUGHNESS_KEY.into(), serde_json::to_value(&overall).map_err(|e| e.to_string())?);
                }
                None => {
                    metadata.remove(super::OVERALL_ROUGHNESS_KEY);
                }
            }
            Ok(())
        })
    }

    /// Set or clear the roughness designation of one hole table group as one undoable edit.
    pub fn set_hole_group_roughness(
        &mut self,
        sheet_index: usize,
        key: &str,
        roughness: Option<mcadr_drawing::roughness::RoughnessDesignation>,
    ) -> Result<(), String> {
        let key = key.trim();
        if key.is_empty() {
            return Err("hole group key must not be empty".into());
        }
        self.edit(|doc| {
            let sheet = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            let metadata =
                sheet.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            let mut map: BTreeMap<String, mcadr_drawing::roughness::RoughnessDesignation> = metadata
                .get(super::HOLE_ROUGHNESS_KEY)
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| format!("invalid hole roughness map: {e}"))?
                .unwrap_or_default();
            match roughness {
                Some(designation) => {
                    map.insert(key.to_owned(), designation);
                }
                None => {
                    map.remove(key);
                }
            }
            if map.is_empty() {
                metadata.remove(super::HOLE_ROUGHNESS_KEY);
            } else {
                metadata.insert(super::HOLE_ROUGHNESS_KEY.into(), serde_json::to_value(&map).map_err(|e| e.to_string())?);
            }
            Ok(())
        })
    }

    /// Automatically synthesizes and appends missing 3D bend/sheet dimensions on sheet `index`
    /// using the sheet's standard automation settings without modifying existing dimensions.
    /// Returns the number of newly added annotations.
    pub fn auto_dimension_bends(&mut self, index: usize, preview: &mut DrawingPreview, lookup: &Lookup<'_>) -> Result<usize, String> {
        let sheet_name = self
            .doc
            .file
            .sheets
            .get(index)
            .ok_or_else(|| format!("unknown drawing sheet {index}"))?
            .get("name")
            .and_then(Value::as_str)
            .ok_or("missing sheet name")?
            .to_owned();
        let template = self.doc.sheet_standard(index)?;
        let (_, models) = self.doc.clone().prepare_row(None, &preview.evaluator, None, lookup)?;
        let rendered = preview.render_with(&self.doc, lookup)?;
        let page = rendered.pages.iter().find(|p| p.name == sheet_name).ok_or("missing drawing page")?;
        let group = models
            .sheets
            .get(&sheet_name)
            .and_then(|groups| groups.first())
            .ok_or_else(|| format!("sheet `{sheet_name}` has no 3D body views to dimension"))?;
        let (_, evaluation) = models.loaded.get(&group.model).ok_or_else(|| format!("missing loaded source model for sheet `{sheet_name}`"))?;
        let body = evaluation
            .results
            .get(group.output as usize)
            .ok_or("missing view output result")?
            .as_ref()
            .map_err(|e| e.to_string())?
            .body()
            .ok_or("expected 3D body for bend auto-dimensioning")?;

        let synth = super::automation::synthesize_sheet_bend_dimensions(body, page, &template);
        if synth.added.is_empty() {
            return Ok(0);
        }
        let added_values: Vec<Value> =
            synth.added.iter().map(|ann| serde_json::to_value(ann).map_err(|e| e.to_string())).collect::<Result<_, _>>()?;

        // Preview-check clearance on a candidate copy so no auto-dimension blocks PDF export.
        let mut candidate = self.doc.clone();
        let prev_len = {
            let target = candidate.file.sheets.get_mut(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
            let meta = target.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            if meta.contains_key(super::TABLE_KEY) {
                return Err("Cannot add dimensions to a linked table sheet".into());
            }
            let dims = meta
                .entry(super::dimensions::METADATA_KEY)
                .or_insert_with(|| serde_json::json!([]))
                .as_array_mut()
                .ok_or("drawing dimensions must be an array")?;
            let prev = dims.len();
            dims.extend(added_values.clone());
            prev
        };
        let blocked: BTreeSet<usize> = preview
            .render_with(&candidate, lookup)
            .ok()
            .and_then(|res| res.pages.into_iter().find(|p| p.name == sheet_name))
            .map(|p| super::automation::blocked_new_annotation_indices(&p, prev_len))
            .unwrap_or_default();
        let kept_values: Vec<Value> =
            added_values.into_iter().enumerate().filter(|(k, _)| !blocked.contains(&(prev_len + k))).map(|(_, v)| v).collect();
        if kept_values.is_empty() {
            return Ok(0);
        }
        let added_count = kept_values.len();
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(index).ok_or_else(|| format!("unknown drawing sheet {index}"))?;
            let meta = target.entry("metadata").or_insert_with(|| serde_json::json!({})).as_object_mut().ok_or("sheet metadata must be an object")?;
            if meta.contains_key(super::TABLE_KEY) {
                return Err("Cannot add dimensions to a linked table sheet".into());
            }
            let dims = meta
                .entry(super::dimensions::METADATA_KEY)
                .or_insert_with(|| serde_json::json!([]))
                .as_array_mut()
                .ok_or("drawing dimensions must be an array")?;
            dims.extend(kept_values);
            Ok(())
        })?;
        Ok(added_count)
    }

    /// Explicit per-sheet bend table visibility override (`None` inherits `auto_insert_bend_table`).
    pub fn sheet_bend_table(&self, sheet_index: usize) -> Option<bool> {
        self.doc.file.sheets.get(sheet_index).and_then(sheet_bend_table)
    }

    /// Override whether the bend table is shown on sheet `sheet_index` (`None` restores default)
    /// as one history step.
    pub fn set_sheet_bend_table(&mut self, sheet_index: usize, show: Option<bool>) -> Result<(), String> {
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            set_sheet_bend_table(target, show)
        })
    }

    /// Override the bend table bottom-left origin in sheet mm (`None` resets it above the title block)
    /// as one history step.
    pub fn set_sheet_bend_table_origin(&mut self, sheet_index: usize, origin: Option<[f64; 2]>) -> Result<(), String> {
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            set_sheet_bend_table_origin(target, origin)
        })
    }

    /// Set or reset (`None`) the manual shelf placement of one bend callout as one history step.
    pub fn set_sheet_bend_callout_placement(&mut self, sheet_index: usize, key: &str, placement: Option<[f64; 2]>) -> Result<(), String> {
        let key = checked_callout_key(key)?;
        if let Some(placement) = placement
            && !placement.iter().all(|value| value.is_finite())
        {
            return Err("bend callout placement must be finite".into());
        }
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            update_callout_overrides(target, BEND_CALLOUTS_KEY, |map| {
                if placement.is_none() && !map.contains_key(&key) {
                    return;
                }
                map.entry(key).or_default().placement = placement;
            })
        })
    }

    /// Hide or show one bend callout as one history step.
    pub fn set_sheet_bend_callout_hidden(&mut self, sheet_index: usize, key: &str, hidden: bool) -> Result<(), String> {
        let key = checked_callout_key(key)?;
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            update_callout_overrides(target, BEND_CALLOUTS_KEY, |map| {
                if !hidden && !map.contains_key(&key) {
                    return;
                }
                map.entry(key).or_default().hidden = hidden;
            })
        })
    }

    /// Set or clear (`None`/blank) the manual note under one bend callout as one history step.
    pub fn set_sheet_bend_callout_note(&mut self, sheet_index: usize, key: &str, note: Option<String>) -> Result<(), String> {
        let key = checked_callout_key(key)?;
        let note = note.map(|note| note.trim().to_owned()).filter(|note| !note.is_empty());
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            update_callout_overrides(target, BEND_CALLOUTS_KEY, |map| {
                if note.is_none() && !map.contains_key(&key) {
                    return;
                }
                map.entry(key).or_default().note = note;
            })
        })
    }

    /// Clear the hidden flag on every bend callout override of the sheet as one history step.
    pub fn show_all_bend_callouts(&mut self, sheet_index: usize) -> Result<(), String> {
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            update_callout_overrides(target, BEND_CALLOUTS_KEY, |map| {
                for entry in map.values_mut() {
                    entry.hidden = false;
                }
            })
        })
    }

    /// Set or remove (`None`) the hole table configuration of sheet `sheet_index` as one history step.
    /// Removing the table also removes its manual origin.
    pub fn set_sheet_hole_table(&mut self, sheet_index: usize, table: Option<HoleTableConfig>) -> Result<(), String> {
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            set_sheet_hole_table(target, table)
        })
    }

    /// Override the hole table bottom-left origin in sheet mm (`None` restores automatic placement)
    /// as one history step.
    pub fn set_sheet_hole_table_origin(&mut self, sheet_index: usize, origin: Option<[f64; 2]>) -> Result<(), String> {
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            set_sheet_hole_table_origin(target, origin)
        })
    }

    /// Set or reset (`None`) the manual shelf placement of one hole callout as one history step.
    pub fn set_sheet_hole_callout_placement(&mut self, sheet_index: usize, key: &str, placement: Option<[f64; 2]>) -> Result<(), String> {
        let key = checked_callout_key(key)?;
        if let Some(placement) = placement
            && !placement.iter().all(|value| value.is_finite())
        {
            return Err("hole callout placement must be finite".into());
        }
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            update_callout_overrides(target, HOLE_CALLOUTS_KEY, |map| {
                if placement.is_none() && !map.contains_key(&key) {
                    return;
                }
                map.entry(key).or_default().placement = placement;
            })
        })
    }

    /// Hide or show one hole callout as one history step.
    pub fn set_sheet_hole_callout_hidden(&mut self, sheet_index: usize, key: &str, hidden: bool) -> Result<(), String> {
        let key = checked_callout_key(key)?;
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            update_callout_overrides(target, HOLE_CALLOUTS_KEY, |map| {
                if !hidden && !map.contains_key(&key) {
                    return;
                }
                map.entry(key).or_default().hidden = hidden;
            })
        })
    }

    /// Set or clear (`None`/blank) the manual note under one hole callout as one history step.
    pub fn set_sheet_hole_callout_note(&mut self, sheet_index: usize, key: &str, note: Option<String>) -> Result<(), String> {
        let key = checked_callout_key(key)?;
        let note = note.map(|note| note.trim().to_owned()).filter(|note| !note.is_empty());
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            update_callout_overrides(target, HOLE_CALLOUTS_KEY, |map| {
                if note.is_none() && !map.contains_key(&key) {
                    return;
                }
                map.entry(key).or_default().note = note;
            })
        })
    }

    /// Clear the hidden flag on every hole callout override of the sheet as one history step.
    pub fn show_all_hole_callouts(&mut self, sheet_index: usize) -> Result<(), String> {
        self.edit(|doc| {
            let target = doc.file.sheets.get_mut(sheet_index).ok_or_else(|| format!("unknown drawing sheet {sheet_index}"))?;
            update_callout_overrides(target, HOLE_CALLOUTS_KEY, |map| {
                for entry in map.values_mut() {
                    entry.hidden = false;
                }
            })
        })
    }

    /// Apply drawing-level and sheet-level title-block edits as one history step.
    pub fn apply_title_block_edit(&mut self, edit: &super::properties::TitleBlockEdit) -> Result<(), String> {
        self.edit(|doc| doc.apply_title_block_edit(edit))
    }
}

pub(super) type ModelKey = (PathBuf, Option<String>);

pub(super) struct LinkedSketch {
    pub(super) view: SketchView,
    pub(super) data: usize,
}

struct FlatEntry {
    model: ModelKey,
    output: u32,
    flat: std::sync::Arc<mcadr_ops::Flat>,
    doc: std::sync::Arc<crate::levels::Doc>,
    origin: Option<[f64; 2]>,
    scale: Option<f64>,
    rotated_90: bool,
    breaks: Vec<super::PartBreak>,
}

#[derive(Default)]
pub(super) struct Models {
    pub(super) legacy: Option<ModelKey>,
    loaded: BTreeMap<ModelKey, (Graph, Evaluation)>,
    sheets: BTreeMap<String, Vec<Group>>,
    flats: BTreeMap<String, FlatEntry>,
    pub(super) sketches: BTreeMap<String, mcadr_sketch::Sketch>,
    pub(super) linked: BTreeMap<String, Vec<LinkedSketch>>,
    pub(super) prepared: Vec<(mcadr_sketch::Sketch, mcadr_ops::Placed)>,
    sketch_graphs: BTreeMap<ModelKey, Result<Graph, String>>,
    linked_sketches: BTreeMap<(ModelKey, mcadr_brep::TopoId), Result<usize, String>>,
    pub(super) flat_bend_line_types: Option<(String, String)>,
    pub(super) bending_config: mcadr_bends::PartBendingConfig,
    pub(super) property_context: Option<super::properties::DrawingPropertyContext>,
}

impl Models {
    pub(super) fn with_bending_config(bending_config: mcadr_bends::PartBendingConfig) -> Self {
        Self { bending_config, ..Self::default() }
    }

    pub(super) fn with_render_settings(settings: &super::DrawingRenderSettings) -> Self {
        let mut models = Self::default();
        models.apply_render_settings(settings);
        models
    }

    pub(super) fn apply_render_settings(&mut self, settings: &super::DrawingRenderSettings) {
        self.flat_bend_line_types = settings.flat_bend_line_types.clone();
        self.bending_config = settings.bending_config.clone();
    }

    pub(super) fn flat_bend_line_types(&self) -> Option<(&str, &str)> {
        self.flat_bend_line_types.as_ref().map(|(u, d)| (u.as_str(), d.as_str()))
    }
}

struct Group {
    model: ModelKey,
    output: u32,
    views: Value,
}

pub(super) struct ResolvedFlat<'a> {
    pub(super) graph: &'a Graph,
    pub(super) evaluation: &'a Evaluation,
    pub(super) output: u32,
    pub(super) flat: &'a mcadr_ops::Flat,
    pub(super) doc: &'a crate::levels::Doc,
    pub(super) level: Option<&'a str>,
    pub(super) origin: Option<[f64; 2]>,
    pub(super) scale: Option<f64>,
    pub(super) rotated_90: bool,
    pub(super) breaks: &'a [super::PartBreak],
}

impl Models {
    pub(super) fn groups(&self, name: &str) -> impl Iterator<Item = (&Graph, &Evaluation, u32, &Value, &ModelKey)> {
        self.sheets.get(name).into_iter().flatten().map(|group| {
            let (graph, evaluation) = &self.loaded[&group.model];
            (graph, evaluation, group.output, &group.views, &group.model)
        })
    }

    pub(super) fn flat(&self, name: &str) -> Option<ResolvedFlat<'_>> {
        self.flats.get(name).map(|entry| {
            let (graph, evaluation) = &self.loaded[&entry.model];
            ResolvedFlat {
                graph,
                evaluation,
                output: entry.output,
                flat: &entry.flat,
                doc: &entry.doc,
                level: entry.model.1.as_deref(),
                origin: entry.origin,
                scale: entry.scale,
                rotated_90: entry.rotated_90,
                breaks: &entry.breaks,
            }
        })
    }

    pub(super) fn any_flat(&self) -> Option<ResolvedFlat<'_>> {
        self.flats.keys().next().and_then(|name| self.flat(name))
    }

    /// Resolve one linked sketch by evaluating only its dependency ancestry in the model graph.
    fn resolve_sketch(&mut self, drawing: &Path, view: &SketchView, evaluator: &Evaluator, lookup: &Lookup<'_>) -> Result<usize, String> {
        let model: ModelKey = (drawing.with_file_name(&view.document), view.level.clone());
        let cache_key = (model.clone(), view.sketch.0);
        if let Some(cached) = self.linked_sketches.get(&cache_key) {
            return cached.clone();
        }
        let result = (|| {
            let graph = match self.loaded.get(&model) {
                Some((graph, _)) => graph,
                None => self
                    .sketch_graphs
                    .entry(model.clone())
                    .or_insert_with(|| model_graph(&model.0, model.1.as_deref(), lookup))
                    .as_ref()
                    .map_err(Clone::clone)?,
            };
            let ix = graph
                .nodes()
                .iter()
                .position(|node| node.id == view.sketch.0)
                .ok_or_else(|| format!("{}: missing sketch {:?}", model.0.display(), view.sketch.0))?;
            let node = &graph.nodes()[ix];
            if !matches!(node.op, Op::Sketch { .. }) {
                return Err(format!("{}: `{}` is not a sketch", model.0.display(), node.name));
            }
            let values = parameter_values(graph.parameters());
            let numeric = |name: &str| values.get(name).cloned().unwrap_or_else(|| Err(mcadr_math::expr::ExprError::Unknown(name.into())));
            let resolved = match node.op.resolve(&numeric)? {
                std::borrow::Cow::Borrowed(Op::Sketch { sketch, .. }) => sketch.clone(),
                std::borrow::Cow::Owned(Op::Sketch { sketch, .. }) => sketch,
                _ => return Err(format!("`{}` is not a sketch", node.name)),
            };
            let value = evaluator
                .evaluate_roots(graph, &[ix as mcadr_graph::NodeIx])
                .into_iter()
                .next()
                .ok_or_else(|| format!("{}: sketch `{}` was not evaluated", model.0.display(), node.name))?;
            let value = value.map_err(|error| format!("{}: sketch `{}`: {error}", model.0.display(), node.name))?;
            let placed = value.sketch().ok_or_else(|| format!("{}: `{}` did not evaluate to a sketch", model.0.display(), node.name))?.clone();
            self.prepared.push((resolved, placed));
            Ok(self.prepared.len() - 1)
        })();
        self.linked_sketches.insert(cache_key, result.clone());
        result
    }
}

pub type Lookup<'a> = dyn Fn(&Path) -> Option<&'a crate::levels::Doc> + 'a;

fn load_model_doc<'a>(path: &Path, lookup: &Lookup<'a>) -> Result<std::borrow::Cow<'a, crate::levels::Doc>, String> {
    if let Some(doc) = lookup(path) {
        return Ok(std::borrow::Cow::Borrowed(doc));
    }
    let text = read(path)?;
    crate::parse_doc(&text).map(std::borrow::Cow::Owned).map_err(|error| {
        if serde_json::from_str::<DrawingFile>(&text).is_ok() {
            format!("{}: drawing-to-drawing references are unsupported", path.display())
        } else {
            format!("{}: {error}", path.display())
        }
    })
}

fn model_graph(path: &Path, level: Option<&str>, lookup: &Lookup<'_>) -> Result<Graph, String> {
    if let Some(doc) = lookup(path) {
        return crate::build_doc(path, level, doc);
    }
    let text = read(path)?;
    build_graph(path, level, &text).map_err(|error| {
        if serde_json::from_str::<DrawingFile>(&text).is_ok() {
            format!("{}: drawing-to-drawing references are unsupported", path.display())
        } else {
            error
        }
    })
}

impl ViewSource {
    /// Evaluate one configuration, offering body outputs in reverse construction order and the
    /// work planes in the same pass.
    pub fn choices(drawing: &Path, model: &Path, doc: &crate::levels::Doc, level: Option<&str>) -> Result<ViewChoices, String> {
        let document = relative_path(drawing, model)?;
        check_path(drawing, &document)?;
        let graph = crate::build_doc(model, level, doc)?;
        let evaluation = Evaluator::default().evaluate(&graph);
        let mut outputs = Vec::new();
        let mut planes = Vec::new();
        for (node, result) in graph.nodes().iter().zip(evaluation.results) {
            let Ok(value) = result else { continue };
            if let Some(plane) = value.plane() {
                planes.push(ViewChoicePlane {
                    name: node.name.clone(),
                    reference: ViewReference(node.id),
                    direction: ProjectionDirection::from_plane(plane),
                    plane: *plane,
                });
            }
            if value.body().is_some() {
                let source =
                    Self { document: document.clone(), level: level.map(str::to_owned), output: ViewReference(node.id), occurrences: Vec::new() };
                outputs.push((node.name.clone(), source, value));
            }
        }
        outputs.reverse();
        Ok(ViewChoices { outputs, planes })
    }

    /// Sketch features of one configuration offered for a linked sketch view (D481). Building the
    /// graph does not evaluate bodies.
    pub fn sketch_choices(drawing: &Path, model: &Path, doc: &crate::levels::Doc, level: Option<&str>) -> Result<Vec<SketchChoice>, String> {
        let document = relative_path(drawing, model)?;
        check_path(drawing, &document)?;
        let graph = crate::build_doc(model, level, doc)?;
        let values = parameter_values(graph.parameters());
        let lookup = |name: &str| values.get(name).cloned().unwrap_or_else(|| Err(mcadr_math::expr::ExprError::Unknown(name.into())));
        let mut sketches = Vec::new();
        for node in graph.nodes() {
            if !matches!(node.op, Op::Sketch { .. }) {
                continue;
            }
            if node.enabled.resolve(&lookup).is_ok_and(|value| value == 0.0) {
                continue;
            }
            sketches.push(SketchChoice { name: node.name.clone(), reference: ViewReference(node.id) });
        }
        Ok(sketches)
    }

    /// Sheet-metal body outputs and enabled unfold (`Op::Unfold`) features of one configuration
    /// offered for a flat pattern view.
    pub fn flat_choices(drawing: &Path, model: &Path, doc: &crate::levels::Doc, level: Option<&str>) -> Result<Vec<FlatChoice>, String> {
        let document = relative_path(drawing, model)?;
        check_path(drawing, &document)?;
        let graph = crate::build_doc(model, level, doc)?;
        let evaluation = Evaluator::default().evaluate(&graph);
        let project = crate::workspace::project_root(model);
        let mut names = crate::session::output_of(doc, level, &graph);
        for (ix, node) in graph.nodes().iter().enumerate() {
            if !matches!(node.op, Op::Unfold { .. }) {
                continue;
            }
            if !matches!(evaluation.results[ix].as_ref(), Ok(value) if matches!(value.as_ref(), mcadr_ops::Value::Flat(_))) {
                continue;
            }
            if !names.iter().any(|n| n == &node.name) {
                names.push(node.name.clone());
            }
        }
        let mut flats = Vec::new();
        for name in names {
            let Some(ix) = graph.find(&name) else { continue };
            let Ok(flat) = crate::session::flat_of_in_graph(doc, level, project.as_deref(), &graph, &evaluation, ix, None) else { continue };
            let node = &graph.nodes()[ix as usize];
            let source =
                Self { document: document.clone(), level: level.map(str::to_owned), output: ViewReference(node.id), occurrences: Vec::new() };
            flats.push(FlatChoice { name: node.name.clone(), source, size: [flat.size.x, flat.size.y] });
        }
        Ok(flats)
    }

    fn check_pdf(&self, level: Option<&str>) -> Result<(), String> {
        if !self.occurrences.is_empty() {
            return Err("occurrence paths are unsupported for PDF".into());
        }
        if level.is_some() && level != self.level.as_deref() {
            return Err("level conflicts with view source".into());
        }
        Ok(())
    }
}

impl Sources {
    fn root(&self, mut view: DimensionView) -> DimensionView {
        while let Some(parent) = self.parents.get(&view) {
            view = *parent;
        }
        view
    }
}

/// Reuse this session across edits. Missing models are reported per dependent view.
#[derive(Default)]
pub struct DrawingPreview {
    evaluator: Evaluator,
    cache: super::ProjectionCache,
    flat_bend_line_types: Option<(String, String)>,
    bending_config: mcadr_bends::PartBendingConfig,
}

pub struct PreviewResult {
    pub fonts: super::FontStore,
    pub pages: Vec<super::DrawingPage>,
    pub unavailable: BTreeMap<(String, DimensionView), String>,
    /// Unavailable linked sketch views by sheet name and sheet-view index (D481).
    pub unavailable_sketches: BTreeMap<(String, usize), String>,
    pub computed_projections: usize,
    pub reused_projections: usize,
}

#[derive(Default)]
struct Issues {
    views: BTreeMap<(String, DimensionView), String>,
    sketches: BTreeMap<(String, usize), String>,
}

impl DrawingPreview {
    /// Override flat-pattern bend-up and bend-down line types (e.g. `"dash_double_dot"`,
    /// `"dashed"`) from the engineer's Part → Flat pattern settings.
    pub fn set_flat_bend_line_types(&mut self, up: &str, down: &str) {
        self.flat_bend_line_types = Some((up.to_owned(), down.to_owned()));
    }

    /// Replaces the active bending equipment/tooling catalog and default rules used by bend tables
    /// and flat-pattern bend callouts during preview layout.
    pub fn set_bending_config(&mut self, config: mcadr_bends::PartBendingConfig) {
        self.bending_config = config;
    }

    /// Replace a moved model in all explicit views as one edit. Keep the
    /// original references if a configuration, support or annotation is lost.
    pub fn relink(&mut self, doc: &mut DrawingDocument, old: &Path, new: &Path) -> Result<PreviewResult, String> {
        self.relink_with(doc, old, new, &|_| None)
    }

    /// Validate the replacement against the same open models as the preview.
    pub fn relink_with(&mut self, doc: &mut DrawingDocument, old: &Path, new: &Path, lookup: &Lookup<'_>) -> Result<PreviewResult, String> {
        check_path(&doc.path, new)?;
        let legacy = doc.source() == Some(old);
        let mut candidate = doc.clone();
        if legacy {
            candidate.file.source = Some(new.to_path_buf());
        }
        let mut affected = BTreeSet::new();
        let mut affected_sketches = BTreeSet::new();
        for sheet in candidate.sheets_mut() {
            let mut fields = sheet.clone();
            let sources = take_sources(&mut fields, &doc.path)?;
            let name = fields.get("name").and_then(Value::as_str).ok_or("expected sheet name")?.to_owned();
            if let Some(data) = sheet.get_mut("metadata").and_then(|m| m.get_mut(VIEWS_KEY)).and_then(Value::as_array_mut) {
                for (item, &key) in data.iter_mut().zip(&sources.keys) {
                    if sources.roots[&sources.root(key)].document == old {
                        affected.insert((name.clone(), key));
                        if sources.roots.contains_key(&key) {
                            item["source"]["document"] = serde_json::to_value(new).map_err(|e| e.to_string())?;
                        }
                    }
                }
            }
            if let Some(items) = sheet.get_mut("metadata").and_then(|m| m.get_mut(SKETCH_VIEWS_KEY)).and_then(Value::as_array_mut) {
                for (index, item) in items.iter_mut().enumerate() {
                    if item.get("document").and_then(Value::as_str).is_some_and(|document| Path::new(document) == old) {
                        affected_sketches.insert((name.clone(), index));
                        item["document"] = serde_json::to_value(new).map_err(|e| e.to_string())?;
                    }
                }
            }
            if let Some(document) = sheet
                .get_mut("metadata")
                .and_then(|m| m.get_mut(FLAT_KEY))
                .and_then(Value::as_object_mut)
                .and_then(|flat| flat.get_mut("source"))
                .and_then(Value::as_object_mut)
                .and_then(|source| source.get_mut("document"))
                && document.as_str().is_some_and(|d| Path::new(d) == old)
            {
                affected.insert((name.clone(), DimensionView::Flat));
                *document = serde_json::to_value(new).map_err(|e| e.to_string())?;
            }
        }
        if !legacy && affected.is_empty() && affected_sketches.is_empty() {
            return Err(format!("no views reference {}", old.display()));
        }
        let result = self.render_with(&candidate, lookup)?;
        for (sheet, key) in &affected {
            if let Some(reason) = result.unavailable.get(&(sheet.clone(), *key)) {
                return Err(reason.clone());
            }
            let page = result.pages.iter().find(|p| p.name == *sheet).ok_or_else(|| format!("cannot verify disabled sheet {sheet}"))?;
            if page.lost_supports.contains_key(key) || page.lost_dimensions().any(|d| d.view() == *key) {
                return Err(format!("{sheet} {key:?}: lost support or dimension"));
            }
        }
        for (sheet, index) in &affected_sketches {
            if let Some(reason) = result.unavailable_sketches.get(&(sheet.clone(), *index)) {
                return Err(reason.clone());
            }
        }
        *doc = candidate;
        Ok(result)
    }

    pub fn render(&mut self, doc: &DrawingDocument) -> Result<PreviewResult, String> {
        self.render_with(doc, &|_| None)
    }

    /// Use an open document for each matching source, falling back to disk.
    pub fn render_with(&mut self, doc: &DrawingDocument, lookup: &Lookup<'_>) -> Result<PreviewResult, String> {
        doc.validate()?;
        let project = crate::workspace::project_root(&doc.path);
        let fonts = super::FontStore::load_dirs(&crate::workspace::font_dirs(project.as_deref())?).map_err(|e| e.to_string())?;
        let mut issues = Issues::default();
        let (graph, mut models) = doc.clone().prepare_row(None, &self.evaluator, Some(&mut issues), lookup)?;
        models.flat_bend_line_types = self.flat_bend_line_types.clone();
        models.bending_config = self.bending_config.clone();
        models.property_context = Some(doc.build_property_context(&models, project.as_deref(), lookup));
        let evaluation = self.evaluator.evaluate(&graph);
        self.cache.computed = 0;
        self.cache.reused = 0;
        let pages = super::layout_sources(&graph, &evaluation, project.as_deref(), &BTreeMap::new(), &fonts, &models, None, &mut self.cache)?;
        Ok(PreviewResult {
            fonts,
            pages,
            unavailable: issues.views,
            unavailable_sketches: issues.sketches,
            computed_projections: self.cache.computed,
            reused_projections: self.cache.reused,
        })
    }
}

impl Models {
    fn resolve_output(&mut self, model: &ModelKey, id: mcadr_brep::TopoId, evaluator: &Evaluator, lookup: &Lookup<'_>) -> Result<u32, String> {
        let (graph, evaluation) = match self.loaded.entry(model.clone()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let graph = self.sketch_graphs.remove(model).unwrap_or_else(|| model_graph(&model.0, model.1.as_deref(), lookup))?;
                let evaluation = evaluator.evaluate(&graph);
                entry.insert((graph, evaluation))
            }
        };
        let output =
            graph.nodes().iter().position(|node| node.id == id).ok_or_else(|| format!("{}: missing view output {id:?}", model.0.display()))?;
        evaluation.results[output]
            .as_ref()
            .map_err(|e| format!("{}: {e}", model.0.display()))?
            .body()
            .ok_or_else(|| format!("{}: expected body {id:?}", model.0.display()))?;
        Ok(output as u32)
    }

    fn resolve_flat(
        &mut self,
        model: &ModelKey,
        id: mcadr_brep::TopoId,
        evaluator: &Evaluator,
        lookup: &Lookup<'_>,
    ) -> Result<(u32, std::sync::Arc<mcadr_ops::Flat>, std::sync::Arc<crate::levels::Doc>), String> {
        let project = crate::workspace::project_root(&model.0);
        let doc = load_model_doc(&model.0, lookup)?;
        let (graph, evaluation) = match self.loaded.entry(model.clone()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let graph = match self.sketch_graphs.remove(model) {
                    Some(result) => result?,
                    None => crate::build_doc(&model.0, model.1.as_deref(), &doc)?,
                };
                let evaluation = evaluator.evaluate(&graph);
                entry.insert((graph, evaluation))
            }
        };
        let output =
            graph.nodes().iter().position(|node| node.id == id).ok_or_else(|| format!("{}: missing flat output {id:?}", model.0.display()))?;
        let node = &graph.nodes()[output];
        if matches!(node.op, Op::Unfold { .. }) {
            let value = evaluation.results[output].as_ref().map_err(|e| format!("{}: {e}", model.0.display()))?;
            if !matches!(value.as_ref(), mcadr_ops::Value::Flat(_)) {
                return Err(format!("{}: expected enabled unfold `{}`", model.0.display(), node.name));
            }
        }
        let flat = crate::session::flat_of_in_graph(&doc, model.1.as_deref(), project.as_deref(), graph, evaluation, output as u32, None)
            .map_err(|e| format!("{}: {e}", model.0.display()))?;
        Ok((output as u32, flat, std::sync::Arc::new(doc.into_owned())))
    }

    pub(super) fn has_sheet(&self, name: &str) -> bool {
        self.sheets.contains_key(name)
    }
}

impl DrawingDocument {
    fn into_row(self, level: Option<&str>, evaluator: &Evaluator) -> Result<(Graph, Models), String> {
        self.prepare_row(level, evaluator, None, &|_| None)
    }

    fn prepare_row(
        mut self,
        level: Option<&str>,
        evaluator: &Evaluator,
        mut issues: Option<&mut Issues>,
        lookup: &Lookup<'_>,
    ) -> Result<(Graph, Models), String> {
        let mut models = Models { sketches: self.file.sketches.clone(), ..Models::default() };
        let drawing_path = self.path.clone();
        if let Some(path) = self.source() {
            models.legacy = Some((self.path.with_file_name(path), level.map(str::to_owned)));
            let graph = self.resolve(level, lookup)?;
            for (index, sheet) in self.file.sheets.iter().enumerate() {
                let name = sheet["name"].as_str().ok_or("missing sheet name")?.to_owned();
                let linked = resolve_sheet_sketches(&drawing_path, index, &name, sheet, evaluator, &mut models, &mut issues, lookup)?;
                if !linked.is_empty() {
                    models.linked.insert(name.clone(), linked);
                }
                resolve_sheet_flat(&drawing_path, index, &name, sheet, level, evaluator, &mut models, &mut issues, lookup)?;
            }
            return Ok((graph, models));
        }
        for (index, sheet) in self.file.sheets.iter_mut().enumerate() {
            let name = sheet["name"].as_str().ok_or("missing sheet name")?.to_owned();
            let linked = resolve_sheet_sketches(&drawing_path, index, &name, sheet, evaluator, &mut models, &mut issues, lookup)?;
            if !linked.is_empty() {
                models.linked.insert(name.clone(), linked);
            }
            resolve_sheet_flat(&drawing_path, index, &name, sheet, level, evaluator, &mut models, &mut issues, lookup)?;
            let sources = take_sources(sheet, &drawing_path)?;
            if sources.roots.is_empty() {
                continue;
            }
            let mut groups = BTreeMap::<(ModelKey, u32), Vec<Value>>::new();
            let mut outputs = BTreeMap::new();
            for (root, source) in &sources.roots {
                let key = (drawing_path.with_file_name(&source.document), source.level.clone());
                let resolved = source.check_pdf(level).and_then(|()| models.resolve_output(&key, source.output.0, evaluator, lookup));
                outputs.insert(*root, resolved.map(|ix| (key, ix)));
            }
            let data = sheet.get_mut("metadata").and_then(|m| m.get_mut(VIEWS_KEY)).and_then(Value::as_array_mut).ok_or("missing views")?;
            for (value, &view) in std::mem::take(data).into_iter().zip(&sources.keys) {
                match &outputs[&sources.root(view)] {
                    Ok(key) => groups.entry(key.clone()).or_default().push(value),
                    Err(reason) => {
                        let Some(errors) = issues.as_deref_mut() else { return Err(format!("sheets[{index}] {view:?}: {reason}")) };
                        errors.views.insert((name.clone(), view), reason.clone());
                    }
                }
            }
            models
                .sheets
                .insert(name, groups.into_iter().map(|((model, output), views)| Group { model, output, views: Value::Array(views) }).collect());
        }
        Ok((attach_sheets(Graph::default(), self.file.sheets, BTreeMap::new())?, models))
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_sheet_sketches(
    drawing: &Path,
    index: usize,
    name: &str,
    sheet: &Sheet,
    evaluator: &Evaluator,
    models: &mut Models,
    issues: &mut Option<&mut Issues>,
    lookup: &Lookup<'_>,
) -> Result<Vec<LinkedSketch>, String> {
    let views = sheet_sketch_views(sheet).map_err(|e| format!("sheets[{index}]: {e}"))?;
    let mut out = Vec::with_capacity(views.len());
    for (position, view) in views.into_iter().enumerate() {
        view.validate().map_err(|e| format!("sheets[{index}]: sketch view {position}: {e}"))?;
        match models.resolve_sketch(drawing, &view, evaluator, lookup) {
            Ok(data) => out.push(LinkedSketch { view, data }),
            Err(reason) => {
                let reason = format!("sketch view {position}: {reason}");
                if let Some(issues) = issues.as_deref_mut() {
                    issues.sketches.insert((name.to_owned(), position), reason);
                } else {
                    return Err(format!("sheets[{index}] {reason}"));
                }
            }
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn resolve_sheet_flat(
    drawing: &Path,
    index: usize,
    name: &str,
    sheet: &Sheet,
    level: Option<&str>,
    evaluator: &Evaluator,
    models: &mut Models,
    issues: &mut Option<&mut Issues>,
    lookup: &Lookup<'_>,
) -> Result<(), String> {
    let Some(flat) = sheet_flat(sheet).map_err(|e| format!("sheets[{index}]: {e}"))? else {
        return Ok(());
    };
    check_path(drawing, &flat.source.document).and_then(|()| flat.validate()).map_err(|e| format!("sheets[{index}]: flat view: {e}"))?;
    let key = (drawing.with_file_name(&flat.source.document), flat.source.level.clone());
    match flat.source.check_pdf(level).and_then(|()| models.resolve_flat(&key, flat.source.output.0, evaluator, lookup)) {
        Ok((output, computed, doc)) => {
            models.flats.insert(
                name.to_owned(),
                FlatEntry {
                    model: key,
                    output,
                    flat: computed,
                    doc,
                    origin: flat.origin,
                    scale: flat.scale,
                    rotated_90: flat.rotated_90,
                    breaks: flat.breaks,
                },
            );
        }
        Err(reason) => {
            if let Some(errors) = issues.as_deref_mut() {
                errors.views.insert((name.to_owned(), DimensionView::Flat), reason);
            } else {
                return Err(format!("sheets[{index}] flat: {reason}"));
            }
        }
    }
    Ok(())
}

pub(super) fn load_row(path: &Path, level: Option<&str>, evaluator: &Evaluator) -> Result<(Graph, Models), String> {
    match parse_row(path, level)? {
        Row::Model(graph) => Ok((graph, Models::default())),
        Row::Drawing(doc) => doc.into_row(level, evaluator).map_err(|e| format!("{}: {e}", path.display())),
    }
}

enum Row {
    Model(Graph),
    Drawing(DrawingDocument),
}
/// Build one PDF row from an independent drawing or a legacy model with embedded sheets.
pub fn load_pdf_graph(path: &Path, level: Option<&str>) -> Result<Graph, String> {
    match parse_row(path, level)? {
        Row::Model(graph) => Ok(graph),
        Row::Drawing(doc) => doc.resolve(level, &|_| None).map_err(|e| format!("{}: {e}", path.display())),
    }
}

fn parse_row(path: &Path, level: Option<&str>) -> Result<Row, String> {
    let text = read(path)?;
    // Keep the legacy model path single-pass. Only a drawing needs a second
    // parse, and its file contains no source geometry.
    match build_graph(path, level, &text) {
        Ok(graph) => Ok(Row::Model(graph)),
        Err(model_error) => {
            let Ok(drawing) = serde_json::from_str::<DrawingFile>(&text) else {
                return Err(model_error);
            };
            DrawingDocument::new(path, drawing).map(Row::Drawing)
        }
    }
}

// Source selection is by graph output, independent of the producing operation.
fn attach_sheets(mut graph: Graph, sheets: Vec<Sheet>, outputs: BTreeMap<usize, ViewReference>) -> Result<Graph, String> {
    if graph.nodes().iter().any(|node| matches!(node.op, Op::DrawingSheet { .. })) {
        return Err("source contains embedded sheets".into());
    }
    let model_len = graph.nodes().len();
    let local_keys: BTreeSet<_> = sheets
        .iter()
        .flat_map(|sheet| {
            [sheet.get("name").and_then(Value::as_str), sheet.get("title").and_then(Value::as_str).map(str::trim)]
                .into_iter()
                .flatten()
                .map(str::to_owned)
        })
        .collect();
    let mut aliases = BTreeMap::<String, String>::new();
    for (index, mut sheet) in sheets.into_iter().enumerate() {
        let name = sheet["name"].as_str().ok_or("expected sheet name")?.to_owned();
        if let Some(inputs) = sheet.get_mut("inputs").and_then(Value::as_array_mut) {
            let count = inputs.len();
            for (position, input) in inputs.iter_mut().enumerate() {
                let key = input.as_str().ok_or("expected input name")?;
                let model = graph.find(key).is_some_and(|ix| (ix as usize) < model_len);
                if position == 0
                    && let Some(alias) = aliases.get(key)
                {
                    if count == 1 && model {
                        return Err(format!("sheets[{index}]: ambiguous input `{key}`"));
                    }
                    *input = Value::String(alias.clone());
                } else if !model || (position == 0 && count == 2) {
                    return Err(format!("sheets[{index}]: unknown input `{key}`"));
                }
            }
        }
        if let Some(output) = outputs.get(&index) {
            let node = graph.nodes()[..model_len]
                .iter()
                .find(|n| n.id == output.0)
                .ok_or_else(|| format!("sheets[{index}]: missing view output {:?}", output.0))?;
            sheet
                .entry("inputs")
                .or_insert_with(|| Value::Array(vec![]))
                .as_array_mut()
                .ok_or("expected sheet inputs")?
                .push(Value::String(node.name.clone()));
        }
        // Aliases exist only in the combined graph, never in the saved file.
        for field in ["name", "title"] {
            if let Some(Value::String(value)) = sheet.get_mut(field) {
                if field == "title" {
                    *value = value.trim().to_owned();
                }
                let taken = |key: &str| graph.find(key).is_some() || graph.nodes().iter().any(|node| node.title.as_deref() == Some(key));
                if taken(value) {
                    loop {
                        value.insert_str(0, "sheet:");
                        if !local_keys.contains(value) && !taken(value) {
                            break;
                        }
                    }
                }
            }
        }
        let ix = add_feature(&mut graph, sheet).map_err(|e| format!("sheets[{index}]: {e}"))?;
        aliases.insert(name, graph.nodes()[ix as usize].name.clone());
    }
    Ok(graph)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    use serde_json::json;

    use super::super::BEND_LS_CALLOUT_KEY;

    #[test]
    fn partial_preview_relinks_and_only_reprojects_changed_inputs() {
        use super::super::{PdfOverrides, write_pdf_files};
        let dir = std::env::temp_dir().join(format!("mcadr-view-relink-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants");
        for file in ["a.json", "b.json", "example.drawing.json"] {
            fs::copy(fixtures.join(file), dir.join(file)).unwrap();
        }
        let path = dir.join("example.drawing.json");
        let mut doc = DrawingDocument::open(&path).unwrap();
        let mut preview = DrawingPreview::default();
        let first = preview.render(&doc).unwrap();
        assert_eq!((first.computed_projections, first.reused_projections), (5, 2));
        let meta = &mut doc.sheets_mut()[1]["metadata"];
        meta[VIEWS_KEY].as_array_mut().unwrap().reverse();
        doc.save().unwrap();
        let mut doc = DrawingDocument::open(&path).unwrap();
        let unchanged = preview.render(&doc).unwrap();
        assert_eq!((unchanged.computed_projections, unchanged.reused_projections), (0, 7));
        let labels = |result: &PreviewResult, values: [&str; 2]| {
            let page = &result.pages[1];
            assert!(page.unresolved_dimensions.is_empty());
            for (i, value) in values.into_iter().enumerate() {
                assert!(page.sheet.texts.iter().any(|t| t.text == value && (t.anchor[0] < 110.) == (i == 0)), "missing {value}");
            }
        };
        labels(&unchanged, ["15", "30"]);
        let model = dir.join("a.json");
        let mut data: Value = serde_json::from_str(&read(&model).unwrap()).unwrap();
        data["levels"]["01"]["parameters"]["height"] = json!(18);
        let open = crate::parse_doc(&data.to_string()).unwrap();
        let live = preview.render_with(&doc, &|path| (path == model).then_some(&open)).unwrap();
        labels(&live, ["18", "30"]);
        assert_eq!((live.computed_projections, live.reused_projections), (2, 5));
        labels(&preview.render(&doc).unwrap(), ["15", "30"]);
        fs::write(&model, data.to_string()).unwrap();
        let changed = preview.render(&doc).unwrap();
        // Saving the same geometry reuses the projections from the open model.
        assert_eq!((changed.computed_projections, changed.reused_projections), (0, 7));
        labels(&changed, ["18", "30"]);
        fs::rename(&model, dir.join("moved.json")).unwrap();
        let offline = preview.render(&doc).unwrap();
        assert_eq!(offline.unavailable.len(), 6);
        assert!(offline.pages[0].views.is_empty());
        assert_eq!(offline.pages[1].views[0].key(), DimensionView::Instance(5));
        assert_eq!(offline.pages[1].lost_dimensions().count(), 2);
        assert!(offline.pages[1].sheet.texts.iter().any(|t| t.text == "25*"));
        let pdf = dir.join("example.pdf");
        let export = || write_pdf_files([path.as_path()], None, None, &pdf, PdfOverrides::default());
        assert!(export().unwrap_err().contains("a.json"));
        let old = Path::new("a.json");
        assert!(preview.relink(&mut doc, old, Path::new("b.json")).is_err());
        assert_eq!(doc.view_source(0, DimensionView::Top).unwrap().unwrap().document, old);
        let restored = preview.relink(&mut doc, old, Path::new("moved.json")).unwrap();
        assert!(restored.unavailable.is_empty());
        labels(&restored, ["18", "30"]);
        doc.save().unwrap();
        assert_eq!(export().unwrap(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn view_move_label_scale_and_undo_reuse_projection_geometry() {
        let dir = temp_dir("incremental-view-layout");
        let model = dir.join("part.json");
        let model_text = json!({
            "format": "mcadr/1",
            "features": [{"name": "body", "op": "prism", "polygon": [[0, 0], [40, 0], [40, 20], [0, 20]], "z0": 0, "z1": 10}]
        })
        .to_string();
        fs::write(&model, &model_text).unwrap();
        let path = dir.join("drawing.drawing.json");
        let drawing = json!({
            "format": "mcadr-drawing/1",
            "source": "part.json",
            "sheets": [{
                "name": "sheet", "op": "drawing_sheet", "inputs": ["body"], "standard": "ESKD", "format": "A4",
                "metadata": {(VIEWS_KEY): [
                    {"direction": "front", "origin": [50, 200], "scale": 1},
                    {"direction": "top", "parent": "front", "origin": [50, 130], "scale": 1}
                ]}
            }]
        });
        fs::write(&path, serde_json::to_string_pretty(&drawing).unwrap()).unwrap();
        let doc = DrawingDocument::open(&path).unwrap();
        let mut preview = DrawingPreview::default();
        let first = preview.render(&doc).unwrap();
        assert_eq!((first.computed_projections, first.reused_projections), (3, 0));

        let mut moved = doc.clone();
        {
            let views = moved.sheets_mut()[0]["metadata"][VIEWS_KEY].as_array_mut().unwrap();
            views[0]["origin"] = json!([55, 205]);
            views[1]["origin"] = json!([55, 135]);
        }
        let moved_result = preview.render(&moved).unwrap();
        assert_eq!((moved_result.computed_projections, moved_result.reused_projections), (0, 3), "moving a view re-projects");

        let mut labelled = moved.clone();
        labelled.sheets_mut()[0].insert("properties".into(), json!({"title": "Новая надпись"}));
        let labelled_result = preview.render(&labelled).unwrap();
        assert_eq!((labelled_result.computed_projections, labelled_result.reused_projections), (0, 3), "editing a label re-projects");

        let mut scaled = labelled.clone();
        for view in scaled.sheets_mut()[0]["metadata"][VIEWS_KEY].as_array_mut().unwrap() {
            view["scale"] = json!(2.0);
        }
        let scaled_result = preview.render(&scaled).unwrap();
        assert_eq!((scaled_result.computed_projections, scaled_result.reused_projections), (0, 3), "changing a view scale re-projects");

        // Changing the source to another body computes only the views that use it; returning to
        // the old source (undo) reuses the geometry retained by the content-keyed cache.
        let mut changed_json: Value = serde_json::from_str(&model_text).unwrap();
        changed_json["features"][0]["z1"] = json!(15);
        let changed_doc = crate::parse_doc(&changed_json.to_string()).unwrap();
        let original_doc = crate::parse_doc(&model_text).unwrap();
        let changed = preview.render_with(&scaled, &|path| (path == model).then_some(&changed_doc)).unwrap();
        assert_eq!((changed.computed_projections, changed.reused_projections), (3, 0));
        let restored = preview.render_with(&scaled, &|path| (path == model).then_some(&original_doc)).unwrap();
        assert_eq!(
            (restored.computed_projections, restored.reused_projections),
            (0, 3),
            "undoing the source change reuses the previous projection geometry"
        );

        let mut session = DrawingSession::open(&path).unwrap();
        session
            .edit(|doc| {
                let views = doc.sheets_mut()[0]["metadata"][VIEWS_KEY].as_array_mut().unwrap();
                views[0]["origin"] = json!([60, 210]);
                Ok(())
            })
            .unwrap();
        let edited = preview.render(session.doc()).unwrap();
        assert_eq!((edited.computed_projections, edited.reused_projections), (0, 3));
        session.undo().unwrap();
        let undone = preview.render(session.doc()).unwrap();
        assert_eq!((undone.computed_projections, undone.reused_projections), (0, 3), "drawing undo reuses geometry");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn projection_geometry_reused_between_sheets_and_documents() {
        let dir = temp_dir("projection-reuse-sheets-documents");
        fs::write(
            dir.join("part.json"),
            json!({"format":"mcadr/1","features":[{"name":"body","op":"prism","polygon":[[0,0],[30,0],[30,20],[0,20]],"z0":0,"z1":5}]}).to_string(),
        )
        .unwrap();
        let drawing = json!({
            "format": "mcadr-drawing/1",
            "source": "part.json",
            "sheets": [
                {"name": "first", "op": "drawing_sheet", "inputs": ["body"], "standard": "ESKD", "format": "A4"},
                {"name": "second", "op": "drawing_sheet", "inputs": ["first", "body"], "standard": "ESKD", "format": "A4"}
            ]
        });
        let first = dir.join("first.drawing.json");
        let second = dir.join("second.drawing.json");
        for path in [&first, &second] {
            fs::write(path, serde_json::to_string_pretty(&drawing).unwrap()).unwrap();
        }
        let mut preview = DrawingPreview::default();
        let doc = DrawingDocument::open(&first).unwrap();
        let reused = preview.render(&doc).unwrap();
        assert_eq!((reused.computed_projections, reused.reused_projections), (3, 3), "the second sheet reuses the first sheet's geometry");
        let other = DrawingDocument::open(&second).unwrap();
        let shared = preview.render(&other).unwrap();
        assert_eq!((shared.computed_projections, shared.reused_projections), (0, 6), "another document reuses the same geometry");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn independent_variants_share_one_sheet_and_reuse_models_across_sheets() {
        use super::super::{FontStore, Geometry, layout_sources};
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let evaluator = Evaluator::default();
        let fonts = FontStore::load_dirs(&crate::workspace::font_dirs(None).unwrap()).unwrap();
        for reverse in [false, true] {
            let mut doc = DrawingDocument::open(&path).unwrap();
            if reverse {
                doc.sheets_mut()[1]["metadata"][VIEWS_KEY].as_array_mut().unwrap().reverse();
            }
            let (graph, models) = doc.into_row(None, &evaluator).unwrap();
            assert_eq!(models.loaded.len(), 3);
            let pages = layout_sources(
                &graph,
                &evaluator.evaluate(&graph),
                None,
                &BTreeMap::new(),
                &fonts,
                &models,
                None,
                &mut super::super::ProjectionCache::default(),
            )
            .unwrap();
            assert_eq!(pages.len(), 2);
            assert_eq!(pages[0].views.len(), 2);
            let page = &pages[1];
            assert_eq!(page.dimension_views.len(), 5);
            let span = |id, axis: usize| {
                let (_, range) = page.dimensions.contour_views.iter().find(|(v, _)| *v == DimensionView::Instance(id)).unwrap();
                let mut lo = f64::INFINITY;
                let mut hi = f64::NEG_INFINITY;
                for (stroke, _) in &page.dimensions.contours[range.clone()] {
                    if let Geometry::Line { from, to } = stroke.geometry {
                        lo = lo.min(from[axis]).min(to[axis]);
                        hi = hi.max(from[axis]).max(to[axis]);
                    }
                }
                hi - lo
            };
            assert_eq!([span(1, 1), span(2, 1), span(3, 0), span(4, 0), span(5, 0)], [15., 30., 60., 60., 40.]);
        }
    }

    #[test]
    fn view_source_survives_offline_edits_and_reordering() {
        let dir = std::env::temp_dir().join(format!("mcadr-view-source-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("drawing.json");
        let mut model = json!({"format":"mcadr/1","levels":{"small":{"part":"base","parameters":{"width":12}}},"features":[
            {"name":"base","op":"prism","polygon":[[0,0],[30,0],[30,20],[0,20]],"z0":0,"z1":5},
            {"name":"pin","op":"prism","polygon":[[0,0],[4,0],[4,4],[0,4]],"z0":0,"z1":10}
        ]});
        let output = ViewReference(crate::parse(&model.to_string()).unwrap().nodes()[0].id);
        let source = json!({"document":"part.json","level":"small","output":output});
        let drawing = json!({"format":"mcadr-drawing/1","sheets":[
            {"name":"sheet","op":"drawing_sheet","standard":"ESKD","format":"A4","metadata":{"drawing.views":[
                {"direction":"top","origin":[50.,120.],"scale":1.,"parent":"front"},
                {"direction":"front","origin":[50.,200.],"scale":1.,"source":source}
            ]}}
        ]});
        fs::write(&path, drawing.to_string()).unwrap();
        let mut doc = DrawingDocument::open(&path).unwrap();
        let inherited = doc.view_source(0, DimensionView::Top).unwrap().unwrap();
        assert_eq!(serde_json::to_value(inherited).unwrap(), source);
        doc.save().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&read(&path).unwrap()).unwrap(), drawing);
        model["features"][0]["title"] = json!("Renamed");
        model["features"].as_array_mut().unwrap().reverse();
        let part = dir.join("part.json");
        fs::write(&part, model.to_string()).unwrap();
        let graph = load_pdf_graph(&path, None).unwrap();
        assert_eq!(graph.parameters()["width"], mcadr_math::expr::Num::Value(12.));
        let evaluation = Evaluator::default().evaluate(&graph);
        let (pages, _) = super::super::document_pages(&graph, &evaluation, None).unwrap();
        assert_eq!(pages[0].body_name.as_deref(), Some("base"));
        assert_eq!(pages[0].views.len(), 2);
        assert!(doc.pdf_graph(Some("other")).unwrap_err().contains("conflicts"));
        model["features"][1]["name"] = json!("replacement");
        fs::write(&part, model.to_string()).unwrap();
        assert!(doc.pdf_graph(None).unwrap_err().contains("missing view output"));
        doc.sheets_mut()[0]["metadata"][VIEWS_KEY][0]["source"] = source;
        assert!(doc.save().unwrap_err().contains("inherit"));
        doc.sheets_mut()[0]["metadata"][VIEWS_KEY][0].as_object_mut().unwrap().remove("source");
        doc.sheets_mut()[0]["metadata"][VIEWS_KEY][1]["source"]["occurrences"] = json!([output]);
        doc.save().unwrap();
        assert!(DrawingDocument::open(&path).unwrap().pdf_graph(None).unwrap_err().contains("occurrence"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn offline_round_trip_preserves_names_and_resolves_collisions_only_for_pdf() {
        let dir = std::env::temp_dir().join(format!("mcadr-offline-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("drawing.json");
        let mut expected = json!({"format":"mcadr-drawing/1","source":"model.json","sheets":[
            {"name":"flange","op":"drawing_sheet","inputs":["flange"],"standard":"ESKD","format":"A4"},
            {"name":"next","op":"drawing_sheet","inputs":["flange","flange"],"standard":"ESKD","format":"A4"}
        ]});
        fs::write(&path, expected.to_string()).unwrap();
        let mut doc = DrawingDocument::open(&path).unwrap();
        assert!(doc.pdf_graph(None).unwrap_err().contains("model.json"));
        doc.sheets_mut()[0].insert("format".into(), json!("A3"));
        doc.save().unwrap();
        expected["sheets"][0]["format"] = json!("A3");
        let mut doc = DrawingDocument::open(&path).unwrap();
        fs::write(dir.join("model.json"), include_str!("../../../../tests/models/flange.json")).unwrap();
        let graph = doc.pdf_graph(None).unwrap();
        let evaluation = Evaluator::default().evaluate(&graph);
        let (pages, _) = super::super::document_pages(&graph, &evaluation, None).unwrap();
        assert_eq!(pages.len(), 2);
        assert!(pages.iter().all(|page| page.body_name.as_deref() == Some("flange")));
        doc.save().unwrap();
        doc.sheets_mut()[1].insert("inputs".into(), json!(["flange"]));
        assert!(doc.pdf_graph(None).unwrap_err().contains("ambiguous"));
        doc.sheets_mut()[1].insert("op".into(), json!("prism"));
        assert!(doc.save().is_err());
        assert_eq!(serde_json::from_str::<Value>(&read(&path).unwrap()).unwrap(), expected);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drawing_sources_cannot_form_cycles() {
        let dir = std::env::temp_dir().join(format!("mcadr-cycle-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, source: &str| {
            let mut file: Value = serde_json::from_str(include_str!("../../../../tests/drawings/standalone.drawing.json")).unwrap();
            file["source"] = json!(source);
            fs::write(dir.join(name), file.to_string()).unwrap();
        };
        let path = dir.join("a.json");
        write("a.json", "a.json");
        assert!(load_pdf_graph(&path, None).unwrap_err().contains("circular"));
        write("a.json", "b.json");
        write("b.json", "a.json");
        assert!(load_pdf_graph(&path, None).unwrap_err().contains("drawing-to-drawing"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_standalone_sheet_needs_no_model() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/standalone.drawing.json");
        let graph = load_pdf_graph(&path, None).unwrap();
        assert_eq!(graph.nodes().len(), 1);
        let evaluation = Evaluator::default().evaluate(&graph);
        let (pages, _) = super::super::document_pages(&graph, &evaluation, None).unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].body_name.is_none());
    }

    #[test]
    fn sheets_select_independent_outputs_of_one_source() {
        let graph = crate::parse(
            r#"{"format":"mcadr/1","features":[
            {"name":"base","op":"prism","polygon":[[0,0],[30,0],[30,20],[0,20]],"z0":0,"z1":5},
            {"name":"pin","op":"prism","polygon":[[0,0],[4,0],[4,4],[0,4]],"z0":0,"z1":10}
        ]}"#,
        )
        .unwrap();
        let sheets = serde_json::from_value(json!([
            {"name":"one","op":"drawing_sheet","inputs":["base"],"standard":"ESKD","format":"A4"},
            {"name":"two","op":"drawing_sheet","inputs":["one","pin"],"standard":"ESKD","format":"A4"}
        ]))
        .unwrap();
        let graph = attach_sheets(graph, sheets, BTreeMap::new()).unwrap();
        let evaluation = Evaluator::default().evaluate(&graph);
        let (pages, _) = super::super::document_pages(&graph, &evaluation, None).unwrap();
        assert_eq!(pages.iter().map(|page| page.body_name.as_deref()).collect::<Vec<_>>(), [Some("base"), Some("pin")]);
    }

    #[test]
    fn relink_replaces_a_legacy_document_source_only_when_it_renders() {
        let dir = temp_dir("legacy-relink");
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&drawings).unwrap();
        let model = include_str!("../../../../tests/models/flange.json");
        fs::write(models.join("flange.json"), model).unwrap();
        fs::write(models.join("moved.json"), model).unwrap();
        let path = drawings.join("flange.drawing.json");
        fs::write(&path, include_str!("../../../../tests/drawings/flange.drawing.json")).unwrap();
        let old = Path::new("../models/flange.json");
        let moved = Path::new("../models/moved.json");
        let mut doc = DrawingDocument::open(&path).unwrap();
        let mut preview = DrawingPreview::default();
        assert_eq!(preview.render(&doc).unwrap().pages.len(), 1);

        let missing = Path::new("../models/missing.json");
        let error = preview.relink(&mut doc, old, missing).err().expect("a missing model fails");
        assert!(!error.is_empty());
        assert_eq!(doc.source(), Some(old), "a failed relink leaves the source as it was");

        let result = preview.relink(&mut doc, old, moved).unwrap();
        assert_eq!(result.pages.len(), 1);
        assert_eq!(doc.source(), Some(moved));
        assert!(preview.relink(&mut doc, old, Path::new("../models/flange.json")).is_err(), "the old source is gone");
        assert_eq!(doc.source(), Some(moved));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn separate_flange_drawings_preserve_pdf_and_source() {
        let dir = std::env::temp_dir().join(format!("mcadr-drawing-source-{}", std::process::id()));
        fs::create_dir_all(dir.join("sheets")).unwrap();
        let original = include_str!("../../../../tests/models/drawing-flange.json");
        let mut model: Value = serde_json::from_str(original).unwrap();
        let sheet = model["features"].as_array_mut().unwrap().pop().unwrap();
        let part = dir.join("part.json");
        let legacy = dir.join("legacy.json");
        fs::write(&legacy, original).unwrap();
        let bytes = serde_json::to_vec(&model).unwrap();
        fs::write(&part, &bytes).unwrap();
        let first = dir.join("sheets/first.json");
        let second = dir.join("sheets/second.json");
        let mut drawing = json!({"format":"mcadr-drawing/1","source":"../part.json","sheets":[sheet]});
        fs::write(&first, drawing.to_string()).unwrap();
        drawing["sheets"][0]["format"] = json!("A3");
        fs::write(&second, drawing.to_string()).unwrap();
        let pdf = |path: &Path| {
            let graph = load_pdf_graph(path, None).unwrap();
            let evaluation = Evaluator::default().evaluate(&graph);
            let output = path.with_extension("pdf");
            assert_eq!(super::super::write_pdf(&graph, &evaluation, None, &output).unwrap(), 1);
            fs::read(output).unwrap()
        };
        assert_eq!(pdf(&first), pdf(&legacy));
        assert_ne!(pdf(&first), pdf(&second));
        assert_eq!(fs::read(&part).unwrap(), bytes);
        for (field, value, reason) in [("op", json!("extrude"), "expected drawing_sheet"), ("inputs", json!(["lost"]), "unknown input")] {
            let mut invalid = drawing.clone();
            invalid["sheets"][0][field] = value;
            fs::write(&second, invalid.to_string()).unwrap();
            assert!(load_pdf_graph(&second, None).unwrap_err().contains(reason));
        }
        fs::rename(&part, dir.join("moved.json")).unwrap();
        assert!(load_pdf_graph(&first, None).unwrap_err().contains("part.json"));
        fs::remove_dir_all(dir).unwrap();
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mcadr-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn drawing_session_new_empty_saves_and_opens_round_trip() {
        let dir = temp_dir("drawing-session-empty");
        let path = dir.join("drawing.drawing.json");
        let direct = DrawingDocument::new_empty(&dir.join("direct.json")).unwrap();
        assert_eq!(direct.sheets().len(), 1);
        assert!(!dir.join("direct.json").exists());

        let mut session = DrawingSession::new_empty(&path).unwrap();
        assert!(!path.exists());
        let sheet = &session.doc().sheets()[0];
        assert_eq!(sheet["name"], json!("sheet"));
        assert_eq!(sheet["op"], json!("drawing_sheet"));
        assert_eq!(sheet["standard"], json!("ESKD"));
        assert_eq!(sheet["format"], json!("A4"));
        assert!(session.doc().source().is_none());
        assert!(!session.is_modified());
        assert!(!session.can_undo());
        assert!(!session.can_redo());
        assert!(session.undo().unwrap_err().contains("nothing to undo"));
        assert!(session.redo().unwrap_err().contains("nothing to redo"));

        assert_eq!(session.add_sheet("ESKD", "A3").unwrap(), 1);
        assert_eq!(session.doc().sheets()[1]["name"], json!("sheet2"));
        assert!(session.is_modified());
        assert!(session.can_undo());
        session.save().unwrap();
        assert!(!session.is_modified());
        assert!(session.can_undo());
        let bytes = fs::read(&path).unwrap();
        let file: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(file["format"], json!("mcadr-drawing/1"));
        assert!(file.get("source").is_none());
        assert!(!String::from_utf8(bytes).unwrap().contains("failed"));

        let reopened = DrawingSession::open(&path).unwrap();
        assert!(!reopened.is_modified());
        assert_eq!(reopened.doc().sheets(), session.doc().sheets());
        session.undo().unwrap();
        assert!(session.is_modified());
        assert!(session.can_redo());
        assert_eq!(session.doc().sheets().len(), 1);
        session.redo().unwrap();
        assert!(!session.is_modified());
        assert_eq!(session.doc().sheets().len(), 2);
        assert!(session.redo().unwrap_err().contains("nothing to redo"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sheet_orientation_and_formats_follow_the_accepted_standard() {
        let dir = temp_dir("drawing-sheet-orientation");
        let path = dir.join("drawing.drawing.json");
        let mut session = DrawingSession::new_empty(&path).unwrap();
        assert_eq!(session.doc().sheet_orientation(0).unwrap(), Orientation::Portrait);
        assert!(session.doc().sheet_formats(0).unwrap().contains(&"A3".to_string()));

        session.update_sheet_format(0, "A3", None).unwrap();
        assert_eq!(session.doc().sheet_orientation(0).unwrap(), Orientation::Landscape);
        session.update_sheet_format(0, "A3", Some("portrait")).unwrap();
        assert_eq!(session.doc().sheet_orientation(0).unwrap(), Orientation::Portrait);

        let mut standard = super::super::load_standard("ESKD", None).unwrap();
        standard.formats.get_mut("A3").unwrap().default_orientation = Orientation::Portrait;
        let snapshot = serde_json::to_value(&standard).unwrap();
        session.update_sheet_format(0, "A4", None).unwrap();
        session
            .edit(|doc| {
                doc.sheets_mut()[0].insert("metadata".into(), json!({STANDARD_KEY: snapshot}));
                doc.sheets_mut()[0].remove("orientation");
                Ok(())
            })
            .unwrap();
        session.update_sheet_format(0, "A3", None).unwrap();
        assert_eq!(session.doc().sheet_orientation(0).unwrap(), Orientation::Portrait, "the accepted snapshot wins");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drawing_session_new_from_model_keeps_a_relative_source_and_the_model_bytes() {
        let dir = temp_dir("drawing-session-model");
        fs::create_dir_all(dir.join("sheets")).unwrap();
        let model = dir.join("part.json");
        let model_bytes = include_str!("../../../../tests/models/flange.json").as_bytes().to_vec();
        fs::write(&model, &model_bytes).unwrap();
        let path = dir.join("sheets/flange.drawing.json");

        let session = DrawingSession::new_from_model(&path, &model).unwrap();
        assert!(!path.exists());
        assert_eq!(session.doc().source(), Some(Path::new("../part.json")));
        assert!(!session.is_modified());
        assert_eq!(session.doc().sheets().len(), 1);
        let other = DrawingSession::new_from_model(&path, &dir.join("other.json")).unwrap();
        assert_eq!(other.doc().source(), Some(Path::new("../other.json")));
        assert!(DrawingDocument::new_from_model(&path, &model).is_ok());
        assert!(DrawingSession::new_from_model(&path, &path).unwrap_err().contains("circular"));
        assert!(DrawingDocument::new_from_model(&path, &dir.join("sheets/./flange.drawing.json")).unwrap_err().contains("circular"));

        let mut session = DrawingSession::new_from_model(&path, &model).unwrap();
        session.add_sheet("ESKD", "A3").unwrap();
        session.rename_sheet(0, "main").unwrap();
        session.update_sheet_format(0, "A3", Some("landscape")).unwrap();
        session.save().unwrap();
        assert_eq!(fs::read(&model).unwrap(), model_bytes);
        let reopened = DrawingSession::open(&path).unwrap();
        assert_eq!(reopened.doc().source(), Some(Path::new("../part.json")));
        assert_eq!(reopened.doc().sheets(), session.doc().sheets());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drawing_session_sheet_operations_validate_and_update_dependencies() {
        let dir = temp_dir("drawing-session-operations");
        let path = dir.join("drawing.drawing.json");
        let mut session = DrawingSession::new_empty(&path).unwrap();
        let initial = session.doc().sheets().to_vec();

        assert!(session.remove_sheet(0).unwrap_err().contains("last"));
        assert!(session.remove_sheet(9).unwrap_err().contains("unknown"));
        assert!(session.rename_sheet(9, "x").unwrap_err().contains("unknown"));
        assert!(session.rename_sheet(0, "").unwrap_err().contains("empty"));
        assert!(session.update_sheet_format(9, "A4", None).unwrap_err().contains("unknown"));
        assert!(session.update_sheet_standard(9, "ESKD").unwrap_err().contains("unknown"));
        assert!(session.update_sheet_format(0, "B5", None).unwrap_err().contains("is not a format of standard `ESKD`"));
        assert!(session.update_sheet_format(0, "A4x3", None).unwrap_err().contains("is not a format of standard `ESKD`"));
        assert!(session.update_sheet_format(0, "A4", Some("sideways")).unwrap_err().contains("invalid orientation"));
        assert!(session.update_sheet_standard(0, "NoSuchStandard").is_err());
        assert!(session.add_sheet("ESKD", "B5").unwrap_err().contains("is not a format of standard `ESKD`"));
        assert!(session.add_sheet("NoSuchStandard", "A4").is_err());
        assert_eq!(session.doc().sheets(), initial.as_slice());
        assert!(!session.can_undo());

        assert_eq!(session.add_sheet("ESKD", "A3").unwrap(), 1);
        assert_eq!(session.add_sheet("ESKD", "A4").unwrap(), 2);
        assert_eq!(session.doc().sheets()[1]["name"], json!("sheet2"));
        assert_eq!(session.doc().sheets()[2]["name"], json!("sheet3"));
        assert!(session.rename_sheet(1, "sheet").unwrap_err().contains("already exists"));
        assert!(session.rename_sheet(1, "sheet3").unwrap_err().contains("already exists"));

        session
            .edit(|doc| {
                doc.sheets_mut()[2].insert("inputs".into(), json!(["sheet"]));
                Ok(())
            })
            .unwrap();
        session.rename_sheet(0, "main").unwrap();
        assert_eq!(session.doc().sheets()[0]["name"], json!("main"));
        assert_eq!(session.doc().sheets()[2]["inputs"], json!(["main"]));

        let before = session.doc().sheets().to_vec();
        assert!(session.remove_sheet(0).unwrap_err().contains("expected an earlier sheet"));
        assert_eq!(session.doc().sheets(), before.as_slice());
        session.remove_sheet(1).unwrap();
        assert_eq!(session.doc().sheets().iter().filter_map(|s| s["name"].as_str()).collect::<Vec<_>>(), ["main", "sheet3"]);

        session.update_sheet_format(0, "A3", Some("portrait")).unwrap();
        let sheet = &session.doc().sheets()[0];
        assert_eq!(sheet["format"], json!("A3"));
        assert_eq!(sheet["orientation"], json!("portrait"));
        session.update_sheet_format(0, "A4", None).unwrap();
        let sheet = &session.doc().sheets()[0];
        assert_eq!(sheet["format"], json!("A4"));
        assert_eq!(sheet["orientation"], json!("portrait"));

        fs::write(dir.join("mcadr-project.json"), "{}").unwrap();
        let mut shop = load_standard("ESKD", None).unwrap();
        shop.name = "Shop".into();
        crate::library::save_drawing_settings(&json!(shop), None, Some(&dir)).unwrap();
        session.update_sheet_standard(0, "Shop").unwrap();
        assert_eq!(session.doc().sheets()[0]["standard"], json!("Shop"));
        assert!(session.doc().sheets()[0].get("metadata").is_none());
        session.undo().unwrap();
        assert_eq!(session.doc().sheets()[0]["standard"], json!("ESKD"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drawing_session_history_caps_depth_and_skips_failed_or_empty_edits() {
        let dir = temp_dir("drawing-session-history");
        let path = dir.join("drawing.drawing.json");
        let mut session = DrawingSession::new_empty(&path).unwrap();
        session.update_sheet_format(0, "A3", None).unwrap();
        assert!(
            session
                .edit(|doc| {
                    doc.sheets_mut()[0].insert("format".into(), json!("A4"));
                    Err::<(), _>("boom".to_owned())
                })
                .unwrap_err()
                .contains("boom")
        );
        assert_eq!(session.doc().sheets()[0]["format"], json!("A3"));
        assert!(
            session
                .edit(|doc| {
                    doc.sheets_mut()[0].insert("op".into(), json!("prism"));
                    Ok(())
                })
                .is_err()
        );
        assert_eq!(session.doc().sheets()[0]["op"], json!("drawing_sheet"));
        session.edit(|_| Ok(())).unwrap();
        session.undo().unwrap();
        assert_eq!(session.doc().sheets()[0]["format"], json!("A4"));
        assert!(!session.can_undo());
        assert!(session.can_redo());
        session.update_sheet_format(0, "A3", None).unwrap();
        assert!(!session.can_redo());
        assert!(session.can_undo());

        let mut depth = DrawingSession::new_empty(&dir.join("depth.drawing.json")).unwrap();
        for step in 0..crate::session::UNDO_DEPTH + 5 {
            depth.update_sheet_format(0, if step % 2 == 0 { "A3" } else { "A4" }, None).unwrap();
        }
        let mut undone = 0;
        while depth.can_undo() {
            depth.undo().unwrap();
            undone += 1;
        }
        assert_eq!(undone, crate::session::UNDO_DEPTH);
        assert!(depth.undo().unwrap_err().contains("nothing to undo"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn linked_sketch_tracks_removal_and_undo_in_open_model() {
        let dir = temp_dir("linked-sketch-undo");
        let path = dir.join("sheet.mdw");
        let model = dir.join("part.mpt");
        fs::write(
            &model,
            json!({"format":"mcadr/1","features":[
                {"name":"outline","op":"sketch","sketch":{"points":{"a":[0,0],"b":[28,0]},"lines":{"edge":{"from":"a","to":"b"}}}}
            ]})
            .to_string(),
        )
        .unwrap();
        let mut part = crate::Session::default();
        part.execute("open", &json!({"path":model})).unwrap();
        let choices = ViewSource::sketch_choices(&path, &model, part.document(), None).unwrap();
        let mut drawing = DrawingSession::new_empty(&path).unwrap();
        let view = SketchView::new(&path, &model, None, choices[0].reference, [40., 160.], 1.).unwrap();
        drawing.place_sketch_view(0, view).unwrap();
        let mut preview = DrawingPreview::default();
        let mut render = |part: &crate::Session| preview.render_with(drawing.doc(), &|file| (file == model).then(|| part.document())).unwrap();
        let before = render(&part);
        assert_eq!(before.computed_projections, 0);
        assert_eq!(before.pages[0].strokes.len(), 1);
        part.execute("remove", &json!({"name":"outline"})).unwrap();
        let missing = render(&part);
        assert!(missing.unavailable_sketches[&("sheet".into(), 0)].contains("missing sketch"));
        assert!(missing.pages[0].strokes.is_empty());
        part.execute("undo", &json!({})).unwrap();
        let restored = render(&part);
        assert!(restored.unavailable_sketches.is_empty());
        assert_eq!(restored.pages[0].strokes.len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn linked_sketch_views_mix_with_body_and_local_fragment_survive_missing_model_and_export_pdf() {
        use super::super::{PdfOverrides, write_pdf_files};
        use mcadr_drawing::pdf::Geometry;
        let dir = temp_dir("linked-sketch-views");
        let path = dir.join("sheet.drawing.json");
        let model = dir.join("part.json");
        let mut model_json = json!({
            "format": "mcadr/1",
            "parameters": {"d": 10},
            "features": [
                {
                    "name": "outline",
                    "op": "sketch",
                    "sketch": {
                        "points": {"o": [0, 0]},
                        "circles": {"c": {"center": "o", "diameter": "d"}}
                    }
                },
                {
                    "name": "profile",
                    "op": "sketch",
                    "sketch": {
                        "points": {"a": [0, 0], "b": [30, 0], "c": [30, 20], "d": [0, 20]},
                        "lines": {
                            "ab": {"from": "a", "to": "b"},
                            "bc": {"from": "b", "to": "c"},
                            "cd": {"from": "c", "to": "d"},
                            "da": {"from": "d", "to": "a"}
                        }
                    }
                },
                {"name": "plate", "op": "extrude", "inputs": ["profile"], "z0": 0, "z1": 5},
                {
                    "name": "open",
                    "op": "sketch",
                    "sketch": {
                        "points": {"a": [0, 0], "b": [5, 0]},
                        "lines": {"l": {"from": "a", "to": "b"}}
                    }
                },
                {"name":"broken","op":"extrude","inputs":["open"],"z0":0,"z1":1}
            ]
        });
        let model_text = model_json.to_string();
        fs::write(&model, &model_text).unwrap();

        let parsed = crate::parse_doc(&model_text).unwrap();
        let graph = parsed.graph(None).unwrap();
        let id = |name: &str| ViewReference(graph.nodes().iter().find(|node| node.name == name).unwrap().id);
        let choices = ViewSource::sketch_choices(&path, &model, &parsed, None).unwrap();
        assert_eq!(choices.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["outline", "profile", "open"]);
        assert!(choices.iter().any(|c| c.name == "outline" && c.reference == id("outline")));

        let mut session = DrawingSession::new_empty(&path).unwrap();
        let body_source = ViewSource { document: PathBuf::from("part.json"), level: None, output: id("plate"), occurrences: Vec::new() };
        let body_view = crate::drawing::DrawingView {
            legacy_key: None,
            side: None,
            support: None,
            plane: None,
            parent: None,
            section: None,
            complex_section: None,
            auxiliary: None,
            local: None,
            detail: None,
            crop: None,
            local_sections: Vec::new(),
            breaks: Vec::new(),
            detached: false,
            id: Some(1),
            direction: ProjectionDirection::Front,
            origin: [10., 200.],
            scale: 1.0,
            label_note: None,
            label_offset: None,
            arrow_offset: None,
        };
        session.add_view(0, body_view, Some(&body_source)).unwrap();
        let local = session.create_local_sketch().unwrap();
        session
            .edit_local_sketch(&local, json!({"points": {"a": [0, 0], "b": [12, 0]}, "lines": {"l": {"from": "a", "to": "b"}}}).as_object().unwrap())
            .unwrap();
        session.place_local_fragment(0, &local, [100., 100.], 1.0).unwrap();

        let linked = SketchView::new(&path, &model, None, id("outline"), [50., 120.], 1.0).unwrap();
        assert_eq!(linked.document, Path::new("part.json"));
        session.place_sketch_view(0, linked.clone()).unwrap();
        let mut half = linked.clone();
        half.origin = [150., 120.];
        half.scale = 2.0;
        session.place_sketch_view(0, half).unwrap();
        assert_eq!(session.doc().sketch_views(0).unwrap().len(), 2);

        let mut preview = DrawingPreview::default();
        let radii = |result: &PreviewResult| -> Vec<f64> {
            let mut radii: Vec<f64> = result.pages[0]
                .strokes
                .iter()
                .filter_map(|stroke| match stroke.geometry {
                    Geometry::Arc { radius_mm, .. } => Some(radius_mm),
                    _ => None,
                })
                .collect();
            radii.sort_by(f64::total_cmp);
            radii
        };
        let lines = |result: &PreviewResult| -> Vec<f64> {
            let mut lengths: Vec<f64> = result.pages[0]
                .strokes
                .iter()
                .filter(|stroke| stroke.element != mcadr_drawing::sheet::DrawingElement::Centerline)
                .filter_map(|stroke| match stroke.geometry {
                    Geometry::Line { from, to } => Some(libm::hypot(to[0] - from[0], to[1] - from[1])),
                    _ => None,
                })
                .collect();
            lengths.sort_by(f64::total_cmp);
            lengths
        };
        let result = preview.render(session.doc()).unwrap();
        assert!(result.unavailable.is_empty(), "{:?}", result.unavailable);
        assert!(result.unavailable_sketches.is_empty(), "{:?}", result.unavailable_sketches);
        let page = &result.pages[0];
        assert!(page.targets.contains_key(&DimensionView::Instance(1)));
        assert!(page.dimension_views.contains_key(&DimensionView::Instance(1)));
        assert!(page.lost_supports.is_empty());
        assert_eq!(radii(&result), [2.5, 5.0]);
        assert_eq!(lines(&result), [5., 5., 12., 30., 30.]);

        // Removing the linked sketch from the model is diagnosed while the local fragment stays.
        let mut without_outline = model_json.clone();
        without_outline["features"].as_array_mut().unwrap().retain(|feature| feature["name"] != "outline");
        fs::write(&model, without_outline.to_string()).unwrap();
        let lost = preview.render(session.doc()).unwrap();
        assert_eq!(lost.unavailable_sketches.len(), 2);
        assert!(lost.unavailable_sketches[&("sheet".into(), 0)].contains("missing sketch"));
        assert_eq!(lines(&lost), [5., 5., 12., 30., 30.]);
        fs::write(&model, model_json.to_string()).unwrap();

        // Editing the sketch parameter updates both linked instances; unrelated body edits do not change it.
        model_json["parameters"]["d"] = json!(20);
        fs::write(&model, model_json.to_string()).unwrap();
        let grown = preview.render(session.doc()).unwrap();
        assert_eq!(radii(&grown), [5.0, 10.0]);
        model_json["features"][2]["z1"] = json!(8);
        fs::write(&model, model_json.to_string()).unwrap();
        let body_edit = preview.render(session.doc()).unwrap();
        assert_eq!(radii(&body_edit), [5.0, 10.0]);
        assert_eq!(lines(&body_edit), [8., 8., 12., 30., 30.]);

        // History: placement, update and removal are single steps.
        let before = session.doc().sketch_views(0).unwrap();
        let mut extra = linked.clone();
        extra.origin = [70., 70.];
        session.place_sketch_view(0, extra).unwrap();
        assert_eq!(session.doc().sketch_views(0).unwrap().len(), 3);
        session.undo().unwrap();
        assert_eq!(session.doc().sketch_views(0).unwrap(), before);
        session.redo().unwrap();
        assert_eq!(session.doc().sketch_views(0).unwrap().len(), 3);
        session.undo().unwrap();
        session.update_sketch_view(0, 0, Some([55., 105.]), Some(1.5)).unwrap();
        assert_eq!((session.doc().sketch_views(0).unwrap()[0].origin, session.doc().sketch_views(0).unwrap()[0].scale), ([55., 105.], 1.5));
        session.undo().unwrap();
        assert_eq!(session.doc().sketch_views(0).unwrap(), before);
        assert!(session.place_sketch_view(0, SketchView { document: PathBuf::from("/absolute.json"), ..linked.clone() }).is_err());
        assert!(session.update_sketch_view(0, 0, None, Some(0.0)).is_err());

        // A missing model is reported without losing or blocking local fragments.
        fs::remove_file(&model).unwrap();
        let missing = preview.render(session.doc()).unwrap();
        assert_eq!(missing.unavailable.len(), 1);
        assert_eq!(missing.unavailable_sketches.len(), 2);
        assert!(missing.unavailable_sketches[&("sheet".into(), 0)].contains("part.json"));
        assert_eq!(lines(&missing), [12.0]);
        assert!(radii(&missing).is_empty(), "no linked sketch or body geometry while the model is missing");
        session.edit_local_sketch(&local, json!({"points": {"b": [18, 0]}}).as_object().unwrap()).unwrap();
        let edited = preview.render(session.doc()).unwrap();
        assert_eq!(lines(&edited), [18.0]);
        assert_eq!(edited.unavailable_sketches.len(), 2);
        session.undo().unwrap();
        assert_eq!(lines(&preview.render(session.doc()).unwrap()), [12.0]);
        session.save().unwrap();

        // Relink the missing source on all views, including the linked sketch instances.
        let moved = dir.join("moved.json");
        fs::write(&moved, model_json.to_string()).unwrap();
        let mut relinked = session.doc().clone();
        let result = preview.relink(&mut relinked, Path::new("part.json"), Path::new("moved.json")).unwrap();
        assert!(result.unavailable.is_empty());
        assert!(result.unavailable_sketches.is_empty());
        assert_eq!(relinked.sketch_views(0).unwrap()[0].document, Path::new("moved.json"));
        assert_eq!(relinked.view_source(0, DimensionView::Instance(1)).unwrap().unwrap().document, Path::new("moved.json"));
        assert_eq!(radii(&result), [5.0, 10.0]);
        assert_eq!(lines(&result), [8., 8., 12., 30., 30.]);
        relinked.save().unwrap();

        let pdf = dir.join("mixed.pdf");
        assert_eq!(write_pdf_files([path.as_path()], None, None, &pdf, PdfOverrides::default()).unwrap(), 1);
        let bytes = fs::read(&pdf).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        let saved: Value = serde_json::from_str(&read(&path).unwrap()).unwrap();
        assert_eq!(saved["sheets"][0]["metadata"][SKETCH_VIEWS_KEY].as_array().unwrap().len(), 2);
        assert_eq!(saved["sheets"][0]["metadata"][FRAGMENTS_KEY].as_array().unwrap().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn linked_sketch_evaluates_its_support_dependencies_without_bodies() {
        use mcadr_drawing::pdf::Geometry;
        let dir = temp_dir("linked-sketch-support");
        let path = dir.join("sheet.drawing.json");
        let model = dir.join("part.json");
        let text = json!({
            "format": "mcadr/1",
            "parameters": {"offset": 5},
            "features": [
                {"name": "mid", "op": "plane", "base": "xy", "offset": "offset"},
                {
                    "name": "outline",
                    "op": "sketch",
                    "inputs": ["mid"],
                    "sketch": {
                        "points": {"o": [0, 0]},
                        "circles": {"c": {"center": "o", "diameter": 10}}
                    }
                }
            ]
        })
        .to_string();
        fs::write(&model, &text).unwrap();
        let parsed = crate::parse_doc(&text).unwrap();
        let graph = parsed.graph(None).unwrap();
        let id = ViewReference(graph.nodes().iter().find(|node| node.name == "outline").unwrap().id);
        let mut session = DrawingSession::new_empty(&path).unwrap();
        let view = SketchView::new(&path, &model, None, id, [40., 100.], 1.0).unwrap();
        session.place_sketch_view(0, view).unwrap();

        let result = DrawingPreview::default().render(session.doc()).unwrap();
        assert!(result.unavailable.is_empty());
        assert!(result.unavailable_sketches.is_empty(), "{:?}", result.unavailable_sketches);
        let radius = result.pages[0]
            .strokes
            .iter()
            .find_map(|stroke| match stroke.geometry {
                Geometry::Arc { radius_mm, .. } => Some(radius_mm),
                _ => None,
            })
            .unwrap();
        assert_eq!(radius, 5.0);

        // Losing the supporting work plane gives a diagnostic instead of a build.
        let mut broken: Value = serde_json::from_str(&text).unwrap();
        broken["features"].as_array_mut().unwrap().remove(0);
        fs::write(&model, broken.to_string()).unwrap();
        let missing = DrawingPreview::default().render(session.doc()).unwrap();
        assert_eq!(missing.unavailable_sketches.len(), 1);
        fs::write(&model, &text).unwrap();
        assert!(DrawingPreview::default().render(session.doc()).unwrap().unavailable_sketches.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_fragment_instances_track_source_edits_undo_save_and_pdf() {
        use super::super::{PdfOverrides, write_pdf_files};
        let dir = temp_dir("local-fragments");
        let path = dir.join("local.drawing.json");
        let mut session = DrawingSession::new_empty(&path).unwrap();
        let id = session.create_local_sketch().unwrap();
        assert_eq!(id, "fragment1");
        session
            .edit_local_sketch(
                &id,
                json!({
                    "points": {"a": [0, 0], "b": [20, 0], "c": [20, 10], "d": [0, 10]},
                    "lines": {
                        "ab": {"from": "a", "to": "b"},
                        "bc": {"from": "b", "to": "c"},
                        "cd": {"from": "c", "to": "d"},
                        "da": {"from": "d", "to": "a"}
                    }
                })
                .as_object()
                .unwrap(),
            )
            .unwrap();
        session.place_local_fragment(0, &id, [50., 100.], 1.0).unwrap();
        session.place_local_fragment(0, &id, [140., 100.], 2.0).unwrap();
        assert_eq!(
            session.doc().local_fragments(0).unwrap(),
            vec![
                LocalFragment { sketch: id.clone(), origin: [50., 100.], scale: 1.0 },
                LocalFragment { sketch: id.clone(), origin: [140., 100.], scale: 2.0 },
            ]
        );

        let widths = |doc: &DrawingDocument| -> Vec<f64> {
            let preview = DrawingPreview::default().render(doc).unwrap();
            let mut widths: Vec<f64> = preview.pages[0]
                .strokes
                .iter()
                .filter_map(|stroke| match stroke.geometry {
                    mcadr_drawing::pdf::Geometry::Line { from, to } if from[1] == to[1] => Some((to[0] - from[0]).abs()),
                    _ => None,
                })
                .collect();
            widths.sort_by(f64::total_cmp);
            widths
        };
        assert_eq!(widths(session.doc()), vec![10.0, 10.0, 20.0, 20.0]);

        session.edit_local_sketch(&id, json!({"points": {"b": [30, 0], "c": [30, 10]}}).as_object().unwrap()).unwrap();
        assert_eq!(widths(session.doc()), vec![15.0, 15.0, 30.0, 30.0]);
        session.undo().unwrap();
        assert_eq!(widths(session.doc()), vec![10.0, 10.0, 20.0, 20.0]);
        session.redo().unwrap();
        assert_eq!(widths(session.doc()), vec![15.0, 15.0, 30.0, 30.0]);

        let saved = session.doc().local_sketches()[&id].clone();
        let original = session.doc().clone();
        let mut scratch = DrawingSession::from_document(original.clone()).unwrap();
        scratch.edit_local_sketch(&id, json!({"points": {"b": [40, 0]}}).as_object().unwrap()).unwrap();
        scratch.update_sheet_format(0, "A3", None).unwrap();
        assert_eq!(session.doc().local_sketches(), original.local_sketches(), "scratch edits leave the main session unchanged");
        assert_eq!(session.doc().sheets(), original.sheets());
        let sketch = scratch.doc().local_sketch(&id).unwrap().clone();
        session.replace_local_sketch(&id, sketch).unwrap();
        assert_ne!(session.doc().local_sketches()[&id], saved);
        assert_eq!(session.doc().sheets(), original.sheets(), "only the sketch is transferred");
        session.undo().unwrap();
        assert_eq!(session.doc().local_sketches()[&id], saved);
        session.redo().unwrap();

        session.save().unwrap();
        let saved_json: Value = serde_json::from_str(&read(&path).unwrap()).unwrap();
        assert!(saved_json["sketches"]["fragment1"].is_object());
        assert_eq!(saved_json["sheets"][0]["metadata"][FRAGMENTS_KEY].as_array().unwrap().len(), 2);
        let reopened = DrawingDocument::open(&path).unwrap();
        assert_eq!(widths(&reopened), vec![15.0, 20.0, 30.0, 40.0]);

        let pdf = dir.join("local.pdf");
        write_pdf_files([path.as_path()], None, None, &pdf, PdfOverrides::default()).unwrap();
        let bytes = fs::read(&pdf).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        assert_eq!(bytes, {
            let second = dir.join("second.pdf");
            write_pdf_files([path.as_path()], None, None, &second, PdfOverrides::default()).unwrap();
            fs::read(second).unwrap()
        });
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn empty_local_fragment_and_invalid_edits_keep_the_document() {
        let dir = temp_dir("local-fragment-errors");
        let path = dir.join("empty.drawing.json");
        let mut session = DrawingSession::new_empty(&path).unwrap();
        let empty = session.create_local_sketch().unwrap();
        session.place_local_fragment(0, &empty, [20., 20.], 1.0).unwrap();
        let preview = DrawingPreview::default().render(session.doc()).unwrap();
        assert!(preview.pages[0].strokes.is_empty());

        let geometry = session.create_local_sketch().unwrap();
        session
            .edit_local_sketch(
                &geometry,
                json!({"points": {"a": [0, 0], "b": [10, 0]}, "lines": {"ab": {"from": "a", "to": "b"}}}).as_object().unwrap(),
            )
            .unwrap();
        let before = session.doc().local_sketches().clone();
        let error = session
            .edit_local_sketch(
                &geometry,
                json!({"add_constraints": [
                    {"type": "distance", "points": ["a", "b"], "value": 10},
                    {"type": "horizontal", "line": "ab"},
                    {"type": "vertical", "line": "ab"}
                ]})
                .as_object()
                .unwrap(),
            )
            .unwrap_err();
        assert!(error.contains("conflict") || error.contains("constraints"), "{error}");
        assert_eq!(session.doc().local_sketches(), &before);
        assert!(session.place_local_fragment(0, "missing", [0., 0.], 1.0).is_err());
        assert!(session.place_local_fragment(0, &geometry, [0., 0.], 0.0).is_err());
        assert_eq!(session.doc().local_fragments(0).unwrap().len(), 1);
        assert_eq!(session.doc().local_sketches(), &before);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_fragment_expressions_validate_and_render_alike() {
        let dir = temp_dir("local-fragment-expressions");
        let path = dir.join("expressions.drawing.json");
        let mut session = DrawingSession::new_empty(&path).unwrap();
        let id = session.create_local_sketch().unwrap();
        session
            .edit_local_sketch(
                &id,
                json!({
                    "points": {"o": [0, 0]},
                    "circles": {"c": {"center": "o", "diameter": "2 * 5"}}
                })
                .as_object()
                .unwrap(),
            )
            .unwrap();
        session.place_local_fragment(0, &id, [10., 20.], 1.0).unwrap();
        let preview = DrawingPreview::default().render(session.doc()).unwrap();
        let radius = preview.pages[0]
            .strokes
            .iter()
            .find_map(|stroke| match stroke.geometry {
                mcadr_drawing::pdf::Geometry::Arc { radius_mm, .. } => Some(radius_mm),
                _ => None,
            })
            .unwrap();
        assert_eq!(radius, 5.0);

        let before = session.doc().clone();
        let error = session.edit_local_sketch(&id, json!({"circles": {"c": {"diameter": "missing * 2"}}}).as_object().unwrap()).unwrap_err();
        assert!(!error.is_empty());
        assert_eq!(session.doc().local_sketches(), before.local_sketches());
        assert_eq!(session.doc().sheets(), before.sheets());
        assert!(session.save().is_ok());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_fragment_patterns_render_and_skip_construction() {
        let dir = temp_dir("local-fragment-patterns");
        let path = dir.join("patterns.drawing.json");
        let mut session = DrawingSession::new_empty(&path).unwrap();
        let id = session.create_local_sketch().unwrap();
        session
            .edit_local_sketch(
                &id,
                json!({
                    "points": {"a": [0, 0], "b": [10, 0], "c": [10, 10], "d": [0, 10]},
                    "lines": {
                        "ab": {"from": "a", "to": "b"},
                        "bc": {"from": "b", "to": "c"},
                        "cd": {"from": "c", "to": "d"},
                        "da": {"from": "d", "to": "a"},
                        "guide": {"from": "a", "to": "c", "construction": true}
                    },
                    "groups": {"cell": ["ab", "bc", "cd", "da"]},
                    "patterns": {"copies": {"of": "cell", "step": [[20.0, 0.0], [0.0, 0.0]], "count": [2.0, 1.0]}}
                })
                .as_object()
                .unwrap(),
            )
            .unwrap();
        session.place_local_fragment(0, &id, [0., 0.], 1.0).unwrap();
        let preview = DrawingPreview::default().render(session.doc()).unwrap();
        let lines: Vec<[f64; 4]> = preview.pages[0]
            .strokes
            .iter()
            .filter_map(|stroke| match stroke.geometry {
                mcadr_drawing::pdf::Geometry::Line { from, to } => Some([from[0], from[1], to[0], to[1]]),
                _ => None,
            })
            .collect();
        assert_eq!(lines.len(), 8, "two copies of the four profile lines; construction skipped");
        assert!(lines.iter().all(|[a, b, c, d]| (a - c).abs() == 10.0 || (b - d).abs() == 10.0));
        assert!(lines.iter().all(|[a, _, c, _]| *a >= 0.0 && *c < 40.0));
        assert!(lines.iter().all(|l| l != &[0.0, 0.0, 10.0, 10.0] && l != &[10.0, 10.0, 0.0, 0.0]), "construction line is not drawn");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn projected_and_reoriented_views_may_extend_above_top_only() {
        use super::super::ProjectionDirection::{Front, Top};
        use super::super::ProjectionSide::{Above, Below, Left, Right};

        let dir = temp_dir("overflow-top");
        fs::write(
            dir.join("part.json"),
            json!({
                "format": "mcadr/1",
                "features": [{"name": "body", "op": "prism", "polygon": [[0, 0], [40, 0], [40, 20], [0, 20]], "z0": 0, "z1": 10}]
            })
            .to_string(),
        )
        .unwrap();
        let write = |name: &str, direction: &str, origin: [f64; 2]| {
            let path = dir.join(format!("{name}.drawing.json"));
            let drawing = json!({
                "format": "mcadr-drawing/1",
                "source": "part.json",
                "sheets": [{
                    "name": "sheet", "op": "drawing_sheet", "inputs": ["body"], "standard": "ESKD", "format": "A4",
                    "metadata": {(VIEWS_KEY): [{"direction": direction, "origin": origin, "scale": 1}]}
                }]
            });
            fs::write(&path, serde_json::to_string_pretty(&drawing).unwrap()).unwrap();
            path
        };

        // A projected view above a parent near the top crosses the sheet top and is accepted.
        let path = write("project-above", "front", [30., 260.]);
        let mut session = DrawingSession::open(&path).unwrap();
        let mut preview = DrawingPreview::default();
        let rendered = preview.render(session.doc()).unwrap();
        let page = &rendered.pages[0];
        let child = session.doc().projected_view(0, page, DimensionView::Front, Above).unwrap();
        let projection = page.prepare_projection(child.direction).unwrap();
        let [_, height] = projection.view_size(&child);
        assert!(child.origin[1] + height > page.sheet.size_mm[1], "projected view must cross the top: {:?}", child.origin);
        session.add_view(0, child, None).unwrap();
        let added = preview.render(session.doc()).unwrap();
        assert_eq!(added.pages[0].views.len(), 2, "projected view above the top must render");
        assert!(session.is_modified());
        session.undo().unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][VIEWS_KEY].as_array().unwrap().len(), 1);
        session.redo().unwrap();
        session.save().unwrap();
        assert_eq!(DrawingSession::open(&path).unwrap().doc().sheets()[0]["metadata"][VIEWS_KEY].as_array().unwrap().len(), 2);

        // Left, right and bottom projections keep failing without changing the document.
        for (name, side, origin) in [("project-below", Below, [30., 20.]), ("project-left", Left, [5., 150.]), ("project-right", Right, [160., 150.])]
        {
            let path = write(name, "front", origin);
            let doc = DrawingDocument::open(&path).unwrap();
            let rendered = preview.render(&doc).unwrap();
            let page = &rendered.pages[0];
            assert!(doc.projected_view(0, page, DimensionView::Front, side).is_err(), "{name} projection must be rejected");
        }

        // Reorienting a base view whose contour grows above the top is accepted with undo/redo.
        let path = write("orient-top", "front", [30., 285.]);
        let mut session = DrawingSession::open(&path).unwrap();
        session.orient_view(0, DimensionView::Front, Top, &mut preview, &|_| None).unwrap();
        let turned = preview.render(session.doc()).unwrap();
        let view = turned.pages[0].views[0].clone();
        assert_eq!(view.direction, Top);
        assert!(view.origin[1] + turned.pages[0].targets[&view.key()].size[1] > turned.pages[0].sheet.size_mm[1]);
        session.undo().unwrap();
        assert_eq!(preview.render(session.doc()).unwrap().pages[0].views[0].direction, Front);
        session.redo().unwrap();
        assert_eq!(preview.render(session.doc()).unwrap().pages[0].views[0].direction, Top);

        // Growing past the right edge is still rejected and leaves no history.
        let path = write("orient-right", "left", [180., 150.]);
        let mut session = DrawingSession::open(&path).unwrap();
        let before = session.doc().sheets().to_vec();
        let error = session.orient_view(0, DimensionView::Left, Front, &mut preview, &|_| None).unwrap_err();
        assert!(error.contains("outside the sheet") || error.contains("does not fit"), "right overflow error: {error}");
        assert!(!session.is_modified());
        assert!(!session.can_undo());
        assert_eq!(session.doc().sheets(), before);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drawing_save_rejects_invalid_without_partial_file() {
        let dir = temp_dir("drawing-save-invalid");
        let path = dir.join("drawing.drawing.json");
        let bytes = include_str!("../../../../tests/drawings/standalone.drawing.json").as_bytes().to_vec();
        fs::write(&path, &bytes).unwrap();
        let mut doc = DrawingDocument::open(&path).unwrap();
        doc.sheets_mut()[0].insert("op".into(), json!("prism"));
        let error = doc.save().unwrap_err();
        assert!(error.contains("drawing_sheet"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn root_sources_list_every_sheet_root_and_inherit_to_children() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/example.drawing.json");
        let doc = DrawingDocument::open(&path).unwrap();
        let roots = doc.root_sources().unwrap();
        let summary: Vec<_> = roots
            .iter()
            .map(|root| (root.sheet, root.sheet_name.as_str(), root.view, root.source.document.as_path(), root.source.level.as_deref()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (0, "part", DimensionView::Front, Path::new("a.json"), Some("02")),
                (1, "compare", DimensionView::Instance(1), Path::new("a.json"), Some("01")),
                (1, "compare", DimensionView::Instance(2), Path::new("a.json"), Some("02")),
                (1, "compare", DimensionView::Instance(5), Path::new("b.json"), None),
            ]
        );
        let (root, source) = doc.view_source_with_root(0, DimensionView::Top).unwrap().unwrap();
        assert_eq!(root, DimensionView::Front);
        assert_eq!(source.level.as_deref(), Some("02"));
        assert_eq!(doc.view_source(0, DimensionView::Top).unwrap(), Some(source));
        let (root, source) = doc.view_source_with_root(1, DimensionView::Instance(3)).unwrap().unwrap();
        assert_eq!(root, DimensionView::Instance(1));
        assert_eq!(source.level.as_deref(), Some("01"));
        let (root, source) = doc.view_source_with_root(1, DimensionView::Instance(4)).unwrap().unwrap();
        assert_eq!(root, DimensionView::Instance(2));
        assert_eq!(source.level.as_deref(), Some("02"));
        let (root, source) = doc.view_source_with_root(1, DimensionView::Instance(5)).unwrap().unwrap();
        assert_eq!(root, DimensionView::Instance(5));
        assert_eq!(source.document.as_path(), Path::new("b.json"));
        assert!(doc.view_source_with_root(1, DimensionView::Front).is_err(), "unknown view on a sourced sheet");
    }

    #[test]
    fn view_source_resolved_document_is_absolute_and_normalized_without_the_file() {
        let dir = temp_dir("resolved-document");
        let source = ViewSource {
            document: PathBuf::from("../models/./part.json"),
            level: None,
            output: ViewReference::feature("part"),
            occurrences: Vec::new(),
        };
        let drawing = dir.join("drawings").join("sheet.drawing.json");
        assert_eq!(source.resolved_document(&drawing).unwrap(), dir.join("models").join("part.json"));
        assert!(!dir.join("models").join("part.json").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn view_mutators_update_undo_redo_and_preserve_source() {
        use super::super::{
            AuxiliaryView, BreakLineStyle, ComplexSection, ComplexSectionPath, CropSide, DetailView, LocalBoundary, LocalSection, LocalSectionDepth,
            LocalView, ViewBreak,
        };
        let dir = temp_dir("view-mutators");
        let path = dir.join("sheet.drawing.json");
        let source = json!({
            "document": "part.json",
            "output": ViewReference::feature("body"),
            "occurrences": []
        });
        let file = json!({
            "format": "mcadr-drawing/1",
            "sheets": [{
                "name": "sheet",
                "op": "drawing_sheet",
                "standard": "ESKD",
                "format": "A4",
                "metadata": {
                    (VIEWS_KEY): [
                        {"direction": "front", "origin": [40.0, 120.0], "scale": 1.0, "source": source},
                        {"id": 2, "parent": "front", "direction": "top", "side": "below", "origin": [40.0, 60.0], "scale": 1.0}
                    ]
                }
            }]
        });
        fs::write(&path, file.to_string()).unwrap();
        let mut session = DrawingSession::open(&path).unwrap();
        let original = session.doc().sheets()[0]["metadata"][VIEWS_KEY].clone();

        // Crop on root view preserves `source`.
        let crop = Some(ViewBreak { side: CropSide::Right, position: 12.5, style: BreakLineStyle::Wavy, tilt_deg: 0.0 });
        session.set_view_crop(0, DimensionView::Front, crop.clone()).unwrap();
        let front = &session.doc().sheets()[0]["metadata"][VIEWS_KEY][0];
        assert_eq!(front["source"], source);
        assert_eq!(front["crop"], serde_json::to_value(&crop).unwrap());
        session.undo().unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][VIEWS_KEY], original);
        session.redo().unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][VIEWS_KEY][0]["crop"], serde_json::to_value(&crop).unwrap());

        // Local sections on root view preserve `source`.
        let local_sections = vec![LocalSection {
            boundary: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]],
            style: BreakLineStyle::Zigzag,
            depth: LocalSectionDepth::Offset { value: 5.0 },
        }];
        session.set_view_local_sections(0, DimensionView::Front, local_sections.clone()).unwrap();
        let front = &session.doc().sheets()[0]["metadata"][VIEWS_KEY][0];
        assert_eq!(front["source"], source);
        assert_eq!(front["local_sections"], serde_json::to_value(&local_sections).unwrap());
        session.undo().unwrap();
        assert!(session.doc().sheets()[0]["metadata"][VIEWS_KEY][0].get("local_sections").is_none());

        // Auxiliary view on child view with detached flag.
        let auxiliary = Some(AuxiliaryView { letter: Some("А".into()), rotation_deg: 15.0 });
        session.set_view_auxiliary(0, DimensionView::Instance(2), auxiliary.clone(), Some(true)).unwrap();
        let child = &session.doc().sheets()[0]["metadata"][VIEWS_KEY][1];
        assert_eq!(child["auxiliary"], serde_json::to_value(&auxiliary).unwrap());
        assert_eq!(child["detached"], true);
        session.undo().unwrap();
        assert!(session.doc().sheets()[0]["metadata"][VIEWS_KEY][1].get("auxiliary").is_none());
        assert!(session.doc().sheets()[0]["metadata"][VIEWS_KEY][1].get("detached").is_none());

        // Local view on child view with detached flag.
        let local = Some(LocalView { center: [1.0, 2.0], radius: 6.0, boundary: LocalBoundary::Wavy, letter: Some("Б".into()) });
        session.set_view_local(0, DimensionView::Instance(2), local.clone(), Some(true)).unwrap();
        let child = &session.doc().sheets()[0]["metadata"][VIEWS_KEY][1];
        assert_eq!(child["local"], serde_json::to_value(&local).unwrap());
        assert_eq!(child["detached"], true);
        session.undo().unwrap();
        assert!(session.doc().sheets()[0]["metadata"][VIEWS_KEY][1].get("local").is_none());

        // Detail view on child view with scale override and invalid-scale rejection.
        let detail = Some(DetailView { center: [3.0, 4.0], radius: 5.0, letter: Some("В".into()), shelf_offset: None, as_section: None });
        assert!(session.set_view_detail(0, DimensionView::Instance(2), detail.clone(), Some(0.0)).is_err());
        session.set_view_detail(0, DimensionView::Instance(2), detail.clone(), Some(2.0)).unwrap();
        let child = &session.doc().sheets()[0]["metadata"][VIEWS_KEY][1];
        assert_eq!(child["detail"], serde_json::to_value(&detail).unwrap());
        assert_eq!(child["scale"], 2.0);
        session.undo().unwrap();
        assert!(session.doc().sheets()[0]["metadata"][VIEWS_KEY][1].get("detail").is_none());
        assert_eq!(session.doc().sheets()[0]["metadata"][VIEWS_KEY][1]["scale"], 1.0);

        // Complex section on child view.
        let complex = Some(ComplexSection {
            path: ComplexSectionPath::Planar { points: [[0.0, 0.0], [10.0, 0.0]], arrow_dir: [0.0, 1.0] },
            letter: Some("Г".into()),
            auto_unhatch_ribs: true,
            max_rib_thickness_mm: 8.0,
            unhatched: Vec::new(),
        });
        session.set_view_complex_section(0, DimensionView::Instance(2), complex.clone()).unwrap();
        let child = &session.doc().sheets()[0]["metadata"][VIEWS_KEY][1];
        assert_eq!(child["complex_section"], serde_json::to_value(&complex).unwrap());
        session.undo().unwrap();
        assert!(session.doc().sheets()[0]["metadata"][VIEWS_KEY][1].get("complex_section").is_none());

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_as_rebases_relative_sources_and_reopens() {
        let dir = temp_dir("save-as-rebase");
        let models_dir = dir.join("models");
        let nested_dir = dir.join("drawings").join("sub");
        fs::create_dir_all(&models_dir).unwrap();
        fs::create_dir_all(&nested_dir).unwrap();

        let model_path = models_dir.join("part.json");
        let model_text = json!({
            "format": "mcadr/1",
            "features": [
                {
                    "name": "profile",
                    "op": "sketch",
                    "sketch": {
                        "points": {"a": [0, 0], "b": [30, 0], "c": [30, 20], "d": [0, 20]},
                        "lines": {
                            "ab": {"from": "a", "to": "b"},
                            "bc": {"from": "b", "to": "c"},
                            "cd": {"from": "c", "to": "d"},
                            "da": {"from": "d", "to": "a"}
                        }
                    }
                },
                {"name": "plate", "op": "extrude", "inputs": ["profile"], "z0": 0, "z1": 5}
            ]
        })
        .to_string();
        fs::write(&model_path, &model_text).unwrap();
        let model_doc = crate::parse_doc(&model_text).unwrap();
        let model_graph = model_doc.graph(None).unwrap();
        let plate_id = ViewReference(model_graph.nodes()[model_graph.find("plate").unwrap() as usize].id);
        let sketch_id = ViewReference(model_graph.nodes()[model_graph.find("profile").unwrap() as usize].id);

        // 1. Legacy document-wide top-level source.
        let legacy_path = dir.join("legacy.mcadr-drawing");
        let legacy_target = nested_dir.join("legacy_copy.mcadr-drawing");
        let mut legacy = DrawingSession::new_from_model(&legacy_path, &model_path).unwrap();
        legacy.save().unwrap();
        assert_eq!(legacy.doc().source(), Some(Path::new("models/part.json")));
        // Failed save_as into a missing directory must leave session path/source unchanged.
        let bad_target = dir.join("missing_dir").join("copy.mcadr-drawing");
        assert!(legacy.save_as(&bad_target).is_err());
        assert_eq!(legacy.doc().path(), legacy_path.as_path());
        assert_eq!(legacy.doc().source(), Some(Path::new("models/part.json")));
        // Successful save_as into a nested subdirectory rebases top-level source and marks saved.
        legacy.rename_sheet(0, "main").unwrap();
        assert!(legacy.is_modified());
        legacy.save_as(&legacy_target).unwrap();
        assert!(!legacy.is_modified());
        assert_eq!(legacy.doc().path(), legacy_target.as_path());
        let expected_rel = Path::new("../../models/part.json");
        assert_eq!(legacy.doc().source(), Some(expected_rel));
        let reopened_legacy = DrawingDocument::open(&legacy_target).unwrap();
        assert_eq!(reopened_legacy.source(), Some(expected_rel));
        let mut preview = DrawingPreview::default();
        assert_eq!(preview.render(&reopened_legacy).unwrap().pages.len(), 1);

        // 2. Per-view explicit sources and linked sketch views across sheets.
        let drawing_path = models_dir.join("multi.mcadr-drawing");
        let target_path = nested_dir.join("multi_copy.mcadr-drawing");
        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        let source = ViewSource { document: PathBuf::from("part.json"), level: None, output: plate_id, occurrences: Vec::new() };
        session
            .add_view(
                0,
                DrawingView {
                    legacy_key: None,
                    side: None,
                    support: None,
                    plane: None,
                    parent: None,
                    section: None,
                    complex_section: None,
                    auxiliary: None,
                    local: None,
                    detail: None,
                    crop: None,
                    local_sections: Vec::new(),
                    breaks: Vec::new(),
                    detached: false,
                    id: Some(1),
                    direction: ProjectionDirection::Front,
                    origin: [40.0, 120.0],
                    scale: 1.0,
                    label_note: None,
                    label_offset: None,
                    arrow_offset: None,
                },
                Some(&source),
            )
            .unwrap();
        let sketch_view = SketchView::new(&drawing_path, &model_path, None, sketch_id, [120.0, 120.0], 1.0).unwrap();
        session.place_sketch_view(0, sketch_view).unwrap();
        session.add_sheet("ESKD", "A4").unwrap();
        session
            .add_view(
                1,
                DrawingView {
                    legacy_key: None,
                    side: None,
                    support: None,
                    plane: None,
                    parent: None,
                    section: None,
                    complex_section: None,
                    auxiliary: None,
                    local: None,
                    detail: None,
                    crop: None,
                    local_sections: Vec::new(),
                    breaks: Vec::new(),
                    detached: false,
                    id: Some(1),
                    direction: ProjectionDirection::Top,
                    origin: [50.0, 120.0],
                    scale: 1.0,
                    label_note: None,
                    label_offset: None,
                    arrow_offset: None,
                },
                Some(&source),
            )
            .unwrap();
        session.save_as(&target_path).unwrap();
        assert!(!session.is_modified());
        assert_eq!(session.doc().path(), target_path.as_path());
        for sheet_index in [0, 1] {
            let view_doc = session.doc().sheets()[sheet_index]["metadata"][VIEWS_KEY][0]["source"]["document"].as_str().unwrap();
            assert_eq!(Path::new(view_doc), expected_rel);
        }
        assert_eq!(session.doc().sketch_views(0).unwrap()[0].document, expected_rel);

        let reopened = DrawingDocument::open(&target_path).unwrap();
        assert_eq!(reopened.sketch_views(0).unwrap()[0].document, expected_rel);
        let rendered = preview.render(&reopened).unwrap();
        assert_eq!(rendered.pages.len(), 2);
        assert!(rendered.unavailable.is_empty(), "{:?}", rendered.unavailable);
        assert!(rendered.unavailable_sketches.is_empty(), "{:?}", rendered.unavailable_sketches);

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sheet_flat_on_second_sheet_and_alongside_views_with_save_as_and_pdf() {
        let dir = temp_dir("sheet-flat-any-sheet");
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        let moved = drawings.join("nested");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&moved).unwrap();
        let model_path = models.join("sheet.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_line_cut.json");
        fs::copy(fixture, &model_path).unwrap();
        let model_text = fs::read_to_string(&model_path).unwrap();
        let doc = crate::parse_doc(&model_text).unwrap();

        let drawing_path = drawings.join("sheet.drawing.json");
        let target_path = moved.join("sheet.drawing.json");
        let flats = ViewSource::flat_choices(&drawing_path, &model_path, &doc, None).unwrap();
        assert!(!flats.is_empty(), "expected at least one unfold output");
        let flat_choice = &flats[0];
        let choices = ViewSource::choices(&drawing_path, &model_path, &doc, None).unwrap();
        let body_source = choices.outputs[0].1.clone();

        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        session.update_sheet_format(0, "A3", Some("landscape")).unwrap();
        // Sheet 1 has an orthographic view AND a flat pattern at an explicit origin/scale.
        session
            .add_view(
                0,
                DrawingView {
                    legacy_key: None,
                    side: None,
                    support: None,
                    plane: None,
                    parent: None,
                    section: None,
                    complex_section: None,
                    auxiliary: None,
                    local: None,
                    detail: None,
                    crop: None,
                    local_sections: Vec::new(),
                    breaks: Vec::new(),
                    detached: false,
                    id: Some(1),
                    direction: ProjectionDirection::Front,
                    origin: [40.0, 100.0],
                    scale: 4.0,
                    label_note: None,
                    label_offset: None,
                    arrow_offset: None,
                },
                Some(&body_source),
            )
            .unwrap();
        let flat_on_sheet1 =
            FlatView { source: flat_choice.source.clone(), origin: Some([240.0, 100.0]), scale: Some(4.0), rotated_90: false, breaks: Vec::new() };
        session.set_sheet_flat(0, Some(flat_on_sheet1.clone())).unwrap();
        // Undo/redo on sheet flat.
        session.undo().unwrap();
        assert!(session.doc().sheet_flat(0).unwrap().is_none());
        session.redo().unwrap();
        assert_eq!(session.doc().sheet_flat(0).unwrap(), Some(flat_on_sheet1));

        // Sheet 2 is empty except for an auto-fitted flat pattern.
        session.add_sheet("ESKD", "A3").unwrap();
        let flat_on_sheet2 = FlatView { source: flat_choice.source.clone(), origin: None, scale: None, rotated_90: false, breaks: Vec::new() };
        session.set_sheet_flat(1, Some(flat_on_sheet2)).unwrap();

        let mut preview = DrawingPreview::default();
        let rendered = preview.render(session.doc()).unwrap();
        assert_eq!(rendered.pages.len(), 2);
        assert!(rendered.unavailable.is_empty(), "{:?}", rendered.unavailable);
        assert_eq!(rendered.pages[0].views.len(), 1);
        assert!(rendered.pages[0].unfold.is_some());
        assert!(rendered.pages[0].dimension_views.contains_key(&DimensionView::Flat));
        assert!(rendered.pages[0].dimension_views.contains_key(&DimensionView::Instance(1)));
        assert!(rendered.pages[1].views.is_empty());
        assert!(rendered.pages[1].unfold.is_some());
        assert!(rendered.pages[1].dimension_views.contains_key(&DimensionView::Flat));

        // Check save_as rebases metadata["flat"]["source"]["document"].
        session.save_as(&target_path).unwrap();
        let expected_rel = Path::new("../../models/sheet.json");
        for sheet_index in [0, 1] {
            let flat_doc = session.doc().sheets()[sheet_index]["metadata"][crate::drawing::FLAT_KEY]["source"]["document"].as_str().unwrap();
            assert_eq!(Path::new(flat_doc), expected_rel);
        }

        // Export PDF for both sheets.
        let pdf_path = moved.join("sheet.pdf");
        let page_count = crate::drawing::write_pdf_files([target_path.as_path()], None, None, &pdf_path, Default::default()).unwrap();
        assert_eq!(page_count, 2);
        let pdf_bytes = fs::read(&pdf_path).unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-"));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sheet_flat_discovers_and_renders_sheet_metal_body_without_unfold_feature() {
        let dir = temp_dir("sheet-flat-no-unfold");
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&drawings).unwrap();
        let model_path = models.join("sheet_flange.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_flange.json");
        fs::copy(fixture, &model_path).unwrap();
        let model_text = fs::read_to_string(&model_path).unwrap();
        let doc = crate::parse_doc(&model_text).unwrap();
        assert!(!doc.root.nodes().iter().any(|node| matches!(node.op, Op::Unfold { .. })), "fixture must not contain an explicit Op::Unfold node");

        let drawing_path = drawings.join("sheet_flange.drawing.json");
        let flats = ViewSource::flat_choices(&drawing_path, &model_path, &doc, None).unwrap();
        assert_eq!(flats.len(), 1, "expected the sheet-metal body output to be offered as a flat choice");
        let choice = &flats[0];
        assert_eq!(choice.name, "flanged");
        assert!(choice.size[0] > 0.0 && choice.size[1] > 0.0);

        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        session.update_sheet_format(0, "A3", Some("landscape")).unwrap();
        session
            .set_sheet_flat(0, Some(FlatView { source: choice.source.clone(), origin: None, scale: None, rotated_90: false, breaks: Vec::new() }))
            .unwrap();
        session.save().unwrap();

        let mut preview = DrawingPreview::default();
        let rendered = preview.render(session.doc()).unwrap();
        assert_eq!(rendered.pages.len(), 1);
        assert!(rendered.unavailable.is_empty(), "{:?}", rendered.unavailable);
        let page = &rendered.pages[0];
        assert_eq!(page.unfold, Some(("flanged".to_owned(), "flanged".to_owned())));
        assert!(page.dimension_views.contains_key(&DimensionView::Flat));
        assert!(
            page.strokes.iter().any(|stroke| matches!(
                stroke.element,
                mcadr_drawing::sheet::DrawingElement::BendUp | mcadr_drawing::sheet::DrawingElement::BendDown
            )),
            "expected bend lines on the rendered flat pattern page"
        );

        let pdf_a = drawings.join("a.pdf");
        let pdf_b = drawings.join("b.pdf");
        let count_a = crate::drawing::write_pdf_files([drawing_path.as_path()], None, None, &pdf_a, Default::default()).unwrap();
        let count_b = crate::drawing::write_pdf_files([drawing_path.as_path()], None, None, &pdf_b, Default::default()).unwrap();
        assert_eq!(count_a, 1);
        assert_eq!(count_b, 1);
        let bytes_a = fs::read(&pdf_a).unwrap();
        let bytes_b = fs::read(&pdf_b).unwrap();
        assert!(bytes_a.starts_with(b"%PDF-"));
        assert_eq!(bytes_a, bytes_b, "PDF export for body-derived flat pattern must be deterministic");

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn standalone_flat_sheet_auto_and_manual_bend_table_placement() {
        let dir = temp_dir("flat-bend-table-auto");
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&drawings).unwrap();
        let model_path = models.join("sheet_flange.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_flange.json");
        fs::copy(fixture, &model_path).unwrap();
        let doc = crate::parse_doc(&fs::read_to_string(&model_path).unwrap()).unwrap();

        let drawing_path = drawings.join("sheet_flange.drawing.json");
        let choice = ViewSource::flat_choices(&drawing_path, &model_path, &doc, None).unwrap().remove(0);

        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        session.update_sheet_format(0, "A3", Some("landscape")).unwrap();
        session
            .set_sheet_flat(0, Some(FlatView { source: choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() }))
            .unwrap();
        assert_eq!(session.sheet_bend_table(0), None);

        let std_tpl = session.doc().sheet_standard(0).unwrap();
        let spec = mcadr_drawing::sheet::SheetSpec {
            format: "A3".into(),
            orientation: Some(Orientation::Landscape),
            title_block: None,
            gap_mm: None,
            properties: BTreeMap::new(),
        };

        // 1. Default config (`auto_insert_bend_table == true`) inserts compact 4-column "Простой" table flush above title block.
        let mut preview = DrawingPreview::default();
        let rendered = preview.render(session.doc()).unwrap();
        let page = &rendered.pages[0];
        assert!(page.has_flat_view);
        assert!(page.bend_table_shown);
        assert_eq!(page.bend_table_override, None);
        let texts: Vec<&str> = page.sheet.texts.iter().map(|t| t.text.as_str()).collect();
        for header in ["№ сгиба", "Направление", "Угол сгиба, °", "R сгиба, мм"] {
            assert!(texts.contains(&header), "missing simple header `{header}` in {texts:?}");
        }
        assert!(!texts.contains(&"Код оборудования"), "unexpected Macros header in simple table");
        let tb = mcadr_drawing::sheet::title_block_rect(&std_tpl, &spec, page.sheet.frame).unwrap();
        let tb_top = tb.y + tb.h;
        let expected_h = (mcadr_bends::BendTableTemplate::simple_default().header_row_count() + 1) as f64 * 6.0;
        let table_lines: Vec<_> = page
            .sheet
            .lines
            .iter()
            .filter(|l| {
                l.from[1] >= tb_top - 1e-6
                    && l.to[1] >= tb_top - 1e-6
                    && l.from[1] <= tb_top + expected_h + 1e-6
                    && l.to[1] <= tb_top + expected_h + 1e-6
            })
            .filter(|l| l.from[0] >= tb.x - 1e-6 && l.to[0] >= tb.x - 1e-6)
            .collect();
        let min_x = table_lines.iter().map(|l| l.from[0].min(l.to[0])).fold(f64::INFINITY, f64::min);
        let max_x = table_lines.iter().map(|l| l.from[0].max(l.to[0])).fold(f64::NEG_INFINITY, f64::max);
        let min_y = table_lines.iter().map(|l| l.from[1].min(l.to[1])).fold(f64::INFINITY, f64::min);
        assert!((min_y - tb_top).abs() < 1e-6, "bend table must sit flush above title block: {min_y} vs {tb_top}");
        assert!((max_x - min_x - tb.w).abs() < 1e-6, "bend table must match title block width {}: got {}", tb.w, max_x - min_x);

        // 2. Switching `active_table_template` to "Производство (Macros)" renders the 12-column Macros table.
        let macros_cfg = mcadr_bends::PartBendingConfig { active_table_template: "Производство (Macros)".into(), ..Default::default() };
        preview.set_bending_config(macros_cfg);
        let rendered_macros = preview.render(session.doc()).unwrap();
        let macros_page = &rendered_macros.pages[0];
        assert!(macros_page.has_flat_view);
        assert!(macros_page.bend_table_shown);
        let macros_texts: Vec<&str> = macros_page.sheet.texts.iter().map(|t| t.text.as_str()).collect();
        for header in ["№ сгиба", "Направление", "Угол сгиба, °", "R сгиба, мм", "Код оборудования", "Инструмент", "Матрица", "Пуансон", "Примеч."]
        {
            assert!(macros_texts.contains(&header), "missing Macros header `{header}` in {macros_texts:?}");
        }
        let macros_h = (mcadr_bends::BendTableTemplate::macros_default().header_row_count() + 1) as f64 * 6.0;
        let macros_top_line = macros_page
            .sheet
            .lines
            .iter()
            .filter(|l| (l.from[1] - l.to[1]).abs() < 1e-6 && l.from[0] >= tb.x - 1e-6 && l.to[0] >= tb.x - 1e-6)
            .map(|l| l.from[1])
            .filter(|&y| y >= tb_top - 1e-6 && y <= tb_top + macros_h + 1e-6)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!((macros_top_line - (tb_top + macros_h)).abs() < 1e-6, "Macros table height mismatch: {macros_top_line} vs {}", tb_top + macros_h);

        // 3. `auto_insert_bend_table == false`: hidden by default, shown via `set_sheet_bend_table(0, Some(true))`.
        let auto_off = mcadr_bends::PartBendingConfig { auto_insert_bend_table: false, ..Default::default() };
        preview.set_bending_config(auto_off);
        let off_page = &preview.render(session.doc()).unwrap().pages[0];
        assert!(off_page.has_flat_view);
        assert!(!off_page.bend_table_shown);
        assert_eq!(off_page.bend_table_override, None);
        assert!(!off_page.sheet.texts.iter().any(|t| t.text == "№ сгиба"));

        session.set_sheet_bend_table(0, Some(true)).unwrap();
        assert_eq!(session.sheet_bend_table(0), Some(true));
        let forced_on = &preview.render(session.doc()).unwrap().pages[0];
        assert!(forced_on.has_flat_view);
        assert!(forced_on.bend_table_shown);
        assert_eq!(forced_on.bend_table_override, Some(true));
        assert!(forced_on.sheet.texts.iter().any(|t| t.text == "№ сгиба"));

        // Undo reverts the override back to None.
        session.undo().unwrap();
        assert_eq!(session.sheet_bend_table(0), None);

        // 4. `set_sheet_bend_table(0, Some(false))` hides it even when `auto_insert_bend_table == true`.
        preview.set_bending_config(mcadr_bends::PartBendingConfig::default());
        session.set_sheet_bend_table(0, Some(false)).unwrap();
        assert_eq!(session.sheet_bend_table(0), Some(false));
        let forced_off = &preview.render(session.doc()).unwrap().pages[0];
        assert!(forced_off.has_flat_view);
        assert!(!forced_off.bend_table_shown);
        assert_eq!(forced_off.bend_table_override, Some(false));
        assert!(!forced_off.sheet.texts.iter().any(|t| t.text == "№ сгиба"));

        // Clearing override restores default visibility.
        session.set_sheet_bend_table(0, None).unwrap();
        assert_eq!(session.sheet_bend_table(0), None);
        assert!(preview.render(session.doc()).unwrap().pages[0].bend_table_shown);

        // 5. Custom bend table origin persists across preview and save/reopen PDF export.
        let default_rect = preview.render(session.doc()).unwrap().pages[0].bend_table_rect.expect("default bend table rect");
        assert!((default_rect[1] - tb_top).abs() < 1e-6);

        session.set_sheet_bend_table_origin(0, Some([25.0, 10.0])).unwrap();
        let moved_page = &preview.render(session.doc()).unwrap().pages[0];
        let moved_rect = moved_page.bend_table_rect.expect("moved bend table rect");
        assert!((moved_rect[0] - 25.0).abs() < 1e-6);
        assert!((moved_rect[1] - 10.0).abs() < 1e-6);
        assert!((moved_rect[2] - default_rect[2]).abs() < 1e-6);
        assert!((moved_rect[3] - default_rect[3]).abs() < 1e-6);

        session.save().unwrap();
        let reopened = DrawingDocument::open(&drawing_path).unwrap();
        let reopened_rect = preview.render(&reopened).unwrap().pages[0].bend_table_rect.expect("reopened bend table rect");
        assert!((reopened_rect[0] - 25.0).abs() < 1e-6);
        assert!((reopened_rect[1] - 10.0).abs() < 1e-6);

        let pdf_path = dir.join("moved_bend_table.pdf");
        let pdf_settings = super::super::DrawingRenderSettings::default();
        super::super::command::run_drawing_with_settings(
            &super::super::command::DrawingCommand {
                path: drawing_path,
                edits: Vec::new(),
                save: false,
                pdf: Some(pdf_path.clone()),
                monochrome: None,
                thin_lines: None,
            },
            &pdf_settings,
        )
        .unwrap();
        let pdf_bytes = fs::read(&pdf_path).unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-"));

        // Resetting origin puts it back above the title block.
        session.set_sheet_bend_table_origin(0, None).unwrap();
        let reset_rect = preview.render(session.doc()).unwrap().pages[0].bend_table_rect.expect("reset bend table rect");
        assert!((reset_rect[0] - default_rect[0]).abs() < 1e-6);
        assert!((reset_rect[1] - default_rect[1]).abs() < 1e-6);

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn auto_dimension_bends_adds_backgauge_dimensions_in_preview_and_pdf() {
        let dir = temp_dir("flat-auto-dim-bends");
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&drawings).unwrap();
        let model_path = models.join("sheet_flange.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_flange.json");
        fs::copy(fixture, &model_path).unwrap();
        let doc = crate::parse_doc(&fs::read_to_string(&model_path).unwrap()).unwrap();

        let drawing_path = drawings.join("sheet_flange.drawing.json");
        let choice = ViewSource::flat_choices(&drawing_path, &model_path, &doc, None).unwrap().remove(0);
        let output_id = choice.source.output.0;

        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        session.update_sheet_format(0, "A3", Some("landscape")).unwrap();
        session
            .set_sheet_flat(0, Some(FlatView { source: choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() }))
            .unwrap();
        session.save().unwrap();

        // With auto_dimension_bends == false (default), only the 2 overall dimensions are placed.
        let mut preview = DrawingPreview::default();
        let off_page = &preview.render(session.doc()).unwrap().pages[0];
        assert!(off_page.has_flat_view);
        assert_eq!(off_page.dimensions.dimensions.len(), 2);

        // With auto_dimension_bends == true, each bend with a backgauge distance gets a linear dimension.
        let graph = crate::build_doc(&model_path, None, &doc).unwrap();
        let evaluation = Evaluator::default().evaluate(&graph);
        let ix = graph.nodes().iter().position(|n| n.id == output_id).unwrap() as u32;
        let flat = crate::session::flat_of_in_graph(&doc, None, None, &graph, &evaluation, ix, None).unwrap();
        let expected_backgauges: Vec<f64> =
            mcadr_bends::compute_flat_bend_dimensions(&flat, &flat.bend_groups()).into_iter().map(|d| d.distance_mm).collect();
        assert!(!expected_backgauges.is_empty(), "expected at least one bend backgauge distance");

        let auto_cfg = mcadr_bends::PartBendingConfig { auto_dimension_bends: true, ..Default::default() };
        preview.set_bending_config(auto_cfg.clone());
        let on_page = &preview.render(session.doc()).unwrap().pages[0];
        assert!(on_page.has_flat_view);
        assert_eq!(on_page.dimensions.dimensions.len(), 2 + expected_backgauges.len());
        let placed_nominals: Vec<f64> = on_page.dimensions.dimensions[2..]
            .iter()
            .map(|d| match d.geometry {
                crate::drawing::PlacedGeometry::Linear(ref l, _) => l.nominal_mm,
                _ => panic!("expected linear bend dimension"),
            })
            .collect();
        for bg in &expected_backgauges {
            assert!(placed_nominals.iter().any(|&n| (n - bg).abs() < 1e-6), "missing backgauge dimension {bg} in {placed_nominals:?}");
        }

        // PDF export also succeeds with auto_dimension_bends == true.
        let pdf_path = dir.join("auto_dim.pdf");
        let settings = super::super::DrawingRenderSettings { flat_bend_line_types: None, bending_config: auto_cfg };
        super::super::command::run_drawing_with_settings(
            &super::super::command::DrawingCommand {
                path: drawing_path,
                edits: Vec::new(),
                save: false,
                pdf: Some(pdf_path.clone()),
                monochrome: None,
                thin_lines: None,
            },
            &settings,
        )
        .unwrap();
        let pdf_bytes = fs::read(&pdf_path).unwrap();
        assert!(pdf_bytes.starts_with(b"%PDF-"));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sheet_bend_callout_overrides_persist_with_undo_and_render() {
        let dir = temp_dir("bend-callout-overrides");
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&drawings).unwrap();
        let model_path = models.join("sheet_v_tabs.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_v_tabs.json");
        fs::copy(fixture, &model_path).unwrap();
        let doc = crate::parse_doc(&fs::read_to_string(&model_path).unwrap()).unwrap();
        let drawing_path = drawings.join("sheet_v_tabs.drawing.json");
        let choice = ViewSource::flat_choices(&drawing_path, &model_path, &doc, None).unwrap().remove(0);
        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        session.update_sheet_format(0, "A4", Some("landscape")).unwrap();
        session
            .set_sheet_flat(0, Some(FlatView { source: choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() }))
            .unwrap();
        let mut preview = DrawingPreview::default();
        let base = preview.render(session.doc()).unwrap();
        let page = &base.pages[0];
        assert_eq!(page.bend_total_count, 3);
        let key = page.bend_callouts.iter().find(|callout| callout.order == 1).unwrap().key.clone();
        let ls_key = page.bend_callouts.iter().find(|callout| callout.key == BEND_LS_CALLOUT_KEY).unwrap().key.clone();

        session.set_sheet_bend_callout_placement(0, &key, Some([123.0, 45.0])).unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][BEND_CALLOUTS_KEY][key.as_str()]["placement"], json!([123.0, 45.0]));
        session.set_sheet_bend_callout_note(0, &key, Some("  прим.  ".into())).unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][BEND_CALLOUTS_KEY][key.as_str()]["note"], json!("прим."));
        session.set_sheet_bend_callout_hidden(0, &ls_key, true).unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][BEND_CALLOUTS_KEY][ls_key.as_str()]["hidden"], json!(true));

        let rendered = preview.render(session.doc()).unwrap();
        let page = &rendered.pages[0];
        let callout = page.bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(callout.is_manual && !callout.hidden);
        assert_eq!(callout.placement, [123.0, 45.0]);
        assert_eq!(callout.note.as_deref(), Some("прим."));
        assert!(page.sheet.texts.iter().any(|text| text.text == "прим."));
        let ls = page.bend_callouts.iter().find(|callout| callout.key == ls_key).unwrap();
        assert!(ls.hidden);
        assert!(!page.sheet.texts.iter().any(|text| text.text == "ЛС (3)"));

        // Undo removes the hidden flag, redo restores it.
        session.undo().unwrap();
        assert!(session.doc().sheets()[0]["metadata"][BEND_CALLOUTS_KEY].get(ls_key.as_str()).is_none());
        session.redo().unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][BEND_CALLOUTS_KEY][ls_key.as_str()]["hidden"], json!(true));

        // `show_all_bend_callouts` clears hidden flags and drops default records.
        session.show_all_bend_callouts(0).unwrap();
        let shown = preview.render(session.doc()).unwrap();
        let ls = shown.pages[0].bend_callouts.iter().find(|callout| callout.key == ls_key).unwrap();
        assert!(!ls.hidden);
        assert!(shown.pages[0].sheet.texts.iter().any(|text| text.text == "ЛС (3)"));
        assert!(session.doc().sheets()[0]["metadata"][BEND_CALLOUTS_KEY].get(ls_key.as_str()).is_none());

        // Clearing manual placement/note removes the last override record and the metadata key.
        session.set_sheet_bend_callout_placement(0, &key, None).unwrap();
        assert!(session.doc().sheets()[0]["metadata"][BEND_CALLOUTS_KEY].get(key.as_str()).is_some());
        session.set_sheet_bend_callout_note(0, &key, None).unwrap();
        assert!(session.doc().sheets()[0]["metadata"].get(BEND_CALLOUTS_KEY).is_none());
        let normal = preview.render(session.doc()).unwrap();
        let callout = normal.pages[0].bend_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(!callout.is_manual && !callout.hidden);

        // Blank notes are treated as absent and do not create a metadata record.
        session.set_sheet_bend_callout_note(0, &key, Some("   ".into())).unwrap();
        assert!(session.doc().sheets()[0]["metadata"].get(BEND_CALLOUTS_KEY).is_none());

        // Validation rejects empty keys, non-finite coordinates and unknown sheets.
        assert!(session.set_sheet_bend_callout_placement(0, "  ", Some([1.0, 2.0])).is_err());
        assert!(session.set_sheet_bend_callout_placement(0, &key, Some([f64::NAN, 2.0])).is_err());
        assert!(session.set_sheet_bend_callout_note(1, &key, Some("x".into())).is_err());
        assert!(session.show_all_bend_callouts(3).is_err());

        // Saved overrides survive reopening.
        session.set_sheet_bend_callout_placement(0, &key, Some([100.0, 80.0])).unwrap();
        session.save().unwrap();
        let reopened = DrawingDocument::open(&drawing_path).unwrap();
        assert_eq!(reopened.sheets()[0]["metadata"][BEND_CALLOUTS_KEY][key.as_str()]["placement"], json!([100.0, 80.0]));
        let page = preview.render(&reopened).unwrap().pages.remove(0);
        assert!(!page.bend_table_rows.is_empty(), "bend table rows persist on the flat sheet");

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn opens_legacy_drawing_format() {
        let dir = std::env::temp_dir().join(format!("mcadr-legacy-drawing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("legacy.drawing.json");
        let text = json!({
            "format": LEGACY_DRAWING_FORMAT,
            "sheets": [sheet_fields("sheet", "ESKD", "A4")]
        })
        .to_string();
        fs::write(&path, text).unwrap();
        let doc = DrawingDocument::open(&path).unwrap();
        assert_eq!(doc.sheets().len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_views_array_renders_empty_sheet_without_body() {
        let dir = std::env::temp_dir().join(format!("mcadr-empty-views-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("empty_views.mdw");
        let mut sheet = sheet_fields("sheet", "ESKD", "A4");
        sheet.insert("metadata".into(), json!({ VIEWS_KEY: [] }));
        let text = json!({
            "format": DRAWING_FORMAT,
            "sheets": [sheet]
        })
        .to_string();
        fs::write(&path, text).unwrap();
        let graph = load_pdf_graph(&path, None).unwrap();
        let evaluation = Evaluator::default().evaluate(&graph);
        let (pages, _) = super::super::document_pages(&graph, &evaluation, None).expect("empty views array should render an empty sheet");
        assert_eq!(pages.len(), 1);
        assert!(pages[0].views.is_empty());
        assert!(!pages[0].has_flat_view);
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn sheet_hole_table_and_callout_overrides_persist_with_undo_and_render() {
        use super::super::dimensions::{Anchor, AnchorKind};
        let dir = temp_dir("hole-callout-overrides");
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&drawings).unwrap();
        let model_path = models.join("sheet_pattern_cuts.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_pattern_cuts.json");
        fs::copy(fixture, &model_path).unwrap();
        let doc = crate::parse_doc(&fs::read_to_string(&model_path).unwrap()).unwrap();
        let drawing_path = drawings.join("pattern.drawing.json");
        let choice = ViewSource::flat_choices(&drawing_path, &model_path, &doc, None).unwrap().remove(0);
        let mut session = DrawingSession::new_empty(&drawing_path).unwrap();
        session.update_sheet_format(0, "A4", Some("landscape")).unwrap();
        session
            .set_sheet_flat(0, Some(FlatView { source: choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() }))
            .unwrap();
        session.save().unwrap();
        let mut preview = DrawingPreview::default();
        let base = preview.render(session.doc()).unwrap().pages.remove(0);
        let view = base.dimension_views.iter().find(|(_, geometry)| !geometry.hole_circles().is_empty()).map(|(&view, _)| view).unwrap();
        let config = HoleTableConfig { view, mode: Some(mcadr_drawing::sheet::HoleTableMode::Summary), marker: None, sort_order: None, datum: None };
        session.set_sheet_hole_table(0, Some(config.clone())).unwrap();
        session.set_sheet_hole_table_origin(0, Some([180.0, 60.0])).unwrap();
        // Re-setting the table keeps the manual origin.
        session.set_sheet_hole_table(0, Some(config.clone())).unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][HOLE_TABLE_ORIGIN_KEY], json!([180.0, 60.0]));
        let page = preview.render(session.doc()).unwrap().pages.remove(0);
        assert!(page.hole_table_shown);
        assert_eq!(page.hole_table_mode, Some(mcadr_drawing::sheet::HoleTableMode::Summary));
        assert_eq!(page.hole_callouts.len(), 6);
        let key = page.hole_callouts[0].key.clone();
        let key2 = page.hole_callouts[1].key.clone();

        session.set_sheet_hole_callout_placement(0, &key, Some([150.0, 120.0])).unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][HOLE_CALLOUTS_KEY][key.as_str()]["placement"], json!([150.0, 120.0]));
        session.set_sheet_hole_callout_note(0, &key, Some("  прим.  ".into())).unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][HOLE_CALLOUTS_KEY][key.as_str()]["note"], json!("прим."));
        session.set_sheet_hole_callout_hidden(0, &key2, true).unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][HOLE_CALLOUTS_KEY][key2.as_str()]["hidden"], json!(true));

        let rendered = preview.render(session.doc()).unwrap().pages.remove(0);
        let callout = rendered.hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert!(callout.is_manual && !callout.hidden);
        assert_eq!(callout.placement, [150.0, 120.0]);
        assert_eq!(callout.note.as_deref(), Some("прим."));
        assert!(rendered.sheet.texts.iter().any(|text| text.text == "прим."));
        assert!(rendered.hole_callouts.iter().find(|callout| callout.key == key2).unwrap().hidden);

        session.undo().unwrap();
        assert!(session.doc().sheets()[0]["metadata"][HOLE_CALLOUTS_KEY].get(key2.as_str()).is_none());
        session.redo().unwrap();
        assert_eq!(session.doc().sheets()[0]["metadata"][HOLE_CALLOUTS_KEY][key2.as_str()]["hidden"], json!(true));

        session.show_all_hole_callouts(0).unwrap();
        let shown = preview.render(session.doc()).unwrap().pages.remove(0);
        assert!(!shown.hole_callouts.iter().find(|callout| callout.key == key2).unwrap().hidden);
        assert!(session.doc().sheets()[0]["metadata"][HOLE_CALLOUTS_KEY].get(key2.as_str()).is_none());

        session.set_sheet_hole_callout_placement(0, &key, None).unwrap();
        assert!(session.doc().sheets()[0]["metadata"][HOLE_CALLOUTS_KEY].get(key.as_str()).is_some());
        session.set_sheet_hole_callout_note(0, &key, None).unwrap();
        assert!(session.doc().sheets()[0]["metadata"].get(HOLE_CALLOUTS_KEY).is_none());
        let normal = preview.render(session.doc()).unwrap().pages.remove(0);
        assert!(!normal.hole_callouts.iter().find(|callout| callout.key == key).unwrap().is_manual);

        // Blank notes are treated as absent and create no metadata record.
        session.set_sheet_hole_callout_note(0, &key, Some("   ".into())).unwrap();
        assert!(session.doc().sheets()[0]["metadata"].get(HOLE_CALLOUTS_KEY).is_none());

        // Validation rejects empty keys, non-finite coordinates, bad anchors and unknown sheets.
        assert!(session.set_sheet_hole_callout_placement(0, "  ", Some([1.0, 2.0])).is_err());
        assert!(session.set_sheet_hole_callout_placement(0, &key, Some([f64::NAN, 2.0])).is_err());
        assert!(session.set_sheet_hole_callout_note(1, &key, Some("x".into())).is_err());
        assert!(session.show_all_hole_callouts(3).is_err());
        assert!(session.set_sheet_hole_table_origin(0, Some([f64::INFINITY, 0.0])).is_err());
        let invalid_anchor = HoleTableConfig { datum: Some(Anchor { id: "not-a-topoid".into(), kind: AnchorKind::Center }), ..config.clone() };
        assert!(session.set_sheet_hole_table(0, Some(invalid_anchor)).is_err());
        let empty_anchor = HoleTableConfig { datum: Some(Anchor { id: "   ".into(), kind: AnchorKind::Center }), ..config.clone() };
        assert!(session.set_sheet_hole_table(0, Some(empty_anchor)).is_err());
        let valid_anchor = HoleTableConfig {
            datum: Some(Anchor { id: format!("{:?}", mcadr_brep::TopoId::derive("ok").finish()), kind: AnchorKind::Center }),
            ..config.clone()
        };
        session.set_sheet_hole_table(0, Some(valid_anchor)).unwrap();

        // Removing the table clears its manual origin and restores the default page state.
        session.set_sheet_hole_table_origin(0, Some([100.0, 40.0])).unwrap();
        session.set_sheet_hole_table(0, None).unwrap();
        assert!(session.doc().sheets()[0]["metadata"].get(HOLE_TABLE_KEY).is_none());
        assert!(session.doc().sheets()[0]["metadata"].get(HOLE_TABLE_ORIGIN_KEY).is_none());
        let plain = preview.render(session.doc()).unwrap().pages.remove(0);
        assert!(!plain.hole_table_shown && plain.hole_callouts.is_empty());
        assert_eq!(plain.hole_table_rows.len(), 0);
        assert_eq!(plain.hole_table_view, None);
        assert_eq!(plain.hole_table_config, None);

        // Saved config and overrides survive reopening.
        session.set_sheet_hole_table(0, Some(config)).unwrap();
        session.set_sheet_hole_callout_placement(0, &key, Some([100.0, 80.0])).unwrap();
        session.save().unwrap();
        let reopened = DrawingDocument::open(&drawing_path).unwrap();
        assert_eq!(reopened.sheets()[0]["metadata"][HOLE_CALLOUTS_KEY][key.as_str()]["placement"], json!([100.0, 80.0]));
        let page = preview.render(&reopened).unwrap().pages.remove(0);
        assert!(page.hole_table_shown);
        let callout = page.hole_callouts.iter().find(|callout| callout.key == key).unwrap();
        assert_eq!(callout.placement, [100.0, 80.0]);
        assert_eq!(page.hole_table_rows.len(), 1);

        fs::remove_dir_all(dir).unwrap();
    }
}
