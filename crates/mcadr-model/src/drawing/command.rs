//! Common `drawing` command shared by the window, CLI and MCP: opens an existing standalone
//! drawing, applies sheet edits in order and optionally saves and exports PDF.

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::document::{DrawingDocument, DrawingSession, absolute_path, extract_embedded_drawing};
use super::{PdfOverrides, ProjectionDirection, ProjectionSide, dimensions::DimensionView, write_pdf_files_with_settings};

/// Parameters of the `drawing` command (D398, D452–D474).
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DrawingCommand {
    /// Existing standalone drawing file (`.drawing.json`).
    pub path: std::path::PathBuf,
    /// Sequential sheet edits; an error leaves the file untouched.
    #[serde(default)]
    pub edits: Vec<DrawingEdit>,
    /// Write the edited drawing back to `path`; without it nothing is saved.
    #[serde(default)]
    pub save: bool,
    /// Optional PDF output path; rejected for unsaved edits.
    #[serde(default)]
    pub pdf: Option<std::path::PathBuf>,
    /// Override the monochrome switch for this PDF only.
    #[serde(default)]
    pub monochrome: Option<bool>,
    /// Override the thin lines switch for this PDF only.
    #[serde(default)]
    pub thin_lines: Option<bool>,
}

/// Parameters of the `extract_drawing` command: move embedded drawing sheets of a legacy model
/// into a pair of files next to it (D452, В1.5 §4).
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExtractDrawingCommand {
    /// Existing model file (`.mpt`/`.json`) with embedded drawing sheets.
    pub path: PathBuf,
    /// Model copy without sheets; default: `path` with `.mpt` beside it.
    #[serde(default)]
    pub model: Option<PathBuf>,
    /// Standalone drawing file; default: `path` with `.mdw` beside it.
    #[serde(default)]
    pub drawing: Option<PathBuf>,
}

/// Runs the shared `extract_drawing` command and returns the written paths and sheet count.
pub fn run_extract_drawing(command: &ExtractDrawingCommand) -> Result<Value, String> {
    let model = command.model.clone().unwrap_or_else(|| command.path.with_extension(crate::workspace::PART_EXT));
    let drawing = command.drawing.clone().unwrap_or_else(|| command.path.with_extension(crate::workspace::DRAWING_EXT));
    let extracted = extract_embedded_drawing(&command.path, &model, &drawing)?;
    Ok(json!({
        "model": extracted.model.display().to_string(),
        "drawing": extracted.drawing.display().to_string(),
        "sheets": extracted.sheets,
    }))
}

/// One sheet edit of the `drawing` command, applied in the given order.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DrawingEdit {
    ProjectView {
        index: usize,
        parent: DimensionView,
        side: ProjectionSide,
    },
    OrientView {
        index: usize,
        view: DimensionView,
        direction: ProjectionDirection,
    },
    RenameSheet {
        index: usize,
        name: String,
    },
    AddSheet {
        standard: String,
        format: String,
    },
    RemoveSheet {
        index: usize,
    },
    UpdateSheetFormat {
        index: usize,
        format: String,
        #[serde(default)]
        orientation: Option<String>,
    },
    UpdateSheetStandard {
        index: usize,
        standard: String,
    },
    RenameSection {
        index: usize,
        view: DimensionView,
        letter: String,
    },
    SetViewBreaks {
        index: usize,
        view: DimensionView,
        breaks: Vec<super::PartBreak>,
    },
    SetViewCrop {
        index: usize,
        view: DimensionView,
        crop: Option<super::ViewBreak>,
    },
    SetViewLocalSections {
        index: usize,
        view: DimensionView,
        local_sections: Vec<super::LocalSection>,
    },
    SetViewAuxiliary {
        index: usize,
        view: DimensionView,
        auxiliary: Option<super::AuxiliaryView>,
        #[serde(default)]
        detached: Option<bool>,
    },
    SetViewLocal {
        index: usize,
        view: DimensionView,
        local: Option<super::LocalView>,
        #[serde(default)]
        detached: Option<bool>,
    },
    SetViewDetail {
        index: usize,
        view: DimensionView,
        detail: Option<super::DetailView>,
        #[serde(default)]
        scale: Option<f64>,
    },
    SetViewComplexSection {
        index: usize,
        view: DimensionView,
        complex_section: Option<super::ComplexSection>,
    },
    SetSheetFlat {
        index: usize,
        flat: Option<super::FlatView>,
    },
    AddLeader {
        index: usize,
        leader: super::dimensions::LeaderAnnotation,
    },
    AddRoughness {
        index: usize,
        roughness: super::dimensions::RoughnessAnnotation,
    },
    RemoveAnnotation {
        index: usize,
        annotation: super::dimensions::DrawingAnnotation,
    },
    SetOverallRoughness {
        index: usize,
        #[serde(default)]
        overall: Option<super::OverallRoughness>,
    },
    SetDimensionTolerance {
        index: usize,
        #[serde(alias = "annotation_index")]
        annotation: usize,
        #[serde(default)]
        tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
    },
    SetGeneralTolerance {
        index: usize,
        #[serde(default)]
        tolerance: Option<mcadr_drawing::tolerance::GeneralTolerance>,
    },
    SetToleranceTable {
        index: usize,
        #[serde(default)]
        table: Option<super::ToleranceTableConfig>,
    },
    MoveToleranceTable {
        index: usize,
        #[serde(default)]
        origin: Option<[f64; 2]>,
    },
    SetToleranceZoneBoundaries {
        index: usize,
        #[serde(default)]
        boundaries: Vec<super::ToleranceZoneBoundary>,
    },
    SetToleranceNotes {
        index: usize,
        #[serde(default)]
        notes: Vec<super::ToleranceNote>,
    },
    SetHoleGroupRoughness {
        index: usize,
        key: String,
        #[serde(default)]
        roughness: Option<mcadr_drawing::roughness::RoughnessDesignation>,
    },
    AutoDimensionBends {
        index: usize,
    },
    AutoLayoutFlat {
        index: usize,
    },
    MoveBendCallout {
        index: usize,
        key: String,
        placement: [f64; 2],
    },
    ResetBendCallout {
        index: usize,
        key: String,
    },
    SetBendCalloutNote {
        index: usize,
        key: String,
        #[serde(default)]
        note: Option<String>,
    },
    SetBendCalloutHidden {
        index: usize,
        key: String,
        hidden: bool,
    },
    ShowAllBendCallouts {
        index: usize,
    },
    SetHoleTable {
        index: usize,
        #[serde(default)]
        table: Option<super::HoleTableConfig>,
    },
    MoveHoleTable {
        index: usize,
        #[serde(default)]
        origin: Option<[f64; 2]>,
    },
    MoveHoleCallout {
        index: usize,
        key: String,
        placement: [f64; 2],
    },
    ResetHoleCallout {
        index: usize,
        key: String,
    },
    SetHoleCalloutNote {
        index: usize,
        key: String,
        #[serde(default)]
        note: Option<String>,
    },
    SetHoleCalloutHidden {
        index: usize,
        key: String,
        hidden: bool,
    },
    ShowAllHoleCallouts {
        index: usize,
    },
    SetDimensionSemantics {
        index: usize,
        #[serde(alias = "annotation_index")]
        annotation: usize,
        #[serde(default)]
        reference: Option<bool>,
        #[serde(default)]
        role: Option<mcadr_drawing::dimension::DimensionRole>,
        #[serde(default)]
        qualifier: Option<mcadr_drawing::dimension::DimensionQualifier>,
        #[serde(default)]
        surface_link: Option<mcadr_drawing::dimension::SurfaceLink>,
    },
    SetAllDimensionsReference {
        index: usize,
        all_dimensions_reference: bool,
    },
    SyncReferenceTechnicalRequirements {
        index: usize,
    },
    MuteNormcontrolIssue {
        index: usize,
        key: String,
        muted: bool,
    },
    ClearMutedNormcontrolIssues {
        index: usize,
    },
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(a, b)| a == b)
}

fn check_pdf_target(pdf: &Path, doc: &DrawingDocument) -> Result<(), String> {
    if crate::workspace::is_document_ext(pdf) {
        return Err(format!("PDF output `{}` must not be a JSON or MCADR document file", pdf.display()));
    }
    let target = absolute_path(pdf)?;
    let mut inputs = vec![doc.path().to_path_buf()];
    inputs.extend(doc.source_paths()?);
    for input in inputs {
        let source = absolute_path(&input)?;
        if target == source || same_file(pdf, &input) {
            return Err(format!("PDF output `{}` would overwrite drawing input `{}`", pdf.display(), input.display()));
        }
    }
    Ok(())
}

/// Runs the shared `drawing` command and returns `sheets`, `saved` and `pages`.
pub fn run_drawing(command: &DrawingCommand) -> Result<Value, String> {
    run_drawing_with_settings(command, &super::DrawingRenderSettings::default())
}

/// Like [`run_drawing`], applying `settings` (flat-pattern bend line types and bending config)
/// during both preview edits and PDF export.
pub fn run_drawing_with_settings(command: &DrawingCommand, settings: &super::DrawingRenderSettings) -> Result<Value, String> {
    let mut session = DrawingSession::open(&command.path)?;
    if let Some(pdf) = &command.pdf {
        check_pdf_target(pdf, session.doc())?;
    }
    let mut preview = super::DrawingPreview::default();
    if let Some((up, down)) = &settings.flat_bend_line_types {
        preview.set_flat_bend_line_types(up, down);
    }
    preview.set_bending_config(settings.bending_config.clone());
    for edit in &command.edits {
        match edit {
            DrawingEdit::ProjectView { index, parent, side } => {
                let doc = session.doc();
                let name = doc.sheets().get(*index).ok_or("unknown drawing sheet")?["name"].as_str().ok_or("missing sheet name")?;
                let result = preview.render(doc)?;
                if let Some(reason) = result.unavailable.get(&(name.to_string(), *parent)) {
                    return Err(reason.clone());
                }
                let page = result.pages.iter().find(|page| page.name == name).ok_or("missing drawing page")?;
                let child = doc.projected_view(*index, page, *parent, *side)?;
                session.add_view(*index, child, None)?;
            }
            DrawingEdit::OrientView { index, view, direction } => {
                session.orient_view(*index, *view, *direction, &mut preview, &|_| None)?;
            }
            DrawingEdit::RenameSheet { index, name } => session.rename_sheet(*index, name)?,
            DrawingEdit::AddSheet { standard, format } => {
                session.add_sheet(standard, format)?;
            }
            DrawingEdit::RemoveSheet { index } => session.remove_sheet(*index)?,
            DrawingEdit::UpdateSheetFormat { index, format, orientation } => {
                session.update_sheet_format(*index, format, orientation.as_deref())?;
            }
            DrawingEdit::UpdateSheetStandard { index, standard } => session.update_sheet_standard(*index, standard)?,
            DrawingEdit::RenameSection { index, view, letter } => {
                session.rename_section(*index, *view, letter, &mut preview, &|_| None)?;
            }
            DrawingEdit::SetViewBreaks { index, view, breaks } => {
                session.set_view_breaks(*index, *view, breaks.clone())?;
            }
            DrawingEdit::SetViewCrop { index, view, crop } => {
                session.set_view_crop(*index, *view, crop.clone())?;
            }
            DrawingEdit::SetViewLocalSections { index, view, local_sections } => {
                session.set_view_local_sections(*index, *view, local_sections.clone())?;
            }
            DrawingEdit::SetViewAuxiliary { index, view, auxiliary, detached } => {
                session.set_view_auxiliary(*index, *view, auxiliary.clone(), *detached)?;
            }
            DrawingEdit::SetViewLocal { index, view, local, detached } => {
                session.set_view_local(*index, *view, local.clone(), *detached)?;
            }
            DrawingEdit::SetViewDetail { index, view, detail, scale } => {
                session.set_view_detail(*index, *view, detail.clone(), *scale)?;
            }
            DrawingEdit::SetViewComplexSection { index, view, complex_section } => {
                session.set_view_complex_section(*index, *view, complex_section.clone())?;
            }
            DrawingEdit::SetSheetFlat { index, flat } => {
                session.set_sheet_flat(*index, flat.clone())?;
            }
            DrawingEdit::AddLeader { index, leader } => {
                session.add_leader(*index, leader.clone(), &mut preview, &|_| None)?;
            }
            DrawingEdit::AddRoughness { index, roughness } => {
                session.add_roughness(*index, roughness.clone(), &mut preview, &|_| None)?;
            }
            DrawingEdit::RemoveAnnotation { index, annotation } => {
                session.remove_annotation(*index, annotation)?;
            }
            DrawingEdit::SetOverallRoughness { index, overall } => {
                session.set_overall_roughness(*index, overall.clone())?;
            }
            DrawingEdit::SetDimensionTolerance { index, annotation, tolerance } => {
                session.set_dimension_tolerance(*index, *annotation, tolerance.clone())?;
            }
            DrawingEdit::SetGeneralTolerance { index, tolerance } => {
                session.set_general_tolerance(*index, tolerance.clone())?;
            }
            DrawingEdit::SetToleranceTable { index, table } => {
                session.set_sheet_tolerance_table(*index, table.clone())?;
            }
            DrawingEdit::MoveToleranceTable { index, origin } => {
                session.set_sheet_tolerance_table_origin(*index, *origin)?;
            }
            DrawingEdit::SetToleranceZoneBoundaries { index, boundaries } => {
                session.set_tolerance_zone_boundaries(*index, boundaries.clone())?;
            }
            DrawingEdit::SetToleranceNotes { index, notes } => {
                session.set_tolerance_notes(*index, notes.clone())?;
            }
            DrawingEdit::SetHoleGroupRoughness { index, key, roughness } => {
                session.set_hole_group_roughness(*index, key, roughness.clone())?;
            }
            DrawingEdit::AutoDimensionBends { index } => {
                session.auto_dimension_bends(*index, &mut preview, &|_| None)?;
            }
            DrawingEdit::AutoLayoutFlat { index } => {
                session.auto_layout_flat(*index, &mut preview, &|_| None)?;
            }
            DrawingEdit::MoveBendCallout { index, key, placement } => {
                session.set_sheet_bend_callout_placement(*index, key, Some(*placement))?;
            }
            DrawingEdit::ResetBendCallout { index, key } => {
                session.set_sheet_bend_callout_placement(*index, key, None)?;
            }
            DrawingEdit::SetBendCalloutNote { index, key, note } => {
                session.set_sheet_bend_callout_note(*index, key, note.clone())?;
            }
            DrawingEdit::SetBendCalloutHidden { index, key, hidden } => {
                session.set_sheet_bend_callout_hidden(*index, key, *hidden)?;
            }
            DrawingEdit::ShowAllBendCallouts { index } => {
                session.show_all_bend_callouts(*index)?;
            }
            DrawingEdit::SetHoleTable { index, table } => {
                session.set_sheet_hole_table(*index, table.clone())?;
            }
            DrawingEdit::MoveHoleTable { index, origin } => {
                session.set_sheet_hole_table_origin(*index, *origin)?;
            }
            DrawingEdit::MoveHoleCallout { index, key, placement } => {
                session.set_sheet_hole_callout_placement(*index, key, Some(*placement))?;
            }
            DrawingEdit::ResetHoleCallout { index, key } => {
                session.set_sheet_hole_callout_placement(*index, key, None)?;
            }
            DrawingEdit::SetHoleCalloutNote { index, key, note } => {
                session.set_sheet_hole_callout_note(*index, key, note.clone())?;
            }
            DrawingEdit::SetHoleCalloutHidden { index, key, hidden } => {
                session.set_sheet_hole_callout_hidden(*index, key, *hidden)?;
            }
            DrawingEdit::ShowAllHoleCallouts { index } => {
                session.show_all_hole_callouts(*index)?;
            }
            DrawingEdit::SetDimensionSemantics { index, annotation, reference, role, qualifier, surface_link } => {
                session.set_dimension_semantics(*index, *annotation, *reference, *role, *qualifier, *surface_link)?;
            }
            DrawingEdit::SetAllDimensionsReference { index, all_dimensions_reference } => {
                session.set_all_dimensions_reference(*index, *all_dimensions_reference)?;
            }
            DrawingEdit::SyncReferenceTechnicalRequirements { index } => {
                let sheet_name = session
                    .doc()
                    .sheets()
                    .get(*index)
                    .ok_or("unknown drawing sheet")?
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or("missing sheet name")?
                    .to_owned();
                let template = session.doc().sheet_standard(*index)?;
                let rendered = preview.render(session.doc())?;
                let page = rendered.pages.iter().find(|page| page.name == sheet_name).ok_or("missing drawing page")?;
                let lines = super::automation::sync_reference_technical_requirements(page, &template);
                session.set_technical_requirements(*index, lines)?;
            }
            DrawingEdit::MuteNormcontrolIssue { index, key, muted } => {
                session.mute_normcontrol_issue(*index, key, *muted)?;
            }
            DrawingEdit::ClearMutedNormcontrolIssues { index } => {
                session.clear_muted_normcontrol_issues(*index)?;
            }
        }
    }
    if command.pdf.is_some() && session.is_modified() && !command.save {
        return Err("drawing edits require `save: true` before exporting PDF".into());
    }
    let saved = command.save;
    if saved {
        session.save()?;
    }
    let pages = match &command.pdf {
        Some(pdf) => {
            let options = PdfOverrides { monochrome: command.monochrome, thin_lines: command.thin_lines };
            let project = crate::workspace::project_root(&command.path);
            write_pdf_files_with_settings([command.path.as_path()], None, project.as_deref(), pdf, options, settings)
                .map_err(|error| if saved { format!("PDF export failed after the drawing was saved: {error}") } else { error })?
        }
        None => 0,
    };
    Ok(json!({"sheets": session.doc().sheets(), "saved": saved, "pages": pages}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn project_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mcadr-drawing-command-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("models")).unwrap();
        fs::create_dir_all(dir.join("drawings")).unwrap();
        fs::write(dir.join("mcadr-project.json"), "{}").unwrap();
        let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/flange.json");
        fs::copy(model, dir.join("models/flange.json")).unwrap();
        dir
    }

    fn drawing_text() -> String {
        include_str!("../../../../tests/drawings/flange.drawing.json").to_owned()
    }

    #[test]
    fn projection_chain_turns_with_camera_and_round_trips() {
        use super::super::{
            ProjectionDirection::{Front, Inclined},
            ProjectionSide::{Below, Left},
        };
        let dir = project_dir("project-chain");
        let path = dir.join("drawings/chain.mdw");
        fs::write(
            dir.join("models/body.json"),
            json!({"format":"mcadr/1","features":[
                {"name":"body","op":"prism","polygon":[[0,0],[31,0],[31,7],[10,15],[0,15]],"z0":0,"z1":6}
            ]})
            .to_string(),
        )
        .unwrap();
        fs::write(
            &path,
            json!({"format":"mcadr-drawing/1","source":"../models/body.json","sheets":[
                {"name":"sheet","op":"drawing_sheet","inputs":["body"],"standard":"ESKD","format":"A4",
                 "metadata":{"drawing.views":[
                    {"direction":"top","id":1,"origin":[80,160],"scale":2},
                    {"direction":"front","id":2,"origin":[35,240],"scale":2}
                 ]}}
            ]})
            .to_string(),
        )
        .unwrap();
        let iso = ProjectionDirection::from_cube([1, -1, 1]);
        let free = Inclined { x_axis: [1., 2., 3.], normal: [-1., 3., 4.] };
        let rolled = Inclined { x_axis: [1., 0., -1.], normal: [1., -1., 1.] };
        let root = DimensionView::Instance(1);
        let command: DrawingCommand = serde_json::from_value(json!({"path":path,"save":true,"edits":[
            {"op":"orient_view","index":0,"view":root,"direction":iso},
            {"op":"project_view","index":0,"parent":root,"side":"left"},
            {"op":"project_view","index":0,"parent":{"instance":3},"side":"below"}
        ]}))
        .unwrap();
        let result = run_drawing(&command).unwrap();
        let entries = &result["sheets"][0]["metadata"]["drawing.views"];
        assert_eq!(entries[2]["side"], "left");
        assert_eq!(entries[3]["side"], "below");
        let mut session = DrawingSession::open(&path).unwrap();
        let mut preview = super::super::DrawingPreview::default();
        let original = preview.render(session.doc()).unwrap();
        let views = &original.pages[0].views;
        assert_eq!(views[2].direction, iso.projected(Left).unwrap());
        assert_eq!(views[3].direction, views[2].direction.projected(Below).unwrap());
        assert_eq!(views[2].origin[1], views[0].origin[1]);
        assert_eq!(views[3].origin[0], views[2].origin[0]);
        for direction in [rolled, free] {
            session.orient_view(0, root, direction, &mut preview, &|_| None).unwrap();
            let changed = preview.render(session.doc()).unwrap();
            let turned = &changed.pages[0].views;
            assert_eq!(turned[1], views[1]);
            assert_eq!(turned[0].direction, direction);
            assert_ne!(changed.pages[0].targets[&root].size, original.pages[0].targets[&root].size);
            assert_eq!(turned[3].direction, direction.projected(Left).unwrap().projected(Below).unwrap());
            assert_eq!(changed.computed_projections, 0);
            session.undo().unwrap();
            assert_eq!(&preview.render(session.doc()).unwrap().pages[0].views, views);
            session.redo().unwrap();
            assert_eq!(&preview.render(session.doc()).unwrap().pages[0].views, turned);
            session.undo().unwrap();
        }
        let before = fs::read(&path).unwrap();
        assert!(session.orient_view(0, DimensionView::Instance(3), Front, &mut preview, &|_| None).is_err());
        assert!(!session.is_modified());
        session.save().unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
        let pdf = dir.join("chain.pdf");
        let export = DrawingCommand { edits: vec![], save: false, pdf: Some(pdf.clone()), ..command };
        run_drawing(&export).unwrap();
        let bytes = fs::read(&pdf).unwrap();
        run_drawing(&export).unwrap();
        assert_eq!(fs::read(pdf).unwrap(), bytes);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn projection_chain_recovers_legacy_sides_before_turning_a_detached_family() {
        let dir = project_dir("turn-legacy");
        let path = dir.join("drawings/legacy.mdw");
        let mut file: Value = serde_json::from_str(&drawing_text()).unwrap();
        file["sheets"][0]["metadata"] = json!({"drawing.views":[
            {"direction":"top","parent":"front","origin":[100,180],"detached":true,"scale":10},
            {"direction":"front","origin":[30,90],"scale":10}
        ]});
        fs::write(&path, file.to_string()).unwrap();
        let iso = ProjectionDirection::from_cube([1, -1, 1]);
        let mut session = DrawingSession::open(&path).unwrap();
        let mut preview = super::super::DrawingPreview::default();
        session.orient_view(0, DimensionView::Front, iso, &mut preview, &|_| None).unwrap();
        session.save().unwrap();
        let doc = DrawingDocument::open(&path).unwrap();
        let result = preview.render(&doc).unwrap();
        let child = result.pages[0].views.iter().find(|v| v.key() == DimensionView::Top).unwrap();
        assert_eq!(child.side, Some(ProjectionSide::Below));
        assert_eq!(child.parent, Some(DimensionView::Front));
        assert_eq!(child.direction, iso.projected(ProjectionSide::Below).unwrap());
        assert_eq!(child.origin, [100., 180.]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn two_drawings_from_one_model_edit_save_pdf_and_keep_source_unchanged() {
        let dir = project_dir("two");
        let model = dir.join("models/flange.json");
        let first = dir.join("drawings/first.drawing.json");
        let second = dir.join("drawings/second.drawing.json");
        let copy = dir.join("drawings/copy.drawing.json");
        let text = drawing_text();
        for path in [&first, &second, &copy] {
            fs::write(path, &text).unwrap();
        }
        let source_bytes = fs::read(&model).unwrap();
        let second_bytes = fs::read(&second).unwrap();
        let pdf = dir.join("first.pdf");
        let result = run_drawing(&DrawingCommand {
            path: first.clone(),
            edits: vec![
                DrawingEdit::RenameSheet { index: 0, name: "main".into() },
                DrawingEdit::AddSheet { standard: "ESKD".into(), format: "A3".into() },
                DrawingEdit::UpdateSheetFormat { index: 0, format: "A3".into(), orientation: Some("landscape".into()) },
                DrawingEdit::UpdateSheetStandard { index: 0, standard: "ESKD".into() },
            ],
            save: true,
            pdf: Some(pdf.clone()),
            monochrome: Some(true),
            thin_lines: Some(false),
        })
        .unwrap();
        assert_eq!(result["saved"], json!(true));
        assert_eq!(result["pages"], json!(2));
        let sheets = result["sheets"].as_array().unwrap();
        assert_eq!(sheets.len(), 2);
        assert_eq!(sheets[0]["name"], json!("main"));
        assert_eq!(sheets[0]["format"], json!("A3"));
        assert_eq!(sheets[0]["orientation"], json!("landscape"));
        assert_eq!(sheets[1]["name"], json!("sheet"));
        assert_eq!(sheets[1]["format"], json!("A3"));
        let saved: Value = serde_json::from_slice(&fs::read(&first).unwrap()).unwrap();
        assert_eq!(saved["sheets"].as_array().unwrap().len(), 2);
        let bytes = fs::read(&pdf).unwrap();
        assert!(bytes.starts_with(b"%PDF-"), "PDF signature expected");
        assert_eq!(fs::read(&model).unwrap(), source_bytes, "source model changed");
        assert_eq!(fs::read(&second).unwrap(), second_bytes, "second drawing changed");
        assert_eq!(fs::read(&copy).unwrap(), text.as_bytes(), "copied drawing changed");

        // Add and remove a sheet on the copy, save, then delete the copy: source and second stay unchanged.
        let copy_result = run_drawing(&DrawingCommand {
            path: copy.clone(),
            edits: vec![DrawingEdit::AddSheet { standard: "ESKD".into(), format: "A4".into() }, DrawingEdit::RemoveSheet { index: 1 }],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        assert_eq!(copy_result["saved"], json!(true));
        assert_eq!(copy_result["pages"], json!(0));
        assert_eq!(copy_result["sheets"].as_array().unwrap().len(), 1);
        fs::remove_file(&copy).unwrap();
        assert!(!copy.exists());
        assert_eq!(fs::read(&model).unwrap(), source_bytes);
        assert_eq!(fs::read(&second).unwrap(), second_bytes);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bad_edits_unsaved_pdf_and_json_overwrite_leave_disk_untouched() {
        let dir = project_dir("errors");
        let model = dir.join("models/flange.json");
        let first = dir.join("drawings/first.drawing.json");
        let text = drawing_text();
        fs::write(&first, &text).unwrap();
        let original = fs::read(&first).unwrap();
        let model_bytes = fs::read(&model).unwrap();

        let failed = run_drawing(&DrawingCommand {
            path: first.clone(),
            edits: vec![DrawingEdit::RenameSheet { index: 0, name: "main".into() }, DrawingEdit::RenameSheet { index: 1, name: "lost".into() }],
            save: true,
            pdf: Some(dir.join("failed.pdf")),
            monochrome: None,
            thin_lines: None,
        })
        .unwrap_err();
        assert!(failed.contains("unknown drawing sheet"), "{failed}");
        assert_eq!(fs::read(&first).unwrap(), original, "failed edit touched the drawing");
        assert!(!dir.join("failed.pdf").exists());

        let preview = run_drawing(&DrawingCommand {
            path: first.clone(),
            edits: vec![DrawingEdit::RenameSheet { index: 0, name: "main".into() }],
            save: false,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        assert_eq!(preview["saved"], json!(false));
        assert_eq!(preview["sheets"][0]["name"], json!("main"));
        assert_eq!(preview["pages"], json!(0));
        assert_eq!(fs::read(&first).unwrap(), original, "edits without save wrote the drawing");

        let stale = dir.join("stale.pdf");
        let error = run_drawing(&DrawingCommand {
            path: first.clone(),
            edits: vec![DrawingEdit::RenameSheet { index: 0, name: "main".into() }],
            save: false,
            pdf: Some(stale.clone()),
            monochrome: None,
            thin_lines: None,
        })
        .unwrap_err();
        assert!(error.contains("save"), "{error}");
        assert!(!stale.exists(), "PDF of unsaved edits was written");
        assert_eq!(fs::read(&first).unwrap(), original);

        let exported = run_drawing(&DrawingCommand {
            path: first.clone(),
            edits: Vec::new(),
            save: false,
            pdf: Some(stale.clone()),
            monochrome: None,
            thin_lines: Some(true),
        })
        .unwrap();
        assert_eq!(exported["pages"], json!(1));
        assert!(fs::read(&stale).unwrap().starts_with(b"%PDF-"));
        assert_eq!(fs::read(&first).unwrap(), original);

        for target in [&first, &model] {
            let before = fs::read(target).unwrap();
            let error = run_drawing(&DrawingCommand {
                path: first.clone(),
                edits: Vec::new(),
                save: true,
                pdf: Some(target.clone()),
                monochrome: None,
                thin_lines: None,
            })
            .unwrap_err();
            assert!(error.contains("PDF output"), "{error}");
            assert_eq!(fs::read(target).unwrap(), before);
        }
        let other_json = dir.join("other.json");
        fs::write(&other_json, b"keep").unwrap();
        let error = run_drawing(&DrawingCommand {
            path: first.clone(),
            edits: Vec::new(),
            save: false,
            pdf: Some(other_json.clone()),
            monochrome: None,
            thin_lines: None,
        })
        .unwrap_err();
        assert!(error.contains("JSON"), "{error}");
        assert_eq!(fs::read(&other_json).unwrap(), b"keep");
        assert_eq!(fs::read(&first).unwrap(), original);
        assert_eq!(fs::read(&model).unwrap(), model_bytes);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rename_section_edits_letter_and_rejects_invalid_or_used_letters() {
        let dir = project_dir("rename-section");
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/drawings");
        fs::copy(fixtures.join("flange-drill.json"), dir.join("drawings/flange-drill.json")).unwrap();
        let path = dir.join("drawings/section.drawing.json");
        let text = include_str!("../../../../tests/drawings/flange-section.drawing.json");
        fs::write(&path, text).unwrap();

        let command: DrawingCommand = serde_json::from_value(json!({
            "path": path,
            "edits": [{"op": "rename_section", "index": 0, "view": {"instance": 2}, "letter": "Б"}],
            "save": true
        }))
        .unwrap();
        let result = run_drawing(&command).unwrap();
        assert_eq!(result["saved"], json!(true));
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let sections: Vec<_> =
            saved["sheets"][0]["metadata"]["drawing.views"].as_array().unwrap().iter().filter(|view| view.get("section").is_some()).collect();
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0]["section"]["letter"], json!("Б"));
        let document = DrawingDocument::open(&path).unwrap();
        let rendered = super::super::DrawingPreview::default().render(&document).unwrap();
        assert!(rendered.pages[0].sheet.texts.iter().any(|text| text.text == "Б\u{2014}Б"));
        assert!(!rendered.pages[0].sheet.texts.iter().any(|text| text.text == "А\u{2014}А"));
        let section = rendered.pages[0].views.iter().find(|view| view.is_section()).unwrap();
        let mark = rendered.pages[0].section_mark_geometry(section).unwrap();
        assert_eq!(mark.texts.iter().filter(|text| text.text == "Б").count(), 2);

        // Without save the in-memory result changes but the file stays untouched.
        let before = fs::read(&path).unwrap();
        let preview = run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![DrawingEdit::RenameSection { index: 0, view: DimensionView::Instance(2), letter: "В".into() }],
            save: false,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        assert_eq!(preview["saved"], json!(false));
        let preview_section =
            preview["sheets"][0]["metadata"]["drawing.views"].as_array().unwrap().iter().find(|v| v.get("section").is_some()).unwrap();
        assert_eq!(preview_section["section"]["letter"], json!("В"));
        assert_eq!(fs::read(&path).unwrap(), before);

        // Invalid and already used letters are rejected with the file untouched.
        let error = run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![DrawingEdit::RenameSection { index: 0, view: DimensionView::Instance(2), letter: "Х".into() }],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap_err();
        assert!(error.contains("invalid section letter"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), before);

        let two_path = dir.join("drawings/two-sections.drawing.json");
        let mut two: Value = serde_json::from_str(text).unwrap();
        let views = two["sheets"][0]["metadata"]["drawing.views"].as_array_mut().unwrap();
        views[1]["section"]["letter"] = json!("В");
        views[1]["origin"] = json!([110.0, 80.0]);
        let mut second = views[1].clone();
        second["id"] = json!(3);
        second["section"]["letter"] = json!("Б");
        second["origin"] = json!([170.0, 80.0]);
        views.push(second);
        fs::write(&two_path, serde_json::to_vec_pretty(&two).unwrap()).unwrap();
        let before_two = fs::read(&two_path).unwrap();
        let error = run_drawing(&DrawingCommand {
            path: two_path.clone(),
            edits: vec![DrawingEdit::RenameSection { index: 0, view: DimensionView::Instance(2), letter: "Б".into() }],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap_err();
        assert!(error.contains("already used"), "{error}");
        assert_eq!(fs::read(&two_path).unwrap(), before_two);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pdf_export_replaces_links_without_touching_sources_or_foreign_temp() {
        let dir = project_dir("links");
        let model = dir.join("models/flange.json");
        let drawing = dir.join("drawings/first.drawing.json");
        fs::write(&drawing, drawing_text()).unwrap();
        let source_bytes = fs::read(&model).unwrap();

        let link = dir.join("link.pdf");
        fs::hard_link(&model, &link).unwrap();
        let result = run_drawing(&DrawingCommand {
            path: drawing.clone(),
            edits: Vec::new(),
            save: false,
            pdf: Some(link.clone()),
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        assert_eq!(result["pages"], json!(1));
        assert!(fs::read(&link).unwrap().starts_with(b"%PDF-"), "rename must replace the link entry, not its target");
        assert_eq!(fs::read(&model).unwrap(), source_bytes, "hard-linked source was modified");

        let pdf = dir.join("blocked.pdf");
        let temp = pdf.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&temp, b"other writer").unwrap();
        assert!(
            run_drawing(&DrawingCommand {
                path: drawing.clone(),
                edits: Vec::new(),
                save: false,
                pdf: Some(pdf.clone()),
                monochrome: None,
                thin_lines: None,
            })
            .is_err()
        );
        assert!(!pdf.exists());
        assert_eq!(fs::read(&temp).unwrap(), b"other writer", "foreign temporary file was removed or overwritten");
        assert_eq!(fs::read(&model).unwrap(), source_bytes);
        fs::remove_file(&temp).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pdf_failure_after_save_reports_the_saved_drawing() {
        let dir = project_dir("saved");
        let model = dir.join("models/flange.json");
        let drawing = dir.join("drawings/first.drawing.json");
        fs::write(&drawing, drawing_text()).unwrap();
        fs::remove_file(&model).unwrap();
        let pdf = dir.join("out.pdf");
        let error = run_drawing(&DrawingCommand {
            path: drawing.clone(),
            edits: vec![DrawingEdit::RenameSheet { index: 0, name: "main".into() }],
            save: true,
            pdf: Some(pdf.clone()),
            monochrome: None,
            thin_lines: None,
        })
        .unwrap_err();
        assert!(error.contains("saved"), "{error}");
        assert!(!pdf.exists());
        let saved: Value = serde_json::from_slice(&fs::read(&drawing).unwrap()).unwrap();
        assert_eq!(saved["sheets"][0]["name"], json!("main"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drawing_parameters_and_edits_reject_unknown_fields() {
        assert!(serde_json::from_value::<DrawingCommand>(json!({"path": "d.json", "extra": 1})).is_err());
        assert!(
            serde_json::from_value::<DrawingCommand>(json!({
                "path": "d.json",
                "edits": [{"op": "rename_sheet", "index": 0, "name": "main", "extra": 1}]
            }))
            .is_err()
        );
        assert!(serde_json::from_value::<DrawingCommand>(json!({"path": "d.json", "edits": [{"op": "unknown"}]})).is_err());
    }

    fn rich_legacy_model(project: &Path, model: &Path) {
        use crate::drawing::dimensions::DimensionView;
        use mcadr_drawing::dimension::LinearDirection;
        let mut session = crate::Session::default();
        session.execute("new", &json!({"project": project})).unwrap();
        session.execute("set_parameter", &json!({"name": "w", "value": 60})).unwrap();
        session.execute("set_parameter", &json!({"name": "h", "value": 40})).unwrap();
        session.execute("add", &json!({"name": "plate", "op": "prism", "polygon": [[0, 0], [60, 0], [60, 40], [0, 40]], "z0": 0, "z1": 10})).unwrap();
        session
            .execute(
                "add",
                &json!({
                    "name": "drawing", "op": "drawing_sheet", "inputs": ["plate"],
                    "standard": "ESKD", "format": "A4", "title_block": "form2a",
                    "properties": {"designation": "АБВГ.001.001", "title": "Крышка", "material": "Сталь"}
                }),
            )
            .unwrap();
        let page = session.drawing_pages().unwrap().0.into_iter().find(|page| page.name == "drawing").unwrap();
        let mut views = page.views.clone();
        assert!(!views.is_empty());
        views[0].origin[0] += 2.0;
        views[0].origin[1] += 2.0;
        session.execute("set_drawing_views", &json!({"sheet": "drawing", "views": serde_json::to_value(&views).unwrap()})).unwrap();
        let page = session.drawing_pages().unwrap().0.into_iter().find(|page| page.name == "drawing").unwrap();
        let targets: Vec<_> = page.dimension_views[&DimensionView::Front].targets(LinearDirection::Horizontal).collect();
        let (min_id, min_kind, min_points) = targets.iter().min_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0])).unwrap();
        let (max_id, max_kind, max_points) = targets.iter().max_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0])).unwrap();
        assert!(min_points != max_points && (min_id != max_id || min_kind != max_kind));
        let placement = [f64::midpoint(min_points[0][0], max_points[0][0]), min_points[0][1].min(max_points[0][1]) - 12.];
        session
            .execute(
                "add_drawing_dimension",
                &json!({"sheet": "drawing", "dimension": {
                    "view": "front", "direction": "horizontal", "placement": placement,
                    "anchors": [
                        {"id": format!("{min_id:?}"), "kind": min_kind},
                        {"id": format!("{max_id:?}"), "kind": max_kind}
                    ]
                }}),
            )
            .unwrap();
        session
            .execute("set_technical_requirements", &json!({"sheet": "drawing", "lines": ["1. *Размеры для справок.", "2. Острые кромки притупить."]}))
            .unwrap();
        session.execute("update_sheet_standard", &json!({"sheet": "drawing"})).unwrap();
        session
            .execute(
                "add",
                &json!({
                    "name": "table", "op": "drawing_sheet", "inputs": ["drawing"],
                    "standard": "ESKD", "format": "A4", "title_block": "form2a"
                }),
            )
            .unwrap();
        let template: Value = serde_json::from_str(include_str!("../../../../library/table/parameters.json")).unwrap();
        session.execute("set_sheet_table", &json!({"sheet": "table", "table": {"source": "parameters", "template": template["table"]}})).unwrap();
        session.execute("save", &json!({"path": model})).unwrap();
    }

    #[test]
    fn extract_embedded_sheets_preserves_rich_sheet_data_and_pdf() {
        let dir = std::env::temp_dir().join(format!("mcadr-extract-rich-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let project = dir.join("Старый проект");
        fs::create_dir_all(project.join("Детали")).unwrap();
        fs::write(project.join("mcadr-project.json"), "{}").unwrap();
        let model = project.join("Детали/Крышка.json");
        rich_legacy_model(&project, &model);
        let source_bytes = fs::read(&model).unwrap();
        let original: Value = serde_json::from_slice(&source_bytes).unwrap();
        let old_sheets: Vec<Value> = original["features"].as_array().unwrap().iter().filter(|f| f["op"] == json!("drawing_sheet")).cloned().collect();
        assert_eq!(old_sheets.len(), 2);
        use crate::drawing::dimensions::{METADATA_KEY, TECHNICAL_REQUIREMENTS_KEY};
        use crate::drawing::{STANDARD_KEY, TABLE_KEY, VIEWS_KEY};
        assert_eq!(old_sheets[0]["title_block"], json!("form2a"));
        assert_eq!(old_sheets[0]["properties"]["designation"], json!("АБВГ.001.001"));
        assert!(old_sheets[0]["metadata"][VIEWS_KEY].as_array().is_some_and(|views| views.len() == 3));
        assert!(old_sheets[0]["metadata"][METADATA_KEY].as_array().is_some_and(|dimensions| dimensions.len() == 1));
        assert!(old_sheets[0]["metadata"][STANDARD_KEY].is_object());
        assert!(old_sheets[0]["metadata"][TECHNICAL_REQUIREMENTS_KEY].as_array().is_some_and(|lines| lines.len() == 2));
        assert!(old_sheets[1]["metadata"][TABLE_KEY].is_object());
        assert_eq!(old_sheets[1]["inputs"], json!(["drawing"]));

        let old_pdf = dir.join("old.pdf");
        super::super::write_pdf_files([model.as_path()], None, Some(&project), &old_pdf, PdfOverrides::default()).unwrap();
        let old_pdf_bytes = fs::read(&old_pdf).unwrap();

        let result = run_extract_drawing(&ExtractDrawingCommand { path: model.clone(), model: None, drawing: None }).unwrap();
        let model_out = model.with_extension("mpt");
        let drawing_out = model.with_extension("mdw");
        assert_eq!(result["model"], json!(model_out.display().to_string()));
        assert_eq!(result["drawing"], json!(drawing_out.display().to_string()));
        assert_eq!(result["sheets"], json!(2));
        assert_eq!(fs::read(&model).unwrap(), source_bytes, "the source model changed");
        assert!(model_out.is_file() && drawing_out.is_file());

        let copy: Value = serde_json::from_slice(&fs::read(&model_out).unwrap()).unwrap();
        assert!(
            copy["features"].as_array().unwrap().iter().all(|feature| feature["op"] != json!("drawing_sheet")),
            "the model copy still contains drawing sheets"
        );
        let copy_doc = crate::parse_doc(&fs::read_to_string(&model_out).unwrap()).unwrap();
        assert!(copy_doc.root.nodes().iter().all(|node| !matches!(node.op, mcadr_ops::Op::DrawingSheet { .. })));
        let drawing: Value = serde_json::from_slice(&fs::read(&drawing_out).unwrap()).unwrap();
        assert_eq!(drawing["format"], json!("mcadr-drawing/1"));
        assert_eq!(drawing["sheets"], Value::Array(old_sheets.clone()));
        let document = DrawingDocument::open(&drawing_out).unwrap();
        assert_eq!(document.source(), Some(Path::new("Крышка.mpt")));

        let new_pdf = dir.join("new.pdf");
        super::super::write_pdf_files([drawing_out.as_path()], None, Some(&project), &new_pdf, PdfOverrides::default()).unwrap();
        assert_eq!(fs::read(&new_pdf).unwrap(), old_pdf_bytes, "PDF changed after extraction");
        let drawing_bytes = fs::read(&drawing_out).unwrap();
        DrawingSession::open(&drawing_out).unwrap().save().unwrap();
        assert_eq!(fs::read(&drawing_out).unwrap(), drawing_bytes, "reopening changed the drawing file");
        let reopened_pdf = dir.join("reopened.pdf");
        super::super::write_pdf_files([drawing_out.as_path()], None, Some(&project), &reopened_pdf, PdfOverrides::default()).unwrap();
        assert_eq!(fs::read(&reopened_pdf).unwrap(), old_pdf_bytes, "PDF changed after reopening");

        let moved = dir.join("Новый проект");
        fs::rename(&project, &moved).unwrap();
        let moved_pdf = dir.join("moved.pdf");
        super::super::write_pdf_files([moved.join("Детали/Крышка.mdw").as_path()], None, Some(&moved), &moved_pdf, PdfOverrides::default()).unwrap();
        assert_eq!(fs::read(&moved_pdf).unwrap(), old_pdf_bytes, "moving the project folder changed the drawing");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn extract_embedded_sheets_books_and_rejects_errors_without_partial_pairs() {
        let dir = std::env::temp_dir().join(format!("mcadr-extract-book-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let project = dir.join("Проект");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("mcadr-project.json"), "{}").unwrap();
        let first = project.join("Первая.json");
        rich_legacy_model(&project, &first);
        let second = project.join("Вторая.json");
        fs::write(
            &second,
            json!({"format":"mcadr/1","features":[
                {"name":"body","op":"prism","polygon":[[0,0],[20,0],[20,10],[0,10]],"z0":0,"z1":5},
                {"name":"drawing","op":"drawing_sheet","inputs":["body"],"standard":"ESKD","format":"A4"}
            ]})
            .to_string(),
        )
        .unwrap();
        let old_book = dir.join("old-book.pdf");
        super::super::write_pdf_files([first.as_path(), second.as_path()], None, Some(&project), &old_book, PdfOverrides::default()).unwrap();
        let old_bytes = fs::read(&old_book).unwrap();

        let first_result = run_extract_drawing(&ExtractDrawingCommand { path: first.clone(), model: None, drawing: None }).unwrap();
        let second_result = run_extract_drawing(&ExtractDrawingCommand { path: second.clone(), model: None, drawing: None }).unwrap();
        let new_book = dir.join("new-book.pdf");
        super::super::write_pdf_files(
            [Path::new(first_result["drawing"].as_str().unwrap()), Path::new(second_result["drawing"].as_str().unwrap())],
            None,
            Some(&project),
            &new_book,
            PdfOverrides::default(),
        )
        .unwrap();
        assert_eq!(fs::read(&new_book).unwrap(), old_bytes, "book PDF changed after extraction");
        let moved = dir.join("Перенесённый проект");
        fs::rename(&project, &moved).unwrap();
        let moved_book = dir.join("moved-book.pdf");
        super::super::write_pdf_files(
            [moved.join("Первая.mdw").as_path(), moved.join("Вторая.mdw").as_path()],
            None,
            Some(&moved),
            &moved_book,
            PdfOverrides::default(),
        )
        .unwrap();
        assert_eq!(fs::read(&moved_book).unwrap(), old_bytes, "book PDF changed after moving the project folder");

        // Repeating the transfer refuses existing outputs and leaves them alone.
        let first_mpt = moved.join("Первая.mpt");
        let first_mdw = moved.join("Первая.mdw");
        let mpt_bytes = fs::read(&first_mpt).unwrap();
        let mdw_bytes = fs::read(&first_mdw).unwrap();
        let error = run_extract_drawing(&ExtractDrawingCommand { path: moved.join("Первая.json"), model: None, drawing: None }).unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(fs::read(&first_mpt).unwrap(), mpt_bytes);
        assert_eq!(fs::read(&first_mdw).unwrap(), mdw_bytes);

        // Only one existing target: no partial pair and no overwrite.
        let partial = moved.join("Частичная.json");
        fs::copy(moved.join("Вторая.json"), &partial).unwrap();
        let existing = moved.join("Частичная.mdw");
        fs::write(&existing, b"keep me").unwrap();
        let error = run_extract_drawing(&ExtractDrawingCommand { path: partial.clone(), model: None, drawing: None }).unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(fs::read(&existing).unwrap(), b"keep me");
        assert!(!moved.join("Частичная.mpt").exists());

        // No sheets, invalid metadata and the source already being the default `.mpt` output are errors.
        let empty = moved.join("Пустая.json");
        fs::write(
            &empty,
            json!({"format":"mcadr/1","features":[{"name":"body","op":"prism","polygon":[[0,0],[10,0],[10,5],[0,5]],"z0":0,"z1":2}]}).to_string(),
        )
        .unwrap();
        let empty_bytes = fs::read(&empty).unwrap();
        let error = run_extract_drawing(&ExtractDrawingCommand { path: empty.clone(), model: None, drawing: None }).unwrap_err();
        assert!(error.contains("no embedded drawing sheets"), "{error}");
        assert_eq!(fs::read(&empty).unwrap(), empty_bytes);
        assert!(!moved.join("Пустая.mpt").exists() && !moved.join("Пустая.mdw").exists());

        let broken = moved.join("Битая.json");
        fs::write(
            &broken,
            json!({"format":"mcadr/1","features":[
                {"name":"body","op":"prism","polygon":[[0,0],[10,0],[10,5],[0,5]],"z0":0,"z1":2},
                {"name":"drawing","op":"drawing_sheet","inputs":["body"],"standard":"ESKD","format":"A4",
                 "metadata":{"drawing.fragments":[{"sketch":"missing","origin":[0,0],"scale":1}]}}
            ]})
            .to_string(),
        )
        .unwrap();
        let broken_bytes = fs::read(&broken).unwrap();
        let error = run_extract_drawing(&ExtractDrawingCommand { path: broken.clone(), model: None, drawing: None }).unwrap_err();
        assert!(error.contains("missing") || error.contains("sketch"), "{error}");
        assert_eq!(fs::read(&broken).unwrap(), broken_bytes);
        assert!(!moved.join("Битая.mpt").exists() && !moved.join("Битая.mdw").exists());

        let legacy_named = moved.join("Старый.mpt");
        fs::write(
            &legacy_named,
            json!({"format":"mcadr/1","features":[
                {"name":"body","op":"prism","polygon":[[0,0],[10,0],[10,5],[0,5]],"z0":0,"z1":2},
                {"name":"drawing","op":"drawing_sheet","inputs":["body"],"standard":"ESKD","format":"A4"}
            ]})
            .to_string(),
        )
        .unwrap();
        let legacy_bytes = fs::read(&legacy_named).unwrap();
        let error = run_extract_drawing(&ExtractDrawingCommand { path: legacy_named.clone(), model: None, drawing: None }).unwrap_err();
        assert!(error.contains("overwrite the source"), "{error}");
        assert_eq!(fs::read(&legacy_named).unwrap(), legacy_bytes);
        let explicit_model = moved.join("Старый-копия.mpt");
        let explicit_drawing = moved.join("Старый-чертёж.mdw");
        let result = run_extract_drawing(&ExtractDrawingCommand {
            path: legacy_named.clone(),
            model: Some(explicit_model.clone()),
            drawing: Some(explicit_drawing.clone()),
        })
        .unwrap();
        assert_eq!(result["model"], json!(explicit_model.display().to_string()));
        assert_eq!(result["drawing"], json!(explicit_drawing.display().to_string()));
        assert_eq!(fs::read(&legacy_named).unwrap(), legacy_bytes);
        assert_eq!(DrawingDocument::open(&explicit_drawing).unwrap().source(), Some(Path::new("Старый-копия.mpt")));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn flat_bend_line_types_match_between_preview_and_pdf_export() {
        let dir = project_dir("flat-bend-lines");
        let model_path = dir.join("models/z_sheet.mpt");
        let drawing_path = dir.join("drawings/z_sheet.mdw");
        let mut model_json = json!({
            "format": "mcadr/1",
            "features": [
                {
                    "name": "path",
                    "op": "sketch",
                    "sketch": {
                        "points": { "a": [0, 0], "b": [0, 30], "c": [30, 30], "d": [30, 60] },
                        "lines": {
                            "ab": { "from": "a", "to": "b" },
                            "bc": { "from": "b", "to": "c" },
                            "cd": { "from": "c", "to": "d" }
                        }
                    }
                },
                {
                    "name": "sheet_body",
                    "op": "sheet",
                    "inputs": ["path"],
                    "thickness": 2,
                    "radius": 2,
                    "side": "left",
                    "z0": 0,
                    "z1": 40
                }
            ]
        });
        let base_text = model_json.to_string();
        let base_graph = crate::build_graph(&model_path, None, &base_text).unwrap();
        let evaluator = mcadr_graph::Evaluator::default();
        let base_eval = evaluator.evaluate(&base_graph);
        let sheet_node = base_graph.nodes().iter().position(|n| n.name == "sheet_body").unwrap() as u32;
        let mcadr_ops::Value::Body(body) = base_eval.results[sheet_node as usize].as_ref().unwrap().as_ref() else {
            panic!("expected sheet body");
        };
        let face_id = body.faces().iter().find(|f| matches!(f.surface, mcadr_brep::Surface::Plane(_))).map(|f| format!("{:032x}", f.id.0)).unwrap();
        model_json["features"].as_array_mut().unwrap().push(json!({
            "name": "flat",
            "op": "unfold",
            "inputs": ["sheet_body"],
            "face": face_id,
            "k_factor": 0.44
        }));
        fs::write(&model_path, model_json.to_string()).unwrap();

        let doc = crate::parse_doc(&fs::read_to_string(&model_path).unwrap()).unwrap();
        let choice = super::super::ViewSource::flat_choices(&drawing_path, &model_path, &doc, None).unwrap().remove(0);

        let mut drawing_session = DrawingSession::new_empty(&drawing_path).unwrap();
        drawing_session.update_sheet_format(0, "A4", Some("landscape")).unwrap();
        drawing_session
            .set_sheet_flat(
                0,
                Some(super::super::FlatView { source: choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() }),
            )
            .unwrap();
        drawing_session.save().unwrap();

        let dashed_pattern = "[3 1.5] 0 d";
        let dash_double_dot_pattern = "[6 1 0.8 1 0.8 1] 0 d";

        // 1. Standalone drawing PDF export: default falls back to layer style (no dashed bend lines).
        let default_pdf = dir.join("default.pdf");
        run_drawing(&DrawingCommand {
            path: drawing_path.clone(),
            edits: Vec::new(),
            save: false,
            pdf: Some(default_pdf.clone()),
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        let default_bytes = String::from_utf8_lossy(&fs::read(&default_pdf).unwrap()).into_owned();
        assert!(default_bytes.contains(dash_double_dot_pattern), "expected dash_double_dot in default PDF");
        assert!(!default_bytes.contains(dashed_pattern), "did not expect dashed bend lines in default PDF");

        // 2. Standalone drawing PDF export with explicit flat_bend_line_types emits both patterns.
        let custom_pdf = dir.join("custom.pdf");
        let settings = super::super::DrawingRenderSettings {
            flat_bend_line_types: Some(("dash_double_dot".into(), "dashed".into())),
            bending_config: mcadr_bends::PartBendingConfig::default(),
        };
        run_drawing_with_settings(
            &DrawingCommand {
                path: drawing_path.clone(),
                edits: Vec::new(),
                save: false,
                pdf: Some(custom_pdf.clone()),
                monochrome: None,
                thin_lines: None,
            },
            &settings,
        )
        .unwrap();
        let custom_bytes = String::from_utf8_lossy(&fs::read(&custom_pdf).unwrap()).into_owned();
        assert!(custom_bytes.contains(dash_double_dot_pattern), "expected dash_double_dot for bend-up in custom PDF");
        assert!(custom_bytes.contains(dashed_pattern), "expected dashed for bend-down in custom PDF");

        // 3. Embedded drawing sheet in Session: drawing_pages() and export_pdf both apply flat_bend_line_types.
        let mut session = crate::session::Session::default();
        session.execute("open", &json!({"path": model_path.display().to_string(), "project": dir.display().to_string()})).unwrap();
        session
            .execute(
                "add",
                &json!({
                    "name": "sheet",
                    "op": "drawing_sheet",
                    "inputs": ["flat"],
                    "standard": "ESKD",
                    "format": "A4"
                }),
            )
            .unwrap();
        session.set_flat_bend_line_types("dash_double_dot", "dashed");
        let (pages, _fonts) = session.drawing_pages().unwrap();
        assert!(pages[0].strokes.iter().any(|s| s.dash_mm == [3.0, 1.5]), "expected dashed bend-down stroke in session drawing_pages()");
        assert!(
            pages[0].strokes.iter().any(|s| s.dash_mm == [6.0, 1.0, 0.8, 1.0, 0.8, 1.0]),
            "expected dash_double_dot bend-up stroke in session drawing_pages()"
        );

        let embedded_pdf = dir.join("embedded.pdf");
        session.execute("export_pdf", &json!({"path": embedded_pdf.display().to_string()})).unwrap();
        let embedded_bytes = String::from_utf8_lossy(&fs::read(&embedded_pdf).unwrap()).into_owned();
        assert!(embedded_bytes.contains(dash_double_dot_pattern), "expected dash_double_dot in embedded PDF");
        assert!(embedded_bytes.contains(dashed_pattern), "expected dashed in embedded PDF");

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drawing_command_applies_add_leader_edit_and_exports_pdf() {
        let dir = project_dir("add-leader");
        let path = dir.join("drawings/leader.drawing.json");
        fs::write(&path, drawing_text()).unwrap();
        let leader: crate::drawing::dimensions::LeaderAnnotation = serde_json::from_value(json!({
            "view": "front",
            "tips": [{"target": {"kind": "point", "point": [120.0, 200.0]}}],
            "text_above": ["Выноска"],
            "placement": [140.0, 240.0],
            "shelf_side": "left"
        }))
        .unwrap();
        let pdf = dir.join("leader.pdf");
        let result = run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![DrawingEdit::AddLeader { index: 0, leader }],
            save: true,
            pdf: Some(pdf.clone()),
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        assert_eq!(result["saved"], json!(true));
        assert!(fs::read(&pdf).unwrap().starts_with(b"%PDF-"));
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let annotations = saved["sheets"][0]["metadata"]["drawing.dimensions"].as_array().unwrap();
        assert_eq!(annotations.len(), 1);
        assert_eq!(annotations[0]["tips"][0]["target"]["kind"], json!("point"));
        assert_eq!(annotations[0]["text_above"], json!(["Выноска"]));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn drawing_command_edits_bend_callout_overrides_and_rejects_bad_values() {
        let dir = project_dir("bend-callouts");
        let model_path = dir.join("models/sheet_v_tabs.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_v_tabs.json");
        fs::copy(fixture, &model_path).unwrap();
        let doc = crate::parse_doc(&fs::read_to_string(&model_path).unwrap()).unwrap();
        let path = dir.join("drawings/bends.drawing.json");
        let choice = super::super::ViewSource::flat_choices(&path, &model_path, &doc, None).unwrap().remove(0);
        let mut setup = DrawingSession::new_empty(&path).unwrap();
        setup.update_sheet_format(0, "A4", Some("landscape")).unwrap();
        setup
            .set_sheet_flat(
                0,
                Some(super::super::FlatView { source: choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() }),
            )
            .unwrap();
        setup.save().unwrap();
        let mut preview = super::super::DrawingPreview::default();
        let page = preview.render(setup.doc()).unwrap().pages.remove(0);
        let key_a = page.bend_callouts.iter().find(|callout| callout.order == 1).unwrap().key.clone();
        let key_b = page.bend_callouts.iter().find(|callout| callout.order == 2).unwrap().key.clone();

        let parsed: DrawingCommand = serde_json::from_value(json!({
            "path": path,
            "edits": [
                {"op": "move_bend_callout", "index": 0, "key": "bend-x", "placement": [1.0, 2.0]},
                {"op": "reset_bend_callout", "index": 0, "key": "bend-x"},
                {"op": "set_bend_callout_note", "index": 0, "key": "bend-x", "note": null},
                {"op": "set_bend_callout_hidden", "index": 0, "key": "bend-x", "hidden": true},
                {"op": "show_all_bend_callouts", "index": 0}
            ]
        }))
        .unwrap();
        assert_eq!(parsed.edits.len(), 5);

        let result = run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![
                DrawingEdit::MoveBendCallout { index: 0, key: key_a.clone(), placement: [110.0, 70.0] },
                DrawingEdit::SetBendCalloutNote { index: 0, key: key_a.clone(), note: Some("  сноска  ".into()) },
                DrawingEdit::SetBendCalloutHidden { index: 0, key: key_b.clone(), hidden: true },
            ],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        assert_eq!(result["saved"], json!(true));
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let meta = &saved["sheets"][0]["metadata"][super::super::BEND_CALLOUTS_KEY];
        assert_eq!(meta[key_a.as_str()]["placement"], json!([110.0, 70.0]));
        assert_eq!(meta[key_a.as_str()]["note"], json!("сноска"));
        assert_eq!(meta[key_b.as_str()]["hidden"], json!(true));

        let reopened = DrawingDocument::open(&path).unwrap();
        let mut reopened_preview = super::super::DrawingPreview::default();
        let page = reopened_preview.render(&reopened).unwrap().pages.remove(0);
        let callout_a = page.bend_callouts.iter().find(|callout| callout.key == key_a).unwrap();
        assert!(callout_a.is_manual && !callout_a.hidden);
        assert_eq!(callout_a.placement, [110.0, 70.0]);
        assert_eq!(callout_a.note.as_deref(), Some("сноска"));
        assert!(page.bend_callouts.iter().find(|callout| callout.key == key_b).unwrap().hidden);

        // Saving without edits leaves the file byte-identical; preview edits do not write.
        let bytes_before = fs::read(&path).unwrap();
        run_drawing(&DrawingCommand { path: path.clone(), edits: Vec::new(), save: true, pdf: None, monochrome: None, thin_lines: None }).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes_before);
        let preview_only = run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![DrawingEdit::ShowAllBendCallouts { index: 0 }],
            save: false,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        assert_eq!(preview_only["saved"], json!(false));
        assert!(preview_only["sheets"][0]["metadata"][super::super::BEND_CALLOUTS_KEY].get(key_b.as_str()).is_none());
        assert_eq!(fs::read(&path).unwrap(), bytes_before);

        // Reset + show all clears every override and removes the metadata key.
        run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![
                DrawingEdit::ShowAllBendCallouts { index: 0 },
                DrawingEdit::ResetBendCallout { index: 0, key: key_a.clone() },
                DrawingEdit::SetBendCalloutNote { index: 0, key: key_a.clone(), note: None },
            ],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(saved["sheets"][0]["metadata"].get(super::super::BEND_CALLOUTS_KEY).is_none());
        let bytes_clean = fs::read(&path).unwrap();

        let bad_coords = run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![DrawingEdit::MoveBendCallout { index: 0, key: key_a.clone(), placement: [f64::NAN, 0.0] }],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap_err();
        assert!(bad_coords.contains("finite"), "{bad_coords}");
        let bad_key = run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![DrawingEdit::SetBendCalloutHidden { index: 0, key: "  ".into(), hidden: true }],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap_err();
        assert!(bad_key.contains("empty"), "{bad_key}");
        assert_eq!(fs::read(&path).unwrap(), bytes_clean);

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drawing_session_normcontrol_reports_a_clean_sheet() {
        let dir = project_dir("normcontrol-session");
        let path = dir.join("drawings/clean.drawing.json");
        fs::write(&path, drawing_text()).unwrap();
        let session = DrawingSession::open(&path).unwrap();
        let mut preview = crate::drawing::DrawingPreview::default();
        let report = session.check_normcontrol(0, &mut preview, &|_| None).unwrap();
        assert!(report.issues.iter().all(|i| matches!(i, crate::drawing::automation::NormcontrolIssue::SheetThicknessMissing { .. })), "{report:?}");
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn drawing_command_edits_hole_table_and_callouts_and_rejects_bad_values() {
        use super::super::{HOLE_CALLOUTS_KEY, HOLE_TABLE_KEY, HOLE_TABLE_ORIGIN_KEY, HoleTableConfig};
        let dir = project_dir("hole-table");
        let model_path = dir.join("models/sheet_pattern_cuts.json");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/models/sheet_pattern_cuts.json");
        fs::copy(fixture, &model_path).unwrap();
        let doc = crate::parse_doc(&fs::read_to_string(&model_path).unwrap()).unwrap();
        let path = dir.join("drawings/pattern.drawing.json");
        let choice = super::super::ViewSource::flat_choices(&path, &model_path, &doc, None).unwrap().remove(0);
        let mut setup = DrawingSession::new_empty(&path).unwrap();
        setup.update_sheet_format(0, "A4", Some("landscape")).unwrap();
        setup
            .set_sheet_flat(
                0,
                Some(super::super::FlatView { source: choice.source, origin: None, scale: None, rotated_90: false, breaks: Vec::new() }),
            )
            .unwrap();
        setup.save().unwrap();
        let mut preview = super::super::DrawingPreview::default();
        // The table is not requested yet, so hole callouts are absent until configured.
        let config = HoleTableConfig::default();
        setup.set_sheet_hole_table(0, Some(config.clone())).unwrap();
        let page = preview.render(setup.doc()).unwrap().pages.remove(0);
        let key_a = page.hole_callouts[0].key.clone();
        let key_b = page.hole_callouts[1].key.clone();

        let parsed: DrawingCommand = serde_json::from_value(json!({
            "path": path,
            "edits": [
                {"op": "set_hole_table", "index": 0, "table": {"view": "flat"}},
                {"op": "move_hole_table", "index": 0, "origin": [180.0, 60.0]},
                {"op": "move_hole_callout", "index": 0, "key": "hole-x", "placement": [1.0, 2.0]},
                {"op": "reset_hole_callout", "index": 0, "key": "hole-x"},
                {"op": "set_hole_callout_note", "index": 0, "key": "hole-x", "note": null},
                {"op": "set_hole_callout_hidden", "index": 0, "key": "hole-x", "hidden": true},
                {"op": "show_all_hole_callouts", "index": 0}
            ]
        }))
        .unwrap();
        assert_eq!(parsed.edits.len(), 7);
        let parsed_remove: DrawingCommand = serde_json::from_value(json!({
            "path": path,
            "edits": [{"op": "set_hole_table", "index": 0}]
        }))
        .unwrap();
        assert!(matches!(parsed_remove.edits[0], DrawingEdit::SetHoleTable { table: None, .. }));

        let result = run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![
                DrawingEdit::SetHoleTable { index: 0, table: Some(config.clone()) },
                DrawingEdit::MoveHoleTable { index: 0, origin: Some([180.0, 60.0]) },
                DrawingEdit::MoveHoleCallout { index: 0, key: key_a.clone(), placement: [150.0, 120.0] },
                DrawingEdit::SetHoleCalloutNote { index: 0, key: key_a.clone(), note: Some("  сноска  ".into()) },
                DrawingEdit::SetHoleCalloutHidden { index: 0, key: key_b.clone(), hidden: true },
            ],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        assert_eq!(result["saved"], json!(true));
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["sheets"][0]["metadata"][HOLE_TABLE_KEY]["view"], json!("flat"));
        assert_eq!(saved["sheets"][0]["metadata"][HOLE_TABLE_ORIGIN_KEY], json!([180.0, 60.0]));
        let meta = &saved["sheets"][0]["metadata"][HOLE_CALLOUTS_KEY];
        assert_eq!(meta[key_a.as_str()]["placement"], json!([150.0, 120.0]));
        assert_eq!(meta[key_a.as_str()]["note"], json!("сноска"));
        assert_eq!(meta[key_b.as_str()]["hidden"], json!(true));

        let reopened = DrawingDocument::open(&path).unwrap();
        let mut reopened_preview = super::super::DrawingPreview::default();
        let page = reopened_preview.render(&reopened).unwrap().pages.remove(0);
        assert!(page.hole_table_shown);
        let callout_a = page.hole_callouts.iter().find(|callout| callout.key == key_a).unwrap();
        assert!(callout_a.is_manual && !callout_a.hidden);
        assert_eq!(callout_a.placement, [150.0, 120.0]);
        assert_eq!(callout_a.note.as_deref(), Some("сноска"));
        assert!(page.sheet.texts.iter().any(|text| text.text == "сноска"));
        assert!(page.hole_callouts.iter().find(|callout| callout.key == key_b).unwrap().hidden);

        // Preview-only reset and show-all edits leave the file untouched.
        let bytes_before = fs::read(&path).unwrap();
        let preview_only = run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![DrawingEdit::ResetHoleCallout { index: 0, key: key_a.clone() }, DrawingEdit::ShowAllHoleCallouts { index: 0 }],
            save: false,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        assert_eq!(preview_only["saved"], json!(false));
        let preview_meta = &preview_only["sheets"][0]["metadata"][HOLE_CALLOUTS_KEY];
        assert!(preview_meta[key_a.as_str()].get("placement").is_none());
        assert_eq!(preview_meta[key_a.as_str()]["note"], json!("сноска"));
        assert!(preview_meta.get(key_b.as_str()).is_none());
        assert_eq!(fs::read(&path).unwrap(), bytes_before);

        // Reset + clear note + show-all removes every override and the metadata key.
        run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![
                DrawingEdit::ShowAllHoleCallouts { index: 0 },
                DrawingEdit::ResetHoleCallout { index: 0, key: key_a.clone() },
                DrawingEdit::SetHoleCalloutNote { index: 0, key: key_a.clone(), note: None },
            ],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(saved["sheets"][0]["metadata"].get(HOLE_CALLOUTS_KEY).is_none());

        // Removing the table also removes its manual origin.
        run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![DrawingEdit::SetHoleTable { index: 0, table: None }],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(saved["sheets"][0]["metadata"].get(HOLE_TABLE_KEY).is_none());
        assert!(saved["sheets"][0]["metadata"].get(HOLE_TABLE_ORIGIN_KEY).is_none());

        // Validation rejects empty keys, non-finite values and invalid datum anchors.
        for edit in [
            DrawingEdit::MoveHoleCallout { index: 0, key: "  ".into(), placement: [1.0, 2.0] },
            DrawingEdit::MoveHoleCallout { index: 0, key: key_a.clone(), placement: [f64::NAN, 2.0] },
            DrawingEdit::MoveHoleTable { index: 0, origin: Some([f64::INFINITY, 1.0]) },
        ] {
            let result =
                run_drawing(&DrawingCommand { path: path.clone(), edits: vec![edit], save: false, pdf: None, monochrome: None, thin_lines: None });
            assert!(result.is_err());
        }
        let bad_config: HoleTableConfig = serde_json::from_value(json!({"view": "flat", "datum": {"id": "not-a-topoid", "kind": "center"}})).unwrap();
        let result = run_drawing(&DrawingCommand {
            path,
            edits: vec![DrawingEdit::SetHoleTable { index: 0, table: Some(bad_config) }],
            save: false,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        });
        assert!(result.is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drawing_command_mutes_and_clears_normcontrol_issues() {
        let dir = project_dir("normcontrol-mute");
        let path = dir.join("drawings/mute.drawing.json");
        fs::write(&path, drawing_text()).unwrap();
        let result = run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![DrawingEdit::MuteNormcontrolIssue { index: 0, key: "duplicate_dimension:0:1".into(), muted: true }],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        assert_eq!(result["sheets"][0]["metadata"]["drawing.muted_normcontrol_issues"], json!(["duplicate_dimension:0:1"]));
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["sheets"][0]["metadata"]["drawing.muted_normcontrol_issues"], json!(["duplicate_dimension:0:1"]));
        run_drawing(&DrawingCommand {
            path: path.clone(),
            edits: vec![DrawingEdit::ClearMutedNormcontrolIssues { index: 0 }],
            save: true,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(saved["sheets"][0]["metadata"].get("drawing.muted_normcontrol_issues").is_none());
        let error = run_drawing(&DrawingCommand {
            path,
            edits: vec![DrawingEdit::MuteNormcontrolIssue { index: 0, key: "   ".into(), muted: true }],
            save: false,
            pdf: None,
            monochrome: None,
            thin_lines: None,
        })
        .unwrap_err();
        assert!(error.contains("empty"), "{error}");
        fs::remove_dir_all(dir).unwrap();
    }
}
