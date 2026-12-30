//! Integration tests for linked-properties table collector, MCP/Session commands,
//! multi-model drawing scope, validation, batch write-back and CSV/TSV export.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use mcadr_model::Session;
use mcadr_model::drawing::{
    DrawingDocument, PropertyOrigin, PropertyRowPatch, PropertyTableBatchUpdate, PropertyTableScope, PropertyValidationIssue,
    apply_property_table_batch, collect_property_table, eskd_default_profile, export_property_table_delimited, load_property_profiles,
};
use serde_json::json;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mcadr_lp_int_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_model(path: &Path, desig: &str, title: &str) {
    let model = json!({
        "format": "mcadr/1",
        "properties": {
            "designation": desig,
            "title": title,
            "material": "Сталь 3"
        },
        "features": [{
            "name": "plate",
            "op": "prism",
            "polygon": [[0.0, 0.0], [80.0, 0.0], [80.0, 40.0], [0.0, 40.0]],
            "z0": 0.0,
            "z1": 3.0
        }]
    });
    fs::write(path, serde_json::to_string_pretty(&model).unwrap()).unwrap();
}

#[test]
fn session_linked_properties_commands_query_and_apply_batch() {
    let dir = temp_dir("session_cmd");
    fs::write(
        dir.join("mcadr-project.json"),
        serde_json::to_string_pretty(&json!({
            "properties": {"org": "ООО «Интеграция»", "roles": {"developer": "Симанов"}},
            "property_profiles": [{
                "name": "Заводской",
                "columns": [
                    {"key": "@file", "header": "Файл", "width_px": 160.0, "read_only": true},
                    {"key": "designation", "header": "Децимальный", "width_px": 150.0}
                ]
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    let part_a = dir.join("part_a.json");
    let part_b = dir.join("part_b.json");
    write_model(&part_a, "АБВГ.001", "Фланец");
    write_model(&part_b, "АБВГ.002", "Крышка");

    // Custom profile loaded alongside built-ins.
    let profiles = load_property_profiles(Some(&dir));
    assert!(profiles.iter().any(|p| p.name == "Заводской"));
    assert!(profiles.len() >= 3);

    // Query folder via Session command.
    let mut session = Session::default();
    let queried = session.execute("query_linked_properties", &json!({"scope": "folder", "path": dir.to_string_lossy()})).unwrap();
    let rows = queried["snapshot"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["cells"]["designation"]["value"], "АБВГ.001");
    assert_eq!(rows[1]["cells"]["designation"]["value"], "АБВГ.002");

    // Apply batch update via Session command.
    let report = session
        .execute(
            "apply_linked_properties",
            &json!({
                "rows": [{
                    "model_path": part_b.to_string_lossy(),
                    "set": {"title": "Крышка усиленная", "litera": "О"}
                }]
            }),
        )
        .unwrap();
    assert_eq!(report["updated_cells"], 2);
    assert_eq!(report["updated_models"].as_array().unwrap().len(), 1);

    // Verify persisted on disk and reflected in re-query.
    let snap = collect_property_table(&PropertyTableScope::Folder(dir.clone()), Some(&dir), &|_| None).unwrap();
    assert_eq!(snap.rows[1].cells["title"].value, "Крышка усиленная");
    assert_eq!(snap.rows[1].cells["litera"].value, "О");
    assert_eq!(snap.rows[1].cells["org"].origin, PropertyOrigin::Project);

    // CSV export with semicolon delimiter escapes properly and preserves deterministic order.
    let csv = export_property_table_delimited(&snap.rows, &eskd_default_profile().columns, ';');
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[1].contains("АБВГ.001;Фланец"));
    assert!(lines[2].contains("АБВГ.002;Крышка усиленная"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn drawing_scope_collects_linked_model_and_preserves_drawing_overrides_on_batch() {
    let dir = temp_dir("drawing_scope");
    let model = dir.join("bracket.json");
    write_model(&model, "КД.100", "Кронштейн");

    let drawing = dir.join("bracket.drawing.json");
    let mut ddoc = DrawingDocument::new_from_model(&drawing, &model).unwrap();
    ddoc.properties_mut().insert("title".into(), "Кронштейн (локально)".into());
    ddoc.save().unwrap();

    let snap = collect_property_table(&PropertyTableScope::Drawing(drawing.clone()), None, &|_| None).unwrap();
    assert_eq!(snap.rows.len(), 1);
    assert_eq!(snap.rows[0].drawing_path.as_deref(), Some(fs::canonicalize(&drawing).unwrap().as_path()));
    assert!(snap.rows[0].has_drawing_overrides);
    assert!(!snap.issues.iter().any(|i| matches!(i, PropertyValidationIssue::MissingDrawing { .. })));

    // Updating model via batch does NOT wipe the drawing's explicit local override.
    let batch = PropertyTableBatchUpdate {
        rows: vec![PropertyRowPatch {
            model_path: model.clone(),
            level: None,
            set: BTreeMap::from([("title".into(), "Кронштейн обновлённый".into())]),
            remove: Vec::new(),
        }],
        ..Default::default()
    };
    apply_property_table_batch(&batch, None).unwrap();

    let reopened = DrawingDocument::open(&drawing).unwrap();
    assert_eq!(reopened.properties().get("title").map(String::as_str), Some("Кронштейн (локально)"));

    let _ = fs::remove_dir_all(&dir);
}
