//! Links between model outputs and drawing views (D457, D458), resolved without a UI:
//! finding drawings for a model output in open tabs or the project's drawing folder, and
//! resolving the model target of a drawing view.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use mcadr_model::drawing::dimensions::DimensionView;
use mcadr_model::drawing::{DrawingDocument, DrawingPage, ProjectionDirection, VIEWS_KEY, ViewReference};
use mcadr_model::workspace;
use serde_json::{Map, Value};

/// A model output selected by a drawing source: model file, optional configuration level and
/// output body feature name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ModelLink {
    /// Normalized absolute path of the model document.
    pub document: PathBuf,
    /// Model configuration `level`; `None` is the root.
    pub level: Option<String>,
    /// Name of the output body feature in the model graph.
    pub body: String,
}

/// A root drawing view that links a model output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawingLink {
    /// Normalized absolute path of the drawing document.
    pub drawing: PathBuf,
    /// Sheet name.
    pub sheet: String,
    /// Root view key on the sheet; derived views inherit its source.
    pub view: DimensionView,
}

/// A model target resolved from a drawing view: which model output and which view direction.
#[derive(Clone, Debug, PartialEq)]
pub struct PartTarget {
    pub model: ModelLink,
    pub direction: ProjectionDirection,
}

/// Why a model target cannot be resolved from a drawing. The UI formats the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    /// The drawing cannot be read or its view metadata is invalid.
    Document(String),
    /// The drawing has no sheet at this document index.
    UnknownSheet { index: usize },
    /// The selected rendered page index does not exist.
    UnknownPage { page: usize },
    /// The selected page names no sheet of the drawing document.
    UnknownSheetName { name: String },
    /// The sheet has no rendered page.
    MissingPage { sheet: String },
    /// The sheet has no root view with a model source (local fragments or no views).
    NoSource { sheet: String },
    /// The selected or root view is absent from the rendered page.
    UnknownView { view: DimensionView },
    /// A source exists, but its evaluated output is unavailable (model file missing, invalid or
    /// without that body).
    TargetUnavailable { document: PathBuf, sheet: String, view: DimensionView },
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Document(error) => f.write_str(error),
            Self::UnknownSheet { index } => write!(f, "no drawing sheet at index {index}"),
            Self::UnknownPage { page } => write!(f, "no rendered drawing page at index {page}"),
            Self::UnknownSheetName { name } => write!(f, "no drawing sheet named `{name}`"),
            Self::MissingPage { sheet } => write!(f, "sheet `{sheet}` has no rendered page"),
            Self::NoSource { sheet } => write!(f, "sheet `{sheet}` has no root view with a model source"),
            Self::UnknownView { view } => write!(f, "drawing view {view:?} is not placed on the sheet"),
            Self::TargetUnavailable { document, sheet, view } => {
                write!(f, "source `{}` of sheet `{sheet}` view {view:?} is unavailable", document.display())
            }
        }
    }
}

impl std::error::Error for LinkError {}

/// Absolute path normalized with `.`/`..` removed, resolved through filesystem links when the
/// path exists. A missing path resolves its nearest existing ancestor the same way and keeps
/// the remaining tail; on Windows the `\\?\` verbatim prefix is removed.
pub fn normalize_path(path: &Path) -> Result<PathBuf, String> {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Ok(clean_path(canonical));
    }
    let joined = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().map_err(|error| error.to_string())?.join(path) };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => normalized.push(component.as_os_str()),
        }
    }
    let mut ancestor = normalized.as_path();
    let mut tail = Vec::new();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(ancestor) {
            let mut out = clean_path(canonical);
            for part in tail.iter().rev() {
                out.push(part);
            }
            return Ok(out);
        }
        let Some(name) = ancestor.file_name() else { break };
        tail.push(name.to_os_string());
        let Some(parent) = ancestor.parent() else { break };
        if parent == ancestor {
            break;
        }
        ancestor = parent;
    }
    Ok(normalized)
}

fn clean_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        const PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
        if !wide.starts_with(&PREFIX) {
            return path;
        }
        let rest = &wide[PREFIX.len()..];
        let is_unc = rest.len() >= 4
            && rest[3] == b'\\' as u16
            && rest[..3]
                .iter()
                .zip([b'U' as u16, b'N' as u16, b'C' as u16])
                .all(|(actual, expected)| *actual == expected || *actual == u16::from((expected as u8).to_ascii_lowercase()));
        let out = if is_unc {
            let mut out = Vec::with_capacity(rest.len() - 2);
            out.extend_from_slice(&[b'\\' as u16, b'\\' as u16]);
            out.extend_from_slice(&rest[4..]);
            out
        } else {
            rest.to_vec()
        };
        return PathBuf::from(OsString::from_wide(&out));
    }
    #[cfg(not(windows))]
    {
        path
    }
}

/// The model output a drawing source names: either an explicit output ID or a legacy body name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum IndexedOutput {
    Output(ViewReference),
    Body(String),
}

/// One root source ready for matching against a [`ModelLink`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct IndexedSource {
    document: PathBuf,
    level: Option<String>,
    output: IndexedOutput,
    link: DrawingLink,
}

impl IndexedSource {
    fn matches(&self, document: &Path, model: &ModelLink) -> bool {
        self.document.as_path() == document
            && self.level == model.level
            && match &self.output {
                IndexedOutput::Output(output) => *output == ViewReference::feature(&model.body),
                IndexedOutput::Body(body) => *body == model.body,
            }
    }
}

fn metadata_view_key(view: &Value) -> Option<DimensionView> {
    if let Some(id) = view.get("id").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok()) {
        return Some(DimensionView::Instance(id));
    }
    match view.get("direction").and_then(Value::as_str) {
        Some("front") => Some(DimensionView::Front),
        Some("top") => Some(DimensionView::Top),
        Some("left") => Some(DimensionView::Left),
        Some("flat") => Some(DimensionView::Flat),
        _ => None,
    }
}

/// The first root view key of a sheet's metadata, if the sheet has any views.
fn legacy_first_view(sheet: &Map<String, Value>) -> Option<DimensionView> {
    let views = sheet.get("metadata")?.get(VIEWS_KEY)?.as_array()?;
    views.iter().find(|view| view.get("parent").is_none_or(Value::is_null)).and_then(metadata_view_key)
}

fn sources_in_document(doc: &DrawingDocument, drawing_path: &Path) -> Result<Vec<IndexedSource>, String> {
    let drawing = normalize_path(drawing_path)?;
    let mut out = Vec::new();
    let roots = doc.root_sources()?;
    if roots.is_empty()
        && let Some(source) = doc.source()
    {
        let document = normalize_path(&drawing_path.with_file_name(source))?;
        let names: BTreeSet<&str> = doc.sheets().iter().filter_map(|sheet| sheet.get("name").and_then(Value::as_str)).collect();
        for sheet in doc.sheets() {
            let name = sheet.get("name").and_then(Value::as_str).ok_or("missing sheet name")?;
            let view = legacy_first_view(sheet).unwrap_or(DimensionView::Front);
            let Some(inputs) = sheet.get("inputs").and_then(Value::as_array) else { continue };
            for body in inputs.iter().filter_map(Value::as_str) {
                if names.iter().any(|other| *other != name && *other == body) {
                    continue;
                }
                out.push(IndexedSource {
                    document: document.clone(),
                    level: None,
                    output: IndexedOutput::Body(body.to_owned()),
                    link: DrawingLink { drawing: drawing.clone(), sheet: name.to_owned(), view },
                });
            }
        }
        return Ok(out);
    }
    for root in roots {
        let document = normalize_path(&root.source.resolved_document(drawing_path)?)?;
        out.push(IndexedSource {
            document,
            level: root.source.level.clone(),
            output: IndexedOutput::Output(root.source.output),
            link: DrawingLink { drawing: drawing.clone(), sheet: root.sheet_name, view: root.view },
        });
    }
    Ok(out)
}

/// Root views of `doc` whose source matches `model` by document path, level and output body.
/// Explicit root sources (D457) come first; legacy document-wide sources match by body name.
/// Ordered by sheet, then root view key.
pub fn drawing_links_in_document(doc: &DrawingDocument, drawing_path: &Path, model: &ModelLink) -> Result<Vec<DrawingLink>, String> {
    let document = normalize_path(&model.document)?;
    Ok(sources_in_document(doc, drawing_path)?.into_iter().filter(|source| source.matches(&document, model)).map(|source| source.link).collect())
}

/// Resolve the model target of a drawing sheet view. With `selected` the view's own direction
/// and inherited root source are used; without it the sheet's first root source and view.
pub fn part_target_from_drawing(
    doc: &DrawingDocument,
    drawing_path: &Path,
    pages: &[DrawingPage],
    sheet_index: usize,
    selected: Option<(usize, DimensionView)>,
) -> Result<PartTarget, LinkError> {
    let (sheet, selected_page, selected_view) = match selected {
        Some((page_index, view)) => {
            let page = pages.get(page_index).ok_or(LinkError::UnknownPage { page: page_index })?;
            let sheet = doc
                .sheets()
                .iter()
                .position(|sheet| sheet.get("name").and_then(Value::as_str) == Some(page.name.as_str()))
                .ok_or_else(|| LinkError::UnknownSheetName { name: page.name.clone() })?;
            (sheet, Some(page_index), Some(view))
        }
        None => {
            if sheet_index >= doc.sheets().len() {
                return Err(LinkError::UnknownSheet { index: sheet_index });
            }
            (sheet_index, None, None)
        }
    };
    let sheet_name = doc
        .sheets()
        .get(sheet)
        .and_then(|sheet| sheet.get("name"))
        .and_then(Value::as_str)
        .ok_or(LinkError::UnknownSheet { index: sheet })?
        .to_owned();
    let sheet_row = doc.sheets().get(sheet).ok_or(LinkError::UnknownSheet { index: sheet })?;
    let roots = doc.root_sources().map_err(LinkError::Document)?;
    if let Some(first) = roots.into_iter().find(|root| root.sheet == sheet) {
        let (root, source) = match selected_view {
            Some(view) => doc
                .view_source_with_root(sheet, view)
                .map_err(|_| LinkError::UnknownView { view })?
                .ok_or_else(|| LinkError::NoSource { sheet: sheet_name.clone() })?,
            None => (first.view, first.source),
        };
        let page = match selected_page {
            Some(index) => pages.get(index).ok_or(LinkError::UnknownPage { page: index })?,
            None => pages.iter().find(|page| page.name == sheet_name).ok_or_else(|| LinkError::MissingPage { sheet: sheet_name.clone() })?,
        };
        let document = normalize_path(&source.resolved_document(drawing_path).map_err(LinkError::Document)?).map_err(LinkError::Document)?;
        let target = page.targets.get(&root).ok_or_else(|| LinkError::TargetUnavailable {
            document: document.clone(),
            sheet: sheet_name.clone(),
            view: root,
        })?;
        let view_key = selected_view.unwrap_or(root);
        let view = page.views.iter().find(|view| view.key() == view_key).ok_or(LinkError::UnknownView { view: view_key })?;
        return Ok(PartTarget { model: ModelLink { document, level: source.level, body: target.name.clone() }, direction: view.direction });
    }
    let Some(source) = doc.source() else {
        return Err(LinkError::NoSource { sheet: sheet_name });
    };
    let document = normalize_path(&drawing_path.with_file_name(source)).map_err(LinkError::Document)?;
    let root_view = selected_view.or_else(|| legacy_first_view(sheet_row)).unwrap_or(DimensionView::Front);
    if !document.is_file() {
        return Err(LinkError::TargetUnavailable { document, sheet: sheet_name, view: root_view });
    }
    let page = match selected_page {
        Some(index) => pages.get(index),
        None => pages.iter().find(|page| page.name == sheet_name),
    };
    let Some(page) = page else {
        if pages.is_empty() {
            return Err(LinkError::TargetUnavailable { document, sheet: sheet_name, view: root_view });
        }
        return Err(LinkError::MissingPage { sheet: sheet_name });
    };
    let Some(body) = page.body_name.clone().or_else(|| page.unfold.as_ref().map(|(_, body)| body.clone())) else {
        return Err(LinkError::NoSource { sheet: sheet_name });
    };
    let direction = selected_view
        .and_then(|key| page.views.iter().find(|view| view.key() == key))
        .or_else(|| page.views.iter().find(|view| view.parent.is_none()))
        .map_or(ProjectionDirection::Front, |view| view.direction);
    Ok(PartTarget { model: ModelLink { document, level: None, body }, direction })
}

/// Combine links from open drawings (in the given order) with project matches, removing
/// duplicates by `(drawing, sheet, view)`. Open matches come first.
pub fn merge_links(open_matches: &[DrawingLink], project_matches: &[DrawingLink]) -> Vec<DrawingLink> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(open_matches.len() + project_matches.len());
    for link in open_matches.iter().chain(project_matches) {
        if seen.insert((link.drawing.clone(), link.sheet.clone(), link.view)) {
            out.push(link.clone());
        }
    }
    out
}

/// The last used `preferred` candidate when it is still among `candidates`, else the first.
pub fn preferred_link<'a>(candidates: &'a [DrawingLink], preferred: Option<&DrawingLink>) -> Option<&'a DrawingLink> {
    preferred.and_then(|wanted| candidates.iter().find(|candidate| *candidate == wanted)).or_else(|| candidates.first())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

struct CachedDrawing {
    stamp: FileStamp,
    sources: Result<Vec<IndexedSource>, String>,
}

/// Cache of the project's drawing-folder links, keyed by drawing file and invalidated by its
/// modification stamp.
#[derive(Default)]
pub struct LinkIndex {
    files: BTreeMap<PathBuf, CachedDrawing>,
}

impl LinkIndex {
    /// Find drawing views linking `model` in the drawing folder of `project`. Only flat drawing
    /// files are read; unreadable or invalid files are skipped. The folder is not created.
    pub fn find_in_project(&mut self, project: Option<&Path>, model: &ModelLink) -> Vec<DrawingLink> {
        let Some(project) = project else { return Vec::new() };
        let Ok(folder) = workspace::folder_in(project, "drawing") else { return Vec::new() };
        self.find_in_folder(&folder, model)
    }

    /// Find drawing views linking `model` in the folder containing the model document itself.
    pub fn find_beside_model(&mut self, model: &ModelLink) -> Vec<DrawingLink> {
        let Some(folder) = model.document.parent() else { return Vec::new() };
        self.find_in_folder(folder, model)
    }

    /// Find drawing views linking `model` in one specific drawing file on disk, using the stamp
    /// cache. Missing or unreadable files return an empty list.
    pub fn find_in_file(&mut self, path: &Path, model: &ModelLink) -> Vec<DrawingLink> {
        let Ok(path) = normalize_path(path) else { return Vec::new() };
        if !path.is_file() {
            self.files.remove(&path);
            return Vec::new();
        }
        let Ok(document) = normalize_path(&model.document) else { return Vec::new() };
        self.scan_file(&path, &document, model)
    }

    /// Find drawing views linking `model` among flat drawing files in `folder`.
    pub fn find_in_folder(&mut self, folder: &Path, model: &ModelLink) -> Vec<DrawingLink> {
        let Ok(folder) = normalize_path(folder) else { return Vec::new() };
        if !folder.is_dir() {
            self.files.retain(|path, _| path.parent() != Some(folder.as_path()));
            return Vec::new();
        }
        let Ok(entries) = std::fs::read_dir(&folder) else { return Vec::new() };
        let mut files = BTreeSet::new();
        for entry in entries {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if !path.is_file() || !workspace::is_drawing_ext(&path) {
                continue;
            }
            let Ok(path) = normalize_path(&path) else { continue };
            files.insert(path);
        }
        self.files.retain(|path, _| path.parent() != Some(folder.as_path()) || files.contains(path));
        let Ok(document) = normalize_path(&model.document) else { return Vec::new() };
        let mut links = Vec::new();
        for path in files {
            links.extend(self.scan_file(&path, &document, model));
        }
        links
    }

    fn scan_file(&mut self, path: &Path, document: &Path, model: &ModelLink) -> Vec<DrawingLink> {
        let Ok(metadata) = std::fs::metadata(path) else { return Vec::new() };
        let stamp = FileStamp { modified: metadata.modified().ok(), len: metadata.len() };
        if self.files.get(path).is_none_or(|cached| cached.stamp != stamp) {
            let sources = DrawingDocument::open(path).and_then(|doc| sources_in_document(&doc, path));
            self.files.insert(path.to_path_buf(), CachedDrawing { stamp, sources });
        }
        let Some(cached) = self.files.get(path) else { return Vec::new() };
        let Ok(sources) = &cached.sources else { return Vec::new() };
        sources.iter().filter(|source| source.matches(document, model)).map(|source| source.link.clone()).collect()
    }

    /// Drop cached links for `path` (or all cached links with `None`). The next search re-reads
    /// the affected files.
    pub fn invalidate(&mut self, path: Option<&Path>) {
        let Some(path) = path else {
            self.files.clear();
            return;
        };
        let mut targets = Vec::new();
        if let Ok(normalized) = normalize_path(path) {
            targets.push(normalized);
        }
        let mut parent_exists = false;
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
            && let Ok(parent) = std::fs::canonicalize(if parent.as_os_str().is_empty() { Path::new(".") } else { parent })
        {
            parent_exists = true;
            targets.push(parent.join(name));
        }
        if !path.exists() && !parent_exists {
            self.files.clear();
            return;
        }
        self.files.retain(|key, _| !targets.iter().any(|target| key == target || key.starts_with(target)));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use mcadr_model::drawing::{DrawingPreview, VIEWS_KEY};
    use serde_json::json;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("datum-link-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn copy_model(dir: &Path) -> PathBuf {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/variants/a.json");
        let target = dir.join("part.json");
        std::fs::copy(source, &target).unwrap();
        target
    }

    fn source(document: &str, level: Option<&str>, body: &str) -> Value {
        json!({
            "document": document,
            "level": level,
            "output": ViewReference::feature(body),
        })
    }

    fn main_drawing() -> Value {
        json!({
            "format": "datum-drawing/1",
            "sketches": {
                "fragment1": {
                    "points": {"a": [0, 0], "b": [10, 0]},
                    "lines": {"l": {"from": "a", "to": "b"}}
                }
            },
            "sheets": [
                {
                    "name": "main", "op": "drawing_sheet", "standard": "ESKD", "format": "A4",
                    "metadata": { VIEWS_KEY: [
                        {"direction": "front", "origin": [20, 210], "scale": 1, "source": source("part.json", Some("02"), "part3")},
                        {"direction": "top", "parent": "front", "origin": [20, 150], "scale": 1},
                        {"direction": "left", "origin": [120, 210], "scale": 1, "source": source("part.json", Some("01"), "part3")}
                    ]}
                },
                {
                    "name": "extra", "op": "drawing_sheet", "standard": "ESKD", "format": "A4",
                    "metadata": { VIEWS_KEY: [
                        {"direction": "back", "id": 1, "origin": [20, 210], "scale": 1, "source": source("part.json", Some("02"), "part3")}
                    ]}
                },
                {
                    "name": "notes", "op": "drawing_sheet", "standard": "ESKD", "format": "A4",
                    "metadata": {
                        "drawing.fragments": [{"sketch": "fragment1", "origin": [40, 40], "scale": 1}]
                    }
                }
            ]
        })
    }

    fn write_drawing(dir: &Path, name: &str, doc: &Value) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, serde_json::to_string_pretty(doc).unwrap()).unwrap();
        path
    }

    fn model_link(document: &Path, level: Option<&str>, body: &str) -> ModelLink {
        ModelLink { document: normalize_path(document).unwrap(), level: level.map(str::to_owned), body: body.to_owned() }
    }

    #[test]
    fn drawing_links_in_document_match_document_level_and_body() {
        let dir = temp_dir("document-links");
        let model = copy_model(&dir);
        let path = write_drawing(&dir, "sheet.drawing.json", &main_drawing());
        let doc = DrawingDocument::open(&path).unwrap();
        let drawing = normalize_path(&path).unwrap();
        let level02 = drawing_links_in_document(&doc, &path, &model_link(&model, Some("02"), "part3")).unwrap();
        assert_eq!(
            level02,
            vec![
                DrawingLink { drawing: drawing.clone(), sheet: "main".into(), view: DimensionView::Front },
                DrawingLink { drawing: drawing.clone(), sheet: "extra".into(), view: DimensionView::Instance(1) },
            ]
        );
        assert_eq!(
            drawing_links_in_document(&doc, &path, &model_link(&model, Some("01"), "part3")).unwrap(),
            vec![DrawingLink { drawing: drawing.clone(), sheet: "main".into(), view: DimensionView::Left }]
        );
        assert!(drawing_links_in_document(&doc, &path, &model_link(&model, None, "part3")).unwrap().is_empty());
        assert!(drawing_links_in_document(&doc, &path, &model_link(&model, Some("02"), "part1")).unwrap().is_empty());
        assert!(drawing_links_in_document(&doc, &path, &model_link(&dir.join("other.json"), Some("02"), "part3")).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn part_target_from_drawing_uses_selected_or_first_root_view() {
        let dir = temp_dir("part-target");
        let model = copy_model(&dir);
        let path = write_drawing(&dir, "sheet.drawing.json", &main_drawing());
        let doc = DrawingDocument::open(&path).unwrap();
        let pages = DrawingPreview::default().render(&doc).unwrap().pages;
        assert_eq!(pages.len(), 3);
        let model_path = normalize_path(&model).unwrap();

        let first = part_target_from_drawing(&doc, &path, &pages, 0, None).unwrap();
        assert_eq!(first.model, ModelLink { document: model_path.clone(), level: Some("02".into()), body: "part3".into() });
        assert_eq!(first.direction, ProjectionDirection::Front);

        let child = part_target_from_drawing(&doc, &path, &pages, 0, Some((0, DimensionView::Top))).unwrap();
        assert_eq!(child.model, ModelLink { document: model_path.clone(), level: Some("02".into()), body: "part3".into() });
        assert_eq!(child.direction, ProjectionDirection::Top);

        let second_root = part_target_from_drawing(&doc, &path, &pages, 0, Some((0, DimensionView::Left))).unwrap();
        assert_eq!(second_root.model, ModelLink { document: model_path.clone(), level: Some("01".into()), body: "part3".into() });
        assert_eq!(second_root.direction, ProjectionDirection::Left);

        // The selected page names the sheet even when another sheet index is passed.
        let extra = part_target_from_drawing(&doc, &path, &pages, 0, Some((1, DimensionView::Instance(1)))).unwrap();
        assert_eq!(extra.model, ModelLink { document: model_path, level: Some("02".into()), body: "part3".into() });
        assert_eq!(extra.direction, ProjectionDirection::Back);

        assert_eq!(part_target_from_drawing(&doc, &path, &pages, 2, None), Err(LinkError::NoSource { sheet: "notes".into() }));
        assert_eq!(
            part_target_from_drawing(&doc, &path, &pages, 2, Some((2, DimensionView::Front))),
            Err(LinkError::NoSource { sheet: "notes".into() })
        );
        assert_eq!(part_target_from_drawing(&doc, &path, &pages, 0, Some((9, DimensionView::Front))), Err(LinkError::UnknownPage { page: 9 }));
        assert_eq!(
            part_target_from_drawing(&doc, &path, &pages, 0, Some((0, DimensionView::Instance(9)))),
            Err(LinkError::UnknownView { view: DimensionView::Instance(9) })
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn part_target_reports_missing_model_or_body_source() {
        let dir = temp_dir("part-target-unavailable");
        let lost_path = write_drawing(
            &dir,
            "lost.drawing.json",
            &json!({
                "format": "datum-drawing/1",
                "sheets": [{
                    "name": "lost", "op": "drawing_sheet", "standard": "ESKD", "format": "A4",
                    "metadata": { VIEWS_KEY: [
                        {"direction": "front", "origin": [20, 210], "scale": 1, "source": source("missing.json", None, "part1")}
                    ]}
                }]
            }),
        );
        let doc = DrawingDocument::open(&lost_path).unwrap();
        let pages = DrawingPreview::default().render(&doc).unwrap().pages;
        let missing = normalize_path(&dir.join("missing.json")).unwrap();
        assert_eq!(
            part_target_from_drawing(&doc, &lost_path, &pages, 0, None),
            Err(LinkError::TargetUnavailable { document: missing, sheet: "lost".into(), view: DimensionView::Front })
        );

        let model = copy_model(&dir);
        let missing_body_path = write_drawing(
            &dir,
            "missing-body.drawing.json",
            &json!({
                "format": "datum-drawing/1",
                "sheets": [{
                    "name": "lost", "op": "drawing_sheet", "standard": "ESKD", "format": "A4",
                    "metadata": { VIEWS_KEY: [
                        {"direction": "front", "origin": [20, 210], "scale": 1, "source": source("part.json", None, "absent")}
                    ]}
                }]
            }),
        );
        let doc = DrawingDocument::open(&missing_body_path).unwrap();
        let pages = DrawingPreview::default().render(&doc).unwrap().pages;
        assert_eq!(
            part_target_from_drawing(&doc, &missing_body_path, &pages, 0, None),
            Err(LinkError::TargetUnavailable { document: normalize_path(&model).unwrap(), sheet: "lost".into(), view: DimensionView::Front })
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn camera_frame_matches_camera_views() {
        for (direction, name) in ProjectionDirection::STANDARD.into_iter().zip(["front", "top", "left", "back", "bottom", "right"]) {
            let [right, up] = direction.camera_frame().unwrap();
            let camera = crate::camera::Camera::view(name).unwrap();
            assert_eq!([right, up], [camera.right, camera.up], "{name}");
        }
    }

    #[test]
    fn normalize_path_is_absolute_and_canonical_when_present() {
        let dir = temp_dir("normalize");
        let model = copy_model(&dir);
        let sheet = dir.join("sheets");
        std::fs::create_dir_all(&sheet).unwrap();
        let canonical = std::fs::canonicalize(&model).unwrap();
        let present = normalize_path(&sheet.join("..").join("part.json")).unwrap();
        assert_eq!(present, clean_path(canonical));
        assert_eq!(present, normalize_path(&model).unwrap());
        #[cfg(windows)]
        assert!(!present.to_string_lossy().starts_with(r"\\?\"));
        let missing = normalize_path(&dir.join("missing").join("..").join("absent.json")).unwrap();
        assert!(missing.is_absolute());
        assert_eq!(missing, normalize_path(&dir).unwrap().join("absent.json"));
        assert!(missing.components().all(|component| !matches!(component, Component::CurDir | Component::ParentDir)));
        let nested = normalize_path(&dir.join("missing").join("deeper").join("absent.json")).unwrap();
        assert_eq!(nested, normalize_path(&dir).unwrap().join("missing").join("deeper").join("absent.json"));
        assert!(nested.components().all(|component| !matches!(component, Component::CurDir | Component::ParentDir)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn normalize_path_removes_the_verbatim_prefix() {
        assert_eq!(clean_path(PathBuf::from(r"\\?\C:\work\part.json")), PathBuf::from(r"C:\work\part.json"));
        assert_eq!(clean_path(PathBuf::from(r"\\?\UNC\server\share\part.json")), PathBuf::from(r"\\server\share\part.json"));
        let dir = temp_dir("normalize-verbatim");
        let file = dir.join("part.json");
        std::fs::write(&file, "{}").unwrap();
        let raw = std::fs::canonicalize(&file).unwrap();
        assert!(raw.to_string_lossy().starts_with(r"\\?\"));
        let normalized = normalize_path(&file).unwrap();
        assert!(!normalized.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(normalized, clean_path(raw));
        let missing = normalize_path(&dir.join("missing.json")).unwrap();
        assert!(!missing.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(missing, normalize_path(&dir).unwrap().join("missing.json"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn link_index_searches_project_drawing_folder_in_path_order() {
        let project = temp_dir("project-index");
        std::fs::write(project.join(workspace::PROJECT_FILE), "{}").unwrap();
        let drawings = project.join("drawing");
        std::fs::create_dir_all(&drawings).unwrap();
        let model = copy_model(&project);
        let sheet = |name: &str, view: &str, level: &str| {
            json!({
                "format": "datum-drawing/1",
                "sheets": [{
                    "name": name, "op": "drawing_sheet", "standard": "ESKD", "format": "A4",
                    "metadata": { VIEWS_KEY: [
                        {"direction": view, "origin": [20, 210], "scale": 1, "source": source("../part.json", Some(level), "part3")}
                    ]}
                }]
            })
        };
        let a = write_drawing(&drawings, "a.drawing.json", &sheet("alpha", "front", "02"));
        let b = write_drawing(&drawings, "b.mdw", &sheet("beta", "top", "01"));
        let c = write_drawing(&drawings, "c.drawing.json", &sheet("gamma", "front", "02"));
        std::fs::write(drawings.join("broken.mdw"), "{not json").unwrap();
        std::fs::write(drawings.join("ignored.txt"), "not a drawing").unwrap();
        let nested = drawings.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        write_drawing(&nested, "d.drawing.json", &sheet("nested", "front", "02"));

        let mut index = LinkIndex::default();
        let level02 = index.find_in_project(Some(&project), &model_link(&model, Some("02"), "part3"));
        assert_eq!(
            level02,
            vec![
                DrawingLink { drawing: normalize_path(&a).unwrap(), sheet: "alpha".into(), view: DimensionView::Front },
                DrawingLink { drawing: normalize_path(&c).unwrap(), sheet: "gamma".into(), view: DimensionView::Front },
            ]
        );
        assert_eq!(
            index.find_in_project(Some(&project), &model_link(&model, Some("01"), "part3")),
            vec![DrawingLink { drawing: normalize_path(&b).unwrap(), sheet: "beta".into(), view: DimensionView::Top }]
        );
        assert!(index.find_in_project(Some(&project), &model_link(&model, Some("02"), "part1")).is_empty());
        assert!(index.find_in_project(Some(&project), &model_link(&model, None, "part3")).is_empty());
        assert!(index.find_in_project(Some(&project), &model_link(&project.join("other.json"), Some("02"), "part3")).is_empty());
        assert!(index.find_in_project(None, &model_link(&model, Some("02"), "part3")).is_empty());

        let bare = temp_dir("project-no-drawing-folder");
        std::fs::write(bare.join(workspace::PROJECT_FILE), "{}").unwrap();
        assert!(index.find_in_project(Some(&bare), &model_link(&model, Some("02"), "part3")).is_empty());
        assert!(!bare.join("drawing").exists(), "the drawing folder must not be created by a search");

        let beside_dir = project.join("custom");
        std::fs::create_dir_all(&beside_dir).unwrap();
        let beside_model = copy_model(&beside_dir);
        let beside_sheet = json!({
            "format": "datum-drawing/1",
            "sheets": [{
                "name": "beside", "op": "drawing_sheet", "standard": "ESKD", "format": "A4",
                "metadata": { VIEWS_KEY: [
                    {"direction": "front", "origin": [20, 210], "scale": 1, "source": source("part.json", None, "part1")}
                ]}
            }]
        });
        let beside_drawing = write_drawing(&beside_dir, "beside.mdw", &beside_sheet);
        let beside_link = DrawingLink { drawing: normalize_path(&beside_drawing).unwrap(), sheet: "beside".into(), view: DimensionView::Front };
        let beside_model_link = model_link(&beside_model, None, "part1");
        assert_eq!(index.find_beside_model(&beside_model_link), vec![beside_link.clone()]);
        assert_eq!(index.find_in_file(&beside_drawing, &beside_model_link), vec![beside_link]);
        std::fs::remove_dir_all(project).unwrap();
        std::fs::remove_dir_all(bare).unwrap();
    }

    fn cache_doc(sheet: &str) -> String {
        let doc = json!({
            "format": "datum-drawing/1",
            "sheets": [{
                "name": sheet, "op": "drawing_sheet", "standard": "ESKD", "format": "A4",
                "metadata": { VIEWS_KEY: [
                    {"direction": "front", "origin": [20, 210], "scale": 1, "source": source("../part.json", None, "part1")}
                ]}
            }]
        });
        serde_json::to_string_pretty(&doc).unwrap()
    }

    fn set_modified(path: &Path, time: SystemTime) {
        std::fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(time).unwrap();
    }

    #[test]
    fn link_index_caches_by_stamp_and_invalidates() {
        let project = temp_dir("index-cache");
        std::fs::write(project.join(workspace::PROJECT_FILE), "{}").unwrap();
        let drawings = project.join("drawing");
        std::fs::create_dir_all(&drawings).unwrap();
        let model = copy_model(&project);
        let path = drawings.join("cache.mdw");
        let model = model_link(&model, None, "part1");
        let mut index = LinkIndex::default();

        let aaaa = cache_doc("aaaa");
        let bbbb = cache_doc("bbbb");
        assert_eq!(aaaa.len(), bbbb.len(), "cache fixtures must have the same byte length");
        assert_ne!(aaaa, bbbb);
        std::fs::write(&path, &aaaa).unwrap();
        let stamp_a = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(
            index.find_in_project(Some(&project), &model),
            vec![DrawingLink { drawing: normalize_path(&path).unwrap(), sheet: "aaaa".into(), view: DimensionView::Front }]
        );

        // Same length and restored stamp: the cached entry is reused.
        std::fs::write(&path, &bbbb).unwrap();
        set_modified(&path, stamp_a);
        assert_eq!(
            index.find_in_project(Some(&project), &model),
            vec![DrawingLink { drawing: normalize_path(&path).unwrap(), sheet: "aaaa".into(), view: DimensionView::Front }]
        );
        index.invalidate(Some(&path));
        assert_eq!(
            index.find_in_project(Some(&project), &model),
            vec![DrawingLink { drawing: normalize_path(&path).unwrap(), sheet: "bbbb".into(), view: DimensionView::Front }]
        );

        // Cleared cache re-reads a same-stamp rewrite.
        let stamp_b = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::write(&path, &aaaa).unwrap();
        set_modified(&path, stamp_b);
        assert_eq!(index.find_in_project(Some(&project), &model)[0].sheet, "bbbb");
        index.invalidate(None);
        assert_eq!(index.find_in_project(Some(&project), &model)[0].sheet, "aaaa");

        // A natural change updates without explicit invalidation; a move drops the old path.
        std::fs::write(&path, cache_doc("changed")).unwrap();
        assert_eq!(index.find_in_project(Some(&project), &model)[0].sheet, "changed");
        let moved = drawings.join("moved.mdw");
        std::fs::rename(&path, &moved).unwrap();
        assert_eq!(
            index.find_in_project(Some(&project), &model),
            vec![DrawingLink { drawing: normalize_path(&moved).unwrap(), sheet: "changed".into(), view: DimensionView::Front }]
        );
        std::fs::remove_dir_all(project).unwrap();
    }

    fn legacy_drawing(source: &str, sheets: Value) -> Value {
        json!({"format": "datum-drawing/1", "source": source, "sheets": sheets})
    }

    #[test]
    fn legacy_source_links_and_resolves_the_part_target() {
        let dir = temp_dir("legacy-links");
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&drawings).unwrap();
        let model = dir.join("models/flange.json");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/flange.json"), &model).unwrap();
        let path = drawings.join("flange.drawing.json");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings/flange.drawing.json"), &path).unwrap();
        let doc = DrawingDocument::open(&path).unwrap();
        let drawing = normalize_path(&path).unwrap();
        let link = |body: &str, level: Option<&str>, path: &Path| ModelLink {
            document: normalize_path(path).unwrap(),
            level: level.map(str::to_owned),
            body: body.to_owned(),
        };
        assert_eq!(
            drawing_links_in_document(&doc, &path, &link("flange", None, &model)).unwrap(),
            vec![DrawingLink { drawing: drawing.clone(), sheet: "drawing".into(), view: DimensionView::Front }]
        );
        for wrong in [link("outline", None, &model), link("flange", Some("02"), &model), link("flange", None, &dir.join("other.json"))] {
            assert!(drawing_links_in_document(&doc, &path, &wrong).unwrap().is_empty());
        }

        let pages = DrawingPreview::default().render(&doc).unwrap().pages;
        assert_eq!(pages.len(), 1);
        let target = part_target_from_drawing(&doc, &path, &pages, 0, None).unwrap();
        assert_eq!(target.model, ModelLink { document: normalize_path(&model).unwrap(), level: None, body: "flange".into() });
        assert_eq!(target.direction, ProjectionDirection::Front);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_links_use_the_first_root_view_and_skip_sheet_chain_inputs() {
        let dir = temp_dir("legacy-views");
        let models = dir.join("models");
        let drawings = dir.join("drawings");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&drawings).unwrap();
        let model = dir.join("models/flange.json");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/flange.json"), &model).unwrap();
        let path = write_drawing(
            &drawings,
            "views.drawing.json",
            &legacy_drawing(
                "../models/flange.json",
                json!([
                    {
                        "name": "with-id", "op": "drawing_sheet", "inputs": ["flange"],
                        "standard": "ESKD", "format": "A4",
                        "metadata": { VIEWS_KEY: [{"id": 4, "direction": "left", "origin": [40, 180], "scale": 1}] }
                    },
                    {
                        "name": "no-id", "op": "drawing_sheet", "inputs": ["flange"],
                        "standard": "ESKD", "format": "A4",
                        "metadata": { VIEWS_KEY: [{"direction": "top", "origin": [40, 180], "scale": 1}] }
                    },
                    {
                        "name": "chain", "op": "drawing_sheet", "inputs": ["with-id", "flange"],
                        "standard": "ESKD", "format": "A4"
                    }
                ]),
            ),
        );
        let doc = DrawingDocument::open(&path).unwrap();
        let drawing = normalize_path(&path).unwrap();
        let model_link = ModelLink { document: normalize_path(&model).unwrap(), level: None, body: "flange".into() };
        assert_eq!(
            drawing_links_in_document(&doc, &path, &model_link).unwrap(),
            vec![
                DrawingLink { drawing: drawing.clone(), sheet: "with-id".into(), view: DimensionView::Instance(4) },
                DrawingLink { drawing: drawing.clone(), sheet: "no-id".into(), view: DimensionView::Top },
                DrawingLink { drawing: drawing.clone(), sheet: "chain".into(), view: DimensionView::Front },
            ]
        );
        let pages = DrawingPreview::default().render(&doc).unwrap().pages;
        let first = part_target_from_drawing(&doc, &path, &pages, 0, None).unwrap();
        assert_eq!(first.model.body, "flange");
        assert_eq!(first.direction, ProjectionDirection::Left);
        let second = part_target_from_drawing(&doc, &path, &pages, 1, None).unwrap();
        assert_eq!(second.direction, ProjectionDirection::Top);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_lost_source_reports_target_unavailable() {
        let dir = temp_dir("legacy-lost");
        let drawings = dir.join("drawings");
        std::fs::create_dir_all(&drawings).unwrap();
        let path = write_drawing(
            &drawings,
            "lost.drawing.json",
            &legacy_drawing(
                "../models/missing.json",
                json!([{
                    "name": "drawing", "op": "drawing_sheet", "inputs": ["flange"],
                    "standard": "ESKD", "format": "A4"
                }]),
            ),
        );
        let doc = DrawingDocument::open(&path).unwrap();
        let pages = DrawingPreview::default().render(&doc).map(|preview| preview.pages).unwrap_or_default();
        let missing = normalize_path(&dir.join("models/missing.json")).unwrap();
        assert_eq!(
            part_target_from_drawing(&doc, &path, &pages, 0, None),
            Err(LinkError::TargetUnavailable { document: missing, sheet: "drawing".into(), view: DimensionView::Front })
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn link_index_finds_legacy_drawings_in_the_project_folder() {
        let project = temp_dir("legacy-index");
        std::fs::write(project.join(workspace::PROJECT_FILE), "{}").unwrap();
        let drawings = project.join("drawing");
        std::fs::create_dir_all(&drawings).unwrap();
        std::fs::create_dir_all(project.join("part")).unwrap();
        let model = project.join("part/flange.json");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/flange.json"), &model).unwrap();
        let path = write_drawing(
            &drawings,
            "legacy.drawing.json",
            &legacy_drawing(
                "../part/flange.json",
                json!([{
                    "name": "drawing", "op": "drawing_sheet", "inputs": ["flange"],
                    "standard": "ESKD", "format": "A4"
                }]),
            ),
        );
        let mut index = LinkIndex::default();
        let model_link = ModelLink { document: normalize_path(&model).unwrap(), level: None, body: "flange".into() };
        assert_eq!(
            index.find_in_project(Some(&project), &model_link),
            vec![DrawingLink { drawing: normalize_path(&path).unwrap(), sheet: "drawing".into(), view: DimensionView::Front }]
        );
        assert!(index.find_in_project(Some(&project), &ModelLink { body: "outline".into(), ..model_link.clone() }).is_empty());
        assert!(index.find_in_project(Some(&project), &ModelLink { level: Some("02".into()), ..model_link.clone() }).is_empty());
        assert!(
            index
                .find_in_project(Some(&project), &ModelLink { document: normalize_path(&project.join("other.json")).unwrap(), ..model_link })
                .is_empty()
        );
        std::fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn merge_links_orders_open_matches_first_and_deduplicates() {
        let link = |drawing: &str, sheet: &str| DrawingLink { drawing: PathBuf::from(drawing), sheet: sheet.into(), view: DimensionView::Front };
        let a = link("/p/a.mdw", "alpha");
        let b = link("/p/b.mdw", "beta");
        let c = link("/p/c.mdw", "gamma");
        let merged = merge_links(&[b.clone(), a.clone()], &[a.clone(), c.clone(), b.clone()]);
        assert_eq!(merged, vec![b.clone(), a.clone(), c.clone()]);
        assert_eq!(preferred_link(&merged, Some(&a)), Some(&a));
        assert_eq!(preferred_link(&merged, Some(&link("/p/missing.mdw", "x"))), Some(&b));
        assert_eq!(preferred_link(&merged, None), Some(&b));
        assert_eq!(preferred_link(&[], Some(&a)), None);
    }
}
