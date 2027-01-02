use super::*;
use mcadr_drawing::sheet::{CellTemplate, TableTemplate, validate_table};
use serde::{Deserialize, Serialize};

pub const TABLE_KEY: &str = "drawing.linked_table";
pub const OVERALL_ROUGHNESS_KEY: &str = "drawing.overall_roughness";
pub const HOLE_ROUGHNESS_KEY: &str = "drawing.hole_roughness";
pub const BEND_TABLE_KEY: &str = "drawing.bend_table";
pub const BEND_TABLE_ORIGIN_KEY: &str = "drawing.bend_table_origin";
pub const BEND_CALLOUTS_KEY: &str = "drawing.bend_callouts";
pub const BEND_LS_CALLOUT_KEY: &str = "bend-ls";
pub const HOLE_TABLE_KEY: &str = "drawing.hole_table";
pub const HOLE_TABLE_ORIGIN_KEY: &str = "drawing.hole_table_origin";
pub const HOLE_CALLOUTS_KEY: &str = "drawing.hole_callouts";
pub const GENERAL_TOLERANCE_KEY: &str = "drawing.general_tolerance";
pub const TOLERANCE_TABLE_KEY: &str = "drawing.tolerance_table";
pub const TOLERANCE_TABLE_ORIGIN_KEY: &str = "drawing.tolerance_table_origin";
pub const TOLERANCE_ZONE_BOUNDARIES_KEY: &str = "drawing.tolerance_zone_boundaries";
pub const TOLERANCE_NOTES_KEY: &str = "drawing.tolerance_notes";

/// Manual overrides for one callout (bend order, hole callout or the `ЛС (N)` summary).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CalloutOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub hidden: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Backwards-compatible name for bend callout overrides.
pub type BendCalloutOverride = CalloutOverride;

impl CalloutOverride {
    fn normalized(mut self) -> Self {
        self.note = self.note.map(|note| note.trim().to_owned()).filter(|note| !note.is_empty());
        self
    }

    fn is_default(&self) -> bool {
        self.placement.is_none() && !self.hidden && self.note.is_none()
    }
}

fn valid_callout_override(value: &CalloutOverride) -> bool {
    value.placement.is_none_or(|placement| placement.iter().all(|v| v.is_finite()))
}

/// Tolerant reader for a callout override metadata map (`drawing.bend_callouts` or
/// `drawing.hole_callouts`). Invalid records and empty keys are skipped.
pub fn parse_callout_overrides(value: Option<&serde_json::Value>) -> BTreeMap<String, CalloutOverride> {
    let mut out = BTreeMap::new();
    let Some(entries) = value.and_then(serde_json::Value::as_object) else {
        return out;
    };
    for (key, entry) in entries {
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let Ok(parsed) = serde_json::from_value::<CalloutOverride>(entry.clone()) else {
            continue;
        };
        let parsed = parsed.normalized();
        if valid_callout_override(&parsed) && !parsed.is_default() {
            out.insert(key.to_owned(), parsed);
        }
    }
    out
}

/// Serializes callout overrides for sheet metadata; `None` when empty.
pub fn callout_overrides_value(map: &BTreeMap<String, CalloutOverride>) -> Option<serde_json::Value> {
    let mut object = serde_json::Map::new();
    for (key, entry) in map {
        let entry = entry.clone().normalized();
        if key.trim().is_empty() || !valid_callout_override(&entry) || entry.is_default() {
            continue;
        }
        if let Ok(value) = serde_json::to_value(&entry) {
            object.insert(key.clone(), value);
        }
    }
    (!object.is_empty()).then_some(serde_json::Value::Object(object))
}

/// Tolerant reader for the `drawing.bend_callouts` sheet metadata map.
pub fn parse_bend_callout_overrides(value: Option<&serde_json::Value>) -> BTreeMap<String, BendCalloutOverride> {
    parse_callout_overrides(value)
}

/// Serializes overrides for the `drawing.bend_callouts` sheet metadata; `None` when empty.
pub fn bend_callout_overrides_value(map: &BTreeMap<String, BendCalloutOverride>) -> Option<serde_json::Value> {
    callout_overrides_value(map)
}

/// Stable callout key of one hole circle.
pub fn hole_callout_key(id: &TopoId) -> String {
    format!("hole-{id:?}")
}

/// Coordinate or summary hole table configuration stored in sheet metadata.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HoleTableConfig {
    pub view: DimensionView,
    pub mode: Option<mcadr_drawing::sheet::HoleTableMode>,
    pub marker: Option<mcadr_drawing::sheet::HoleSummaryMarker>,
    pub sort_order: Option<mcadr_drawing::sheet::HoleTableSortOrder>,
    /// Coordinate origin; `None` uses the lower-left corner of the view outline.
    pub datum: Option<Anchor>,
}

impl Default for HoleTableConfig {
    fn default() -> Self {
        Self { view: DimensionView::Flat, mode: None, marker: None, sort_order: None, datum: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TableSource {
    Parameters,
    Bends,
    Holes,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkedTable {
    pub template: TableTemplate,
    pub source: TableSource,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, BTreeMap<usize, String>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableRow {
    pub key: String,
    pub values: Vec<String>,
    pub fields: BTreeMap<String, String>,
}

#[derive(Clone, Copy)]
pub(super) struct ExternalFlat<'a> {
    pub graph: &'a Graph,
    pub evaluation: &'a Evaluation,
    pub output: mcadr_graph::NodeIx,
    pub flat: &'a mcadr_ops::Flat,
    pub doc: Option<&'a crate::levels::Doc>,
    pub level: Option<&'a str>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct BendTableContext<'a> {
    pub doc: Option<&'a crate::levels::Doc>,
    pub active: Option<&'a str>,
    pub project: Option<&'a Path>,
    pub doc_props: Option<&'a BTreeMap<String, String>>,
    pub bending_config: Option<&'a mcadr_bends::PartBendingConfig>,
    pub external_flat: Option<ExternalFlat<'a>>,
    /// Angle convention of the sheet standard for bend table rows.
    pub bend_angle_mode: mcadr_bends::BendTableAngleMode,
}

impl TableSource {
    pub(super) fn rows(
        self,
        graph: &Graph,
        evaluation: &Evaluation,
        values: &BTreeMap<String, Result<f64, ExprError>>,
    ) -> Result<Vec<TableRow>, String> {
        let lookup = |name: &str| values.get(name).cloned().unwrap_or_else(|| Err(ExprError::Unknown(name.into())));
        if self == Self::Parameters {
            return values
                .iter()
                .map(|(name, value)| {
                    Ok(TableRow {
                        key: name.clone(),
                        values: vec![name.clone(), value.as_ref().map_err(|e| e.to_string())?.to_string()],
                        fields: BTreeMap::new(),
                    })
                })
                .collect();
        }
        let mut rows = Vec::new();
        for (ix, node) in graph.nodes().iter().enumerate() {
            let label = || node.title.as_ref().unwrap_or(&node.name).clone();
            match (self, &node.op) {
                (Self::Bends, Op::Bend { angle, radius, .. } | Op::Flange { angle, radius, .. }) => {
                    if node.enabled.resolve(&lookup).map_err(|e| e.to_string())? == 0.0 {
                        continue;
                    }
                    evaluation.results[ix].as_ref().map_err(|e| e.to_string())?;
                    let angle = angle.resolve(&lookup).map_err(|e| e.to_string())?;
                    let radius = radius.as_ref().map(|r| r.resolve(&lookup)).transpose().map_err(|e| e.to_string())?;
                    rows.push(TableRow {
                        key: node.name.clone(),
                        values: vec![label(), angle.to_string(), radius.map(|r| r.to_string()).unwrap_or_default()],
                        fields: BTreeMap::new(),
                    });
                }
                (Self::Holes, Op::Extrude { mode: mcadr_ops::Mode::Cut, .. }) => {
                    if node.enabled.resolve(&lookup).map_err(|e| e.to_string())? == 0.0 {
                        continue;
                    }
                    evaluation.results[ix].as_ref().map_err(|e| e.to_string())?;
                    let Some(&sketch) = node.inputs.get(1) else { continue };
                    let Feature::Sketch(placed) = evaluation.results[sketch as usize].as_ref().map_err(|e| e.to_string())?.as_ref() else { continue };
                    for (name, circle) in &placed.circles {
                        if circle.construction {
                            continue;
                        }
                        let center = placed.solved.points.get(&circle.center).ok_or_else(|| format!("Missing center of {name}"))?;
                        let diameter = circle.diameter.resolve(&lookup).map_err(|e| e.to_string())?;
                        rows.push(TableRow {
                            key: serde_json::json!([node.name, name]).to_string(),
                            values: vec![label(), name.clone(), diameter.to_string(), center.x.to_string(), center.y.to_string()],
                            fields: BTreeMap::new(),
                        });
                    }
                }
                _ => {}
            }
        }
        Ok(rows)
    }

    pub(super) fn rows_with_context(
        self,
        graph: &Graph,
        evaluation: &Evaluation,
        values: &BTreeMap<String, Result<f64, ExprError>>,
        ctx: &BendTableContext<'_>,
    ) -> Result<Vec<TableRow>, String> {
        if self != Self::Bends {
            return self.rows(graph, evaluation, values);
        }
        let default_config = mcadr_bends::PartBendingConfig::default();
        let default_props = BTreeMap::new();
        let config = ctx.bending_config.unwrap_or(&default_config);
        let doc_props = ctx.doc_props.unwrap_or(&default_props);
        let default_settings = crate::levels::FlatSettings::default();

        // 1. Prefer an explicitly linked external flat (standalone drawing sheet referencing a model).
        if let Some(ext) = ctx.external_flat {
            let fname = &ext.graph.nodes()[ext.output as usize].name;
            let settings = ext.doc.and_then(|d| d.flats.get(fname)).unwrap_or(&default_settings);
            let resolved = crate::session::resolve_flat_bends(
                ext.doc,
                ext.level,
                ctx.project,
                ext.graph,
                ext.evaluation,
                Some(ext.output),
                ext.flat,
                settings,
                config,
                doc_props,
            );
            let collapsed = mcadr_bends::collapse_step_bend_rows(&resolved.bends, &resolved.step_sequences);
            return Ok(bend_rows_from_resolved_with_angle_mode(&collapsed, ctx.bend_angle_mode));
        }

        // 2. Otherwise check for an enabled `Op::Unfold` feature in the model graph.
        let lookup = |name: &str| values.get(name).cloned().unwrap_or_else(|| Err(ExprError::Unknown(name.into())));
        for (ix, node) in graph.nodes().iter().enumerate() {
            if matches!(node.op, Op::Unfold { .. })
                && node.enabled.resolve(&lookup).unwrap_or(0.0) != 0.0
                && let Some(Ok(val)) = evaluation.results.get(ix)
                && let Feature::Flat(flat) = val.as_ref()
            {
                let settings = ctx.doc.and_then(|d| d.flats.get(&node.name)).unwrap_or(&default_settings);
                let resolved = crate::session::resolve_flat_bends(
                    ctx.doc,
                    ctx.active,
                    ctx.project,
                    graph,
                    evaluation,
                    Some(ix as mcadr_graph::NodeIx),
                    flat,
                    settings,
                    config,
                    doc_props,
                );
                let collapsed = mcadr_bends::collapse_step_bend_rows(&resolved.bends, &resolved.step_sequences);
                return Ok(bend_rows_from_resolved_with_angle_mode(&collapsed, ctx.bend_angle_mode));
            }
        }

        // 3. Otherwise try unfolding a sheet/plate/loft/rolled final body in the model graph.
        for ix in evaluation.finals(graph).into_iter().rev() {
            let node = &graph.nodes()[ix as usize];
            if !crate::levels::body_chain(graph, ix)
                .any(|n| matches!(graph.nodes()[n as usize].op, Op::Sheet { .. } | Op::Plate { .. } | Op::Loft { .. } | Op::Rolled { .. }))
            {
                continue;
            }
            let flat_opt = if let Some(doc) = ctx.doc {
                crate::session::flat_of_in_graph(doc, ctx.active, ctx.project, graph, evaluation, ix, None).ok()
            } else {
                evaluation
                    .results
                    .get(ix as usize)
                    .and_then(|r| r.as_ref().ok())
                    .and_then(|v| v.body())
                    .and_then(|body| mcadr_ops::unfold_side(body, false, 0.5).ok().map(Arc::new))
            };
            if let Some(flat) = flat_opt {
                let settings = ctx.doc.and_then(|d| d.flats.get(&node.name)).unwrap_or(&default_settings);
                let resolved = crate::session::resolve_flat_bends(
                    ctx.doc,
                    ctx.active,
                    ctx.project,
                    graph,
                    evaluation,
                    Some(ix),
                    &flat,
                    settings,
                    config,
                    doc_props,
                );
                if !resolved.bends.is_empty() {
                    let collapsed = mcadr_bends::collapse_step_bend_rows(&resolved.bends, &resolved.step_sequences);
                    return Ok(bend_rows_from_resolved_with_angle_mode(&collapsed, ctx.bend_angle_mode));
                }
            }
        }

        // 4. Graceful fallback to graph `Op::Bend`/`Op::Flange` iteration when no flat can be unfolded.
        self.rows(graph, evaluation, values)
    }
}

/// Converts resolved bends into linked table rows with semantic field placeholders.
pub fn bend_rows_from_resolved(resolved: &[mcadr_bends::ResolvedBend]) -> Vec<TableRow> {
    bend_rows_from_resolved_with_angle_mode(resolved, mcadr_bends::BendTableAngleMode::InnerAngle)
}

/// Converts resolved bends into linked table rows, formatting `"angle"` according to `mode`.
pub fn bend_rows_from_resolved_with_angle_mode(resolved: &[mcadr_bends::ResolvedBend], mode: mcadr_bends::BendTableAngleMode) -> Vec<TableRow> {
    resolved
        .iter()
        .map(|b| {
            let key = mcadr_bends::bend_group_key(&b.faces, b.order);
            let values = b.macros_row_values_with_angle_mode(mode);
            let fields = b.table_fields_with_angle_mode(mode);
            TableRow { key, values, fields }
        })
        .collect()
}

/// Converts a configurable [`mcadr_bends::BendTableTemplate`] into a drawing [`TableTemplate`]
/// scaled to `target_width_mm`, with 6 mm header/data rows and merged header spans.
pub fn bend_table_to_drawing_template(tpl: &mcadr_bends::BendTableTemplate, target_width_mm: f64) -> TableTemplate {
    let columns_mm = tpl.scaled_widths_mm(target_width_mm);
    let header_rows = tpl.header_row_count();
    let rows_mm = vec![6.0; header_rows + 1];
    let col_count = columns_mm.len();
    let make_cell = |row: usize, col: usize, text: String| CellTemplate {
        text,
        height_mm: Some(2.5),
        slant: Some(mcadr_drawing::font::Slant::Slanted),
        align: Align::Center,
        ..CellTemplate::empty(row, col)
    };
    let mut cells = Vec::with_capacity((header_rows + 1) * col_count);
    for (c, col) in tpl.columns.iter().enumerate() {
        for r in 0..header_rows {
            let text = col.headers.get(r).or_else(|| col.headers.last()).cloned().unwrap_or_default();
            cells.push(make_cell(r, c, text));
        }
        cells.push(make_cell(header_rows, c, format!("{{{}}}", col.field)));
    }
    let mut table = TableTemplate {
        columns_mm,
        rows_mm,
        header_rows,
        auto_merge: tpl.auto_merge,
        thin_h: vec![mcadr_drawing::sheet::ThinHorizontal { row: header_rows + 1, col_start: 0, col_end: col_count }],
        thin_v: Vec::new(),
        cells,
    };
    table.merge_adjacent_cells();
    table
}

impl LinkedTable {
    pub(super) fn fill(&self, rows: &[TableRow]) -> Result<TableTemplate, String> {
        let t = &self.template;
        validate_table("linked", t).map_err(|e| e.to_string())?;
        let h = t.header_rows;
        let cols = t.columns_mm.len();
        let height = *t.rows_mm.get(h).ok_or("Missing data row below table header")?;
        if t.cells.iter().any(|c| if c.row < h { c.row + c.row_span > h } else { c.row == h && (c.row_span != 1 || c.col_span != 1) }) {
            return Err("Linked table needs unmerged data cells below the header".into());
        }
        if self.overrides.values().any(|row| row.keys().any(|&col| col >= cols)) {
            return Err("Override outside table columns".into());
        }
        let mut filled = t.clone();
        filled.rows_mm.truncate(h);
        filled.cells.retain(|c| c.row < h);
        filled.thin_h.retain(|r| r.row <= h);
        filled.thin_v.retain(|r| r.row_start <= h);
        let count = rows.len().max(1);
        for rule in &mut filled.thin_v {
            if rule.row_end > h {
                rule.row_end = h + count
            }
        }
        let mut cells: Vec<_> = (0..cols).map(|col| CellTemplate::empty(h, col)).collect();
        let mut templates_text: Vec<String> = vec![String::new(); cols];
        for cell in t.cells.iter().filter(|c| c.row == h) {
            templates_text[cell.col] = cell.text.clone();
            cells[cell.col] = cell.clone();
            cells[cell.col].rich = None;
            cells[cell.col].text.clear();
        }
        filled.cells.reserve(count * cols);
        for i in 0..count {
            filled.rows_mm.push(height);
            let row = rows.get(i);
            let edits = row.and_then(|r| self.overrides.get(&r.key));
            for mut cell in cells.iter().cloned() {
                let tpl = &templates_text[cell.col];
                cell.row = h + i;
                cell.text = if let Some(override_text) = edits.and_then(|m| m.get(&cell.col)) {
                    override_text.clone()
                } else if let Some(r) = row {
                    if !r.fields.is_empty() && tpl.contains('{') && tpl.contains('}') {
                        substitute_placeholders(tpl, &r.fields)
                    } else {
                        r.values.get(cell.col).cloned().unwrap_or_default()
                    }
                } else {
                    String::new()
                };
                filled.cells.push(cell);
            }
            for rule in t.thin_h.iter().filter(|r| r.row == h + 1) {
                filled.thin_h.push(mcadr_drawing::sheet::ThinHorizontal { row: h + i + 1, ..*rule });
            }
        }
        if filled.auto_merge {
            filled.merge_adjacent_cells();
        }
        Ok(filled)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use mcadr_graph::Evaluator;
    use serde_json::json;

    #[test]
    fn linked_data_uses_evaluated_features() {
        for (model, source, expected) in [
            (include_str!("../../../../tests/models/bend.json"), TableSource::Bends, "bend1"),
            (include_str!("../../../../tests/models/projected_hole.json"), TableSource::Holes, "drilled"),
        ] {
            let graph = crate::parse(model).unwrap();
            let evaluation = Evaluator::default().evaluate(&graph);
            let rows = source.rows(&graph, &evaluation, &parameter_values(graph.parameters())).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].values[0], expected);
            if source == TableSource::Holes {
                assert_eq!(rows[0].values[1], "hole");
            }
        }
    }

    #[test]
    fn linked_pages_follow_the_accepted_pagination_and_continuation_form() {
        let mut standard = load_standard("ESKD", None).unwrap();
        let parent = json!(standard);
        standard.name = "Company".into();
        standard.table_pagination.max_height_mm = Some(24.0);
        standard.table_pagination.max_body_rows = Some(2);
        standard.table_pagination.repeat_header = false;
        standard.table_pagination.continuation_title_block = "form2".into();
        let company = edited_standard(&parent, standard).unwrap();
        let dir = std::env::temp_dir().join(format!("mcadr-pagination-{}", std::process::id()));
        library::save_drawing_settings(&company, None, Some(&dir)).unwrap();
        let snapshot = load_standard("Company", Some(&dir)).unwrap();
        std::fs::remove_dir_all(dir).unwrap();

        let parameters: BTreeMap<_, _> = (0..5).map(|i| (format!("p{i}"), i)).collect();
        let table: Value = serde_json::from_str(include_str!("../../../../library/table/parameters.json")).unwrap();
        let model = json!({"format":"mcadr/1","parameters":parameters,"features":[{
            "name":"data","op":"drawing_sheet","standard":"Company","format":"A4","title_block":"form2a",
            "metadata":{(STANDARD_KEY):snapshot,(TABLE_KEY):{"source":"parameters","template":table["table"]}}
        }]});
        let graph = crate::parse(&model.to_string()).unwrap();
        let evaluation = Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let pages = layout_graph_sheets(&graph, &evaluation, None, &BTreeMap::new(), &fonts).unwrap();
        // A 12 mm header leaves room for one 8 mm row, then the row limit wins.
        assert_eq!(pages.len(), 3);
        for (i, expected) in [vec!["p0"], vec!["p1", "p2"], vec!["p3", "p4"]].into_iter().enumerate() {
            let texts = &pages[i].sheet.texts;
            assert_eq!(texts.iter().any(|t| t.text == "Параметр"), i == 0);
            assert_eq!(texts.iter().any(|t| t.text == "Разраб."), i != 0);
            let rows: Vec<_> = texts.iter().map(|t| t.text.as_str()).filter(|s| s.starts_with('p')).collect();
            assert_eq!(rows, expected);
        }
    }

    #[test]
    fn linked_pages_rebuild_save_reopen_and_export() {
        let dir = std::env::temp_dir().join(format!("mcadr-linked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("model.json");
        let pdf = dir.join("table.pdf");
        let parameters: BTreeMap<_, _> = (0..60).map(|i| (format!("p{i:02}"), i)).collect();
        let model = json!({"format":"mcadr/1","parameters":parameters,"features":[
            {"name":"data","op":"drawing_sheet","standard":"ESKD","format":"A4","title_block":"form1"},
            {"name":"last","op":"drawing_sheet","standard":"ESKD","format":"A4","properties":{"title":"Крышка"},
             "metadata":{(TECHNICAL_REQUIREMENTS_KEY):["{title} ±0,2","Ø10"]}}
        ]});
        std::fs::write(&path, model.to_string()).unwrap();
        let template: Value = serde_json::from_str(include_str!("../../../../library/table/parameters.json")).unwrap();
        let mut session = crate::Session::default();
        session.execute("open", &json!({"path":path})).unwrap();
        let mut command = json!({"sheet":"data","table":{"source":"parameters","template":template["table"],"overrides":{"p24":{"1":"ручное"}}}});
        session.execute("set_sheet_table", &command).unwrap();
        for (name, value) in [("p24", 777), ("p25", 888), ("a", 999)] {
            session.execute("set_parameter", &json!({"name":name,"value":value})).unwrap();
        }
        session.execute("save", &json!({})).unwrap();
        let mut session = crate::Session::default();
        session.execute("open", &json!({"path":path})).unwrap();
        let (pages, _) = session.drawing_pages().unwrap();
        let (last, tables) = pages.split_last().unwrap();
        assert!(tables.len() >= 3);
        assert!(last.sheet.texts.iter().any(|t| t.text == "1 Крышка ±0,2"));
        assert!(tables.iter().all(|p| p.sheet.texts.iter().any(|t| t.text == "Параметр")));
        assert!(tables[0].sheet.texts.iter().any(|t| t.text == pages.len().to_string()));
        let text: Vec<_> = tables.iter().flat_map(|p| p.sheet.texts.iter().map(|t| t.text.as_str())).collect();
        assert!(text.windows(2).any(|w| w == ["p24", "ручное"]));
        assert!(text.windows(2).any(|w| w == ["p25", "888"]));
        assert_eq!(session.execute("export_pdf", &json!({"path":pdf})).unwrap()["pages"], pages.len());
        command["table"]["template"]["columns_mm"][0] = json!(999);
        assert!(session.execute("set_sheet_table", &command).is_err());
        assert_eq!(session.drawing_pages().unwrap().0.len(), pages.len());
        session.execute("set_sheet_table", &json!({"sheet":"data","table":null})).unwrap();
        assert_eq!(session.drawing_pages().unwrap().0.len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn sample_bending_config() -> mcadr_bends::PartBendingConfig {
        use mcadr_bends::{BendRule, BendRuleCondition, DieTool, Equipment, PartBendingConfig, PunchTool};
        PartBendingConfig {
            equipment: vec![Equipment {
                code: "H-12".into(),
                name: "Hammer H-12".into(),
                max_length_mm: Some(2000.0),
                min_thickness_mm: Some(0.5),
                max_thickness_mm: Some(6.0),
                allowed_kinds: Vec::new(),
                allowed_materials: Vec::new(),
            }],
            dies: vec![DieTool { code: "D12".into(), angle_deg: 88.0, radius_mm: 1.5, b_mm: 12.0 }],
            punches: vec![PunchTool { code: "P1".into(), angle_deg: 88.0, radius_mm: 1.0, length_mm: 200.0 }],
            rules: vec![BendRule {
                name: "default_press".into(),
                condition: BendRuleCondition { min_angle_deg: Some(0.0), max_angle_deg: Some(179.0), ..Default::default() },
                equipment: "H-12".into(),
                die: Some("D12".into()),
                punch: Some("P1".into()),
                length_mm: None,
                note: None,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn bend_table_macros_template_merges_overrides_and_exports_pdf() {
        let dir = std::env::temp_dir().join(format!("mcadr-bend-table-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sheet_v_tabs.json");
        let pdf = dir.join("bends.pdf");

        let mut model: Value = serde_json::from_str(include_str!("../../../../tests/models/sheet_v_tabs.json")).unwrap();
        model["features"].as_array_mut().unwrap().push(json!({
            "name": "bend_sheet",
            "op": "drawing_sheet",
            "standard": "ESKD",
            "format": "A4",
            "orientation": "landscape",
            "metadata": {
                (TABLE_KEY): {
                    "source": "bends",
                    "template": mcadr_drawing::sheet::default_bend_table_template()
                }
            }
        }));
        std::fs::write(&path, model.to_string()).unwrap();

        let mut session = crate::Session::default();
        session.execute("open", &json!({"path": path})).unwrap();
        session.set_bending_config(sample_bending_config());

        // Inspect flats report to get face key of bend 1 and verify enriched fields.
        let report = session.execute("flats", &json!({})).unwrap();
        let flat_entry = report["flats"].as_array().unwrap().iter().find(|f| f["feature"] == "blank").unwrap();
        let bends = flat_entry["bends"].as_array().unwrap();
        assert_eq!(bends.len(), 3);
        assert_eq!(bends[0]["equipment"], json!("H-12"));
        assert_eq!(bends[0]["die"]["code"], json!("D12"));
        assert_eq!(bends[0]["punch"]["code"], json!("P1"));
        assert_eq!(bends[0]["tool_length_mm"], json!(200.0));
        assert!(bends[0]["note"].is_null());
        assert_eq!(bends[0]["matched_rule"], json!("default_press"));

        // Override bend 1's note and equipment via `set_flat` (`bend_overrides`).
        let first_face = bends[0]["faces"][0].as_str().unwrap().to_string();
        let updated = session
            .execute(
                "set_flat",
                &json!({
                    "feature": "blank",
                    "bend_overrides": {
                        (first_face): {
                            "note": "спецгиб",
                            "equipment": "P-9"
                        }
                    }
                }),
            )
            .unwrap();
        let updated_bends = updated["flats"].as_array().unwrap().iter().find(|f| f["feature"] == "blank").unwrap()["bends"].as_array().unwrap();
        assert_eq!(updated_bends[0]["equipment"], json!("P-9"));
        assert_eq!(updated_bends[0]["note"], json!("спецгиб"));

        // Save and reopen to verify `bend_overrides` persistence.
        session.execute("save", &json!({})).unwrap();
        let mut reopened = crate::Session::default();
        reopened.execute("open", &json!({"path": path})).unwrap();
        reopened.set_bending_config(sample_bending_config());

        let (pages, _) = reopened.drawing_pages().unwrap();
        assert_eq!(pages.len(), 1);
        let page = &pages[0];
        let texts: Vec<&str> = page.sheet.texts.iter().map(|t| t.text.as_str()).collect();
        for header in ["№ сгиба", "Направление", "Код оборудования", "Матрица", "Пуансон", "Примеч."]
        {
            assert!(texts.contains(&header), "missing header `{header}` in {texts:?}");
        }
        assert!(texts.contains(&"P-9"), "expected override equipment in {texts:?}");
        assert!(texts.contains(&"спецгиб"), "expected override note in {texts:?}");
        assert!(texts.contains(&"H-12"), "expected rule equipment in {texts:?}");
        assert!(texts.iter().any(|t| t.starts_with("Упор=") && t.ends_with(" мм")), "expected auto backgauge note in {texts:?}");
        assert_eq!(page.table_rows.len(), 3);
        assert!(page.linked_table.as_ref().unwrap().template.auto_merge);
        // `auto_merge` must merge repeated identical cells (e.g. `H-12`, `D12` attributes, `-`) across rows 2 & 3.
        let filled = page.linked_table.as_ref().unwrap().fill(&page.table_rows).unwrap();
        let body_merges = filled.cells.iter().filter(|c| c.row >= filled.header_rows && (c.row_span > 1 || c.col_span > 1)).count();
        assert!(body_merges > 0, "expected auto_merge to merge adjacent identical body cells");

        // Export PDF and confirm valid output.
        let exported = reopened.execute("export_pdf", &json!({"path": pdf})).unwrap();
        assert_eq!(exported["pages"], 1);
        let bytes = std::fs::read(&pdf).unwrap();
        assert!(bytes.starts_with(b"%PDF"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bend_table_custom_reordered_template_uses_semantic_fields() {
        let mut model: Value = serde_json::from_str(include_str!("../../../../tests/models/sheet_v_tabs.json")).unwrap();
        let make_cell = |row: usize, col: usize, text: &str| {
            json!({
                "row": row, "col": col, "row_span": 1, "col_span": 1,
                "text": text, "align": "center", "height_mm": 2.5
            })
        };
        let custom_template = json!({
            "columns_mm": [20.0, 30.0, 20.0, 40.0],
            "rows_mm": [6.0, 6.0],
            "header_rows": 1,
            "auto_merge": false,
            "thin_h": [{"row": 2, "col_start": 0, "col_end": 4}],
            "cells": [
                make_cell(0, 0, "№"),
                make_cell(0, 1, "Станок"),
                make_cell(0, 2, "Угол"),
                make_cell(0, 3, "Примечание"),
                make_cell(1, 0, "{order}"),
                make_cell(1, 1, "{equipment}"),
                make_cell(1, 2, "{angle}"),
                make_cell(1, 3, "{note}")
            ]
        });
        model["features"].as_array_mut().unwrap().push(json!({
            "name": "custom_bends",
            "op": "drawing_sheet",
            "standard": "ESKD",
            "format": "A4",
            "metadata": {
                (TABLE_KEY): {
                    "source": "bends",
                    "template": custom_template
                }
            }
        }));
        let graph = crate::parse(&model.to_string()).unwrap();
        let eval = Evaluator::default().evaluate(&graph);
        let fonts = FontStore::load_dirs(&[Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts")]).unwrap();
        let cfg = sample_bending_config();
        let pages = layout_graph_sheets_with_bending(&graph, &eval, None, &BTreeMap::new(), &fonts, &cfg, None).unwrap();
        assert_eq!(pages.len(), 1);
        let texts: Vec<&str> = pages[0].sheet.texts.iter().map(|t| t.text.as_str()).collect();
        for header in ["№", "Станок", "Угол", "Примечание"] {
            assert!(texts.contains(&header), "missing custom header `{header}` in {texts:?}");
        }
        assert!(texts.contains(&"H-12"), "expected equipment from semantic field in {texts:?}");
        assert!(texts.iter().any(|t| t.starts_with("Упор=") && t.ends_with(" мм")), "expected auto backgauge note in {texts:?}");
        let linked = pages[0].linked_table.as_ref().unwrap();
        let filled = linked.fill(&pages[0].table_rows).unwrap();
        // Verify exact custom column order on body row 1 (`row == 1`).
        let row1: Vec<&str> = (0..4).map(|c| filled.cells.iter().find(|cell| cell.row == 1 && cell.col == c).unwrap().text.as_str()).collect();
        assert_eq!(row1[0], "1");
        assert_eq!(row1[1], "H-12");
        assert!(row1[3].starts_with("Упор=") && row1[3].ends_with(" мм"), "unexpected note: {}", row1[3]);
        // No merged cells since `auto_merge: false`.
        assert!(filled.cells.iter().all(|c| c.row_span == 1 && c.col_span == 1));
    }

    #[test]
    fn bend_table_part_rules_and_metadata_override_priority() {
        let mut model: Value = serde_json::from_str(include_str!("../../../../tests/models/sheet_v_tabs.json")).unwrap();
        // Feature-level `bend.note` on the flange node acts as base metadata override.
        if let Some(node) = model["features"].as_array_mut().unwrap().iter_mut().find(|f| f["op"] == "flange" || f["op"] == "bend") {
            node["metadata"] = json!({"bend.note": "from_feature_meta"});
        }
        let dir = std::env::temp_dir().join(format!("mcadr-bend-prio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("model.json");
        std::fs::write(&path, model.to_string()).unwrap();

        let mut session = crate::Session::default();
        session.execute("open", &json!({"path": path})).unwrap();
        session.set_bending_config(sample_bending_config());

        // Set a part-level rule that overrides the catalog rule's equipment and note.
        let part_rule = json!([{
            "name": "part_override_rule",
            "equipment": "H-12",
            "note": "from_part_rule"
        }]);
        let r = session.execute("set_flat", &json!({"feature": "blank", "rules": part_rule})).unwrap();
        let bends = r["flats"].as_array().unwrap().iter().find(|f| f["feature"] == "blank").unwrap()["bends"].as_array().unwrap();
        assert_eq!(bends[0]["matched_rule"], json!("part_override_rule"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bend_table_rolling_row_merges_seven_columns_while_regular_rows_show_backgauge_note() {
        let mk_id = |i: u64| mcadr_brep::TopoId::derive("test.rolling_table").index(i).finish();
        let die = mcadr_bends::DieTool { code: "D12".into(), angle_deg: 88.0, radius_mm: 1.5, b_mm: 12.0 };
        let punch = mcadr_bends::PunchTool { code: "P1".into(), angle_deg: 88.0, radius_mm: 1.0, length_mm: 200.0 };
        let mk_regular = |order: u32, backgauge_mm: f64| mcadr_bends::ResolvedBend {
            order,
            order_label: None,
            faces: vec![mk_id(u64::from(order))],
            kind: mcadr_bends::BendKind::Bend,
            direction: mcadr_bends::BendDirection::Up,
            angle_deg: 90.0,
            inner_angle_deg: 90.0,
            inner_radius: 1.0,
            bend_length: 200.0,
            equipment: Some("H-12".into()),
            die: Some(die.clone()),
            punch: Some(punch.clone()),
            tool_length_mm: Some(200.0),
            backgauge_mm: Some(backgauge_mm),
            note: None,
            matched_rule: None,
            diagnostics: Vec::new(),
        };
        let rolling = mcadr_bends::ResolvedBend {
            order: 4,
            order_label: None,
            faces: vec![mk_id(4)],
            kind: mcadr_bends::BendKind::Bend,
            direction: mcadr_bends::BendDirection::Up,
            angle_deg: 90.0,
            inner_angle_deg: 90.0,
            inner_radius: 80.4,
            bend_length: 200.0,
            equipment: Some("1".into()),
            die: None,
            punch: None,
            tool_length_mm: None,
            backgauge_mm: Some(184.7),
            note: None,
            matched_rule: None,
            diagnostics: Vec::new(),
        };

        let resolved = vec![mk_regular(1, 48.2), mk_regular(2, 25.0), mk_regular(3, 9.6), rolling];
        let rows = bend_rows_from_resolved(&resolved);
        let tpl = bend_table_to_drawing_template(&mcadr_bends::BendTableTemplate::macros_default(), 185.0);
        let linked = LinkedTable { source: TableSource::Bends, template: tpl, overrides: BTreeMap::new() };
        let filled = linked.fill(&rows).unwrap();
        let h = filled.header_rows;

        // Rows 1..=3 (0-indexed h..h+3): "Примеч." (col 11) must contain "Упор=... мм".
        for (idx, expected) in ["Упор=48,2 мм", "Упор=25 мм", "Упор=9,6 мм"].into_iter().enumerate() {
            let cell = filled.cells.iter().find(|c| c.row == h + idx && c.col == 11).expect("note cell");
            assert_eq!(cell.text, expected, "row {} note mismatch", idx + 1);
        }

        // Row 4 (h + 3): columns 5..=11 (die_angle..=note) must merge horizontally into a single col_span == 7 "-" cell.
        let merged = filled.cells.iter().find(|c| c.row == h + 3 && c.col == 5).expect("merged rolling cell");
        assert_eq!(merged.text, "-");
        assert_eq!(merged.col_span, 7);
        assert_eq!(merged.row_span, 1);
        for c in 6..=11 {
            assert!(!filled.cells.iter().any(|cell| cell.row == h + 3 && cell.col == c), "expected col {c} on row 4 to be merged into col 5");
        }
        // Equipment column (col 4) on row 4 remains "1".
        let eq = filled.cells.iter().find(|c| c.row == h + 3 && c.col == 4).expect("equipment cell");
        assert_eq!(eq.text, "1");
        assert_eq!(eq.col_span, 1);
    }

    #[test]
    fn bend_rows_respect_the_angle_mode() {
        let bend = mcadr_bends::ResolvedBend {
            order: 1,
            order_label: None,
            faces: vec![mcadr_brep::TopoId::derive("test.angle_mode").index(1).finish()],
            kind: mcadr_bends::BendKind::Bend,
            direction: mcadr_bends::BendDirection::Up,
            angle_deg: 60.0,
            inner_angle_deg: 120.0,
            inner_radius: 2.0,
            bend_length: 100.0,
            equipment: None,
            die: None,
            punch: None,
            tool_length_mm: None,
            backgauge_mm: None,
            note: None,
            matched_rule: None,
            diagnostics: Vec::new(),
        };
        for (mode, expected) in [(mcadr_bends::BendTableAngleMode::InnerAngle, "120"), (mcadr_bends::BendTableAngleMode::TurnAngle, "60")] {
            let rows = bend_rows_from_resolved_with_angle_mode(std::slice::from_ref(&bend), mode);
            assert_eq!(rows[0].fields.get("angle").map(String::as_str), Some(expected));
            assert_eq!(rows[0].values.get(2).map(String::as_str), Some(expected));
        }
        let default_rows = bend_rows_from_resolved(std::slice::from_ref(&bend));
        assert_eq!(default_rows[0].fields.get("angle").map(String::as_str), Some("120"));
    }

    #[test]
    fn bend_callout_overrides_parse_and_serialize_tolerantly() {
        let value = json!({
            "bend-a": {"placement": [10.0, 20.0], "hidden": true, "note": "  прим.  "},
            "bend-b": {"note": "   "},
            "bend-c": {"hidden": false},
            "bend-bad": {"placement": "oops"},
            "bend-unknown": {"bogus": 1}
        });
        let parsed = parse_bend_callout_overrides(Some(&value));
        assert_eq!(parsed.len(), 1);
        let entry = &parsed["bend-a"];
        assert_eq!(entry.placement, Some([10.0, 20.0]));
        assert!(entry.hidden);
        assert_eq!(entry.note.as_deref(), Some("прим."));
        let serialized = bend_callout_overrides_value(&parsed).unwrap();
        assert_eq!(serialized, json!({"bend-a": {"placement": [10.0, 20.0], "hidden": true, "note": "прим."}}));
        assert_eq!(parse_bend_callout_overrides(Some(&serialized)), parsed);
        assert!(bend_callout_overrides_value(&BTreeMap::new()).is_none());
        assert!(parse_bend_callout_overrides(None).is_empty());
        let defaults = BTreeMap::from([("bend-x".to_string(), BendCalloutOverride::default())]);
        assert!(bend_callout_overrides_value(&defaults).is_none());
    }
}
