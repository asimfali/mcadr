//! Integration tests for document metadata, property inheritance cascade, write-back,
//! and per-cell title-block overrides (Stages 1-3 of `status/title-block-editor.md`).
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;

use mcadr_drawing::font::Slant;
use mcadr_drawing::sheet::{Align, TitleCellOverride, title_cell_override_key};
use mcadr_model::drawing::{
    DrawingDocument, DrawingPreview, DrawingSession, PropertyOrigin, PropertyTarget, TitleBlockEdit, write_model_properties, write_project_properties,
};
use mcadr_model::{Session, parse_doc, to_json_doc};
use serde_json::json;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("mcadr_tb_props_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample_model_with_level(path: &std::path::Path) {
    let model = json!({
        "format": "mcadr/1",
        "properties": {
            "designation": "АБВГ.100.001",
            "title": "Кронштейн базовый",
            "material": "Сталь 3"
        },
        "features": [
            {
                "name": "plate",
                "op": "prism",
                "polygon": [[0.0, 0.0], [100.0, 0.0], [100.0, 50.0], [0.0, 50.0]],
                "z0": 0.0,
                "z1": 4.0
            }
        ],
        "levels": {
            "v01": {
                "part": "plate",
                "properties": {
                    "designation": "АБВГ.100.001-01"
                }
            }
        }
    });
    fs::write(path, serde_json::to_string_pretty(&model).unwrap()).unwrap();
}

#[test]
fn doc_and_level_properties_round_trip_and_inherit() {
    let dir = temp_dir("roundtrip");
    let model_path = dir.join("bracket.json");
    sample_model_with_level(&model_path);

    let text = fs::read_to_string(&model_path).unwrap();
    let doc = parse_doc(&text).unwrap();
    assert_eq!(doc.properties.get("designation").map(String::as_str), Some("АБВГ.100.001"));
    assert_eq!(doc.properties.get("title").map(String::as_str), Some("Кронштейн базовый"));

    let root_resolved = doc.resolved_properties(None).unwrap();
    assert_eq!(root_resolved["designation"], "АБВГ.100.001");
    assert_eq!(root_resolved["title"], "Кронштейн базовый");

    let v01_resolved = doc.resolved_properties(Some("v01")).unwrap();
    assert_eq!(v01_resolved["designation"], "АБВГ.100.001-01");
    assert_eq!(v01_resolved["title"], "Кронштейн базовый");

    // Round-trip through canonical JSON preserves properties identically.
    let serialized = to_json_doc(&doc);
    let reparsed = parse_doc(&serialized).unwrap();
    assert_eq!(reparsed.properties, doc.properties);
    assert_eq!(reparsed.levels["v01"].properties, doc.levels["v01"].properties);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn session_document_property_commands_support_undo_and_levels() {
    let mut session = Session::default();
    let res = session
        .execute(
            "edit_document_properties",
            &json!({
                "set": {"designation": "КД.001", "title": "Пластина"}
            }),
        )
        .unwrap();
    assert_eq!(res["properties"]["designation"], "КД.001");
    assert_eq!(res["properties"]["title"], "Пластина");

    let queried = session.execute("query_document_properties", &json!({})).unwrap();
    assert_eq!(queried["properties"]["designation"], "КД.001");

    // Undo reverts the property edit cleanly.
    session.execute("undo", &json!({})).unwrap();
    let after_undo = session.execute("query_document_properties", &json!({})).unwrap();
    assert!(after_undo["properties"].as_object().unwrap().is_empty());
}

#[test]
fn standalone_drawing_inherits_project_model_and_preserves_overrides_and_writeback() {
    let dir = temp_dir("standalone");
    fs::write(
        dir.join("mcadr-project.json"),
        serde_json::to_string_pretty(&json!({
            "properties": {
                "org": "ООО «Тест»",
                "roles": {
                    "developer": "Симанов",
                    "checker": "Иванов"
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let model_path = dir.join("part.json");
    sample_model_with_level(&model_path);

    let drawing_path = dir.join("part.drawing.json");
    let doc = DrawingDocument::new_from_model(&drawing_path, &model_path).unwrap();
    doc.save().unwrap();

    let mut preview = DrawingPreview::default();
    let rendered = preview.render(&doc).unwrap();
    assert_eq!(rendered.pages.len(), 1);
    let page = &rendered.pages[0];

    // Title block geometry, template and linked model source are populated.
    assert!(page.title_block_rect.is_some());
    assert!(page.title_block_template.is_some());
    assert_eq!(page.title_block_model_source.as_ref().and_then(|s| s.path.as_deref()), Some(model_path.as_path()));

    // Cascade: project -> model -> auto sheet.
    assert_eq!(page.title_block_properties["org"].value, "ООО «Тест»");
    assert_eq!(page.title_block_properties["org"].origin, PropertyOrigin::Project);
    assert_eq!(page.title_block_properties["org"].default_target, PropertyTarget::Project);

    assert_eq!(page.title_block_properties["roles.developer"].value, "Симанов");
    assert_eq!(page.title_block_properties["roles.developer"].origin, PropertyOrigin::Project);

    assert_eq!(page.title_block_properties["designation"].value, "АБВГ.100.001");
    assert_eq!(page.title_block_properties["designation"].origin, PropertyOrigin::Model);
    assert_eq!(page.title_block_properties["designation"].default_target, PropertyTarget::Model);

    assert_eq!(page.title_block_properties["title"].value, "Кронштейн базовый");
    assert_eq!(page.title_block_properties["title"].origin, PropertyOrigin::Model);

    assert_eq!(page.title_block_properties["sheet"].value, "1");
    assert_eq!(page.title_block_properties["sheet"].origin, PropertyOrigin::AutoSheet);

    // 1. Write-back into project and linked model, plus local override & cell style override.
    let edit = TitleBlockEdit {
        sheet: page.name.clone(),
        project_set: BTreeMap::from([("roles.developer".into(), "Петров".into())]),
        project_remove: Vec::new(),
        model_set: BTreeMap::from([("designation".into(), "АБВГ.200.002".into())]),
        model_remove: Vec::new(),
        drawing_set: BTreeMap::from([("title".into(), "Кронштейн спец.".into())]),
        drawing_remove: Vec::new(),
        sheet_set: BTreeMap::new(),
        sheet_remove: Vec::new(),
        cell_overrides: BTreeMap::from([
            (
                title_cell_override_key(3, 5),
                TitleCellOverride {
                    height_mm: Some(3.5),
                    bold: Some(true),
                    slant: Some(Slant::Regular),
                    align: Some(Align::Left),
                    ..Default::default()
                },
            ),
            (title_cell_override_key(0, 0), TitleCellOverride { text: Some("1".into()), ..Default::default() }),
        ]),
    };

    write_project_properties(&dir, &edit.project_set, &edit.project_remove).unwrap();
    write_model_properties(&model_path, None, &edit.model_set, &edit.model_remove).unwrap();

    let mut dsession = DrawingSession::open(&drawing_path).unwrap();
    dsession.apply_title_block_edit(&edit).unwrap();
    dsession.doc().save().unwrap();

    let reloaded = DrawingDocument::open(&drawing_path).unwrap();
    let rendered2 = preview.render(&reloaded).unwrap();
    let p2 = &rendered2.pages[0];

    // Project write-back reflected.
    assert_eq!(p2.title_block_properties["roles.developer"].value, "Петров");
    assert_eq!(p2.title_block_properties["roles.developer"].origin, PropertyOrigin::Project);
    // Model write-back reflected.
    assert_eq!(p2.title_block_properties["designation"].value, "АБВГ.200.002");
    assert_eq!(p2.title_block_properties["designation"].origin, PropertyOrigin::Model);
    // Drawing-level override kept over model property, with inherited fallback preserved.
    assert_eq!(p2.title_block_properties["title"].value, "Кронштейн спец.");
    assert_eq!(p2.title_block_properties["title"].origin, PropertyOrigin::Drawing);
    assert_eq!(p2.title_block_properties["title"].inherited, Some(("Кронштейн базовый".into(), PropertyOrigin::Model)));
    // Cell overrides persisted and rendered into sheet texts.
    assert_eq!(p2.title_block_overrides.len(), 2);
    assert!(p2.sheet.texts.iter().any(|t| t.text == "Кронштейн спец."));
    assert!(p2.sheet.texts.iter().any(|t| t.text == "1"));

    // 2. Even if model title changes on disk, explicit drawing override is preserved.
    write_model_properties(&model_path, None, &BTreeMap::from([("title".into(), "Новое имя модели".into())]), &[]).unwrap();
    let rendered3 = preview.render(&reloaded).unwrap();
    let p3 = &rendered3.pages[0];
    assert_eq!(p3.title_block_properties["title"].value, "Кронштейн спец.");
    assert_eq!(p3.title_block_properties["title"].inherited, Some(("Новое имя модели".into(), PropertyOrigin::Model)));

    // 3. Clearing the drawing override restores inheritance from the updated model.
    let reset_edit =
        TitleBlockEdit { sheet: p3.name.clone(), drawing_remove: vec!["title".into()], cell_overrides: BTreeMap::new(), ..Default::default() };
    dsession.apply_title_block_edit(&reset_edit).unwrap();
    let rendered4 = preview.render(dsession.doc()).unwrap();
    let p4 = &rendered4.pages[0];
    assert_eq!(p4.title_block_properties["title"].value, "Новое имя модели");
    assert_eq!(p4.title_block_properties["title"].origin, PropertyOrigin::Model);
    assert!(p4.title_block_overrides.is_empty());

    let _ = fs::remove_dir_all(&dir);
}
