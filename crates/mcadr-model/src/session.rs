//! An editing session and the command registry (ARCHITECTURE §6.1): one table of commands with
//! JSON parameters, used by MCP and any other front end.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mcadr_brep::{Body, Curve, Ix, Surface, TopoId};
use mcadr_graph::{Evaluation, Evaluator, Graph, NodeIx, Op, Value as Feature, ValueRef};
use mcadr_math::expr::{ExprError, Num, parameter_values};
use mcadr_math::{Vec2, Vec3};
use mcadr_ops::{Flat, FlatPiece, PartDef, PatternInstance, Placed, Placement};
use serde_json::{Map, Value, json};

use crate::drawing::dimensions::{DimensionView, DrawingAnnotation};
use crate::levels::Doc;
use crate::workspace;
use crate::{SketchPatch, add_feature, feature_json, library, parse_doc, to_json_doc};

mod extrude;
mod nest;
mod sheet;
mod stamp;
pub use sheet::{sheet_extent, sheet_width};

/// A forming sketch's editable feature and the evaluated context in its component's frame.
pub struct FormingSketch {
    pub id: TopoId,
    pub feature: Value,
    pub params: BTreeMap<String, f64>,
    pub inputs: Vec<(String, ValueRef)>,
    pub sources: Vec<(String, ValueRef)>,
}

/// The model being edited, its cache and its latest evaluation. Every edit re-evaluates; the
/// cache makes that cost proportional to what changed.
pub struct Session {
    /// The graph of the level worked in, evaluated; the model whole is `doc`, kept to it after
    /// every change (D152).
    graph: Graph,
    doc: Doc,
    /// The level worked in; none: the root.
    active: Option<String>,
    evaluator: Evaluator,
    last: Evaluation,
    path: Option<PathBuf>,
    /// The project a model without a file works in.
    project: Option<PathBuf>,
    /// The model as last opened or saved: what differs from it is not saved yet.
    saved: Doc,
    /// Models before each change (and the level then worked in), the latest last; and those
    /// undone, for `redo`.
    undo: Vec<(Doc, Option<String>)>,
    redo: Vec<(Doc, Option<String>)>,
    /// Bodies laid flat (D164), by the body's hash and the settings: a perforated sheet is not
    /// unfolded again for an edit that leaves it as it was.
    flat_memo: FlatMemo,
    /// Body drawing projections reused across previews and edits (В1.5 §5, D452).
    drawing_cache: RefCell<crate::drawing::ProjectionCache>,
    /// Active bending equipment/tooling catalog and default rules.
    bending_config: mcadr_bends::PartBendingConfig,
    /// Flat-pattern bend-up and bend-down line type overrides (e.g. `"dash_double_dot"`, `"dashed"`).
    flat_bend_line_types: Option<(String, String)>,
}

/// A moment of a session to come back to.
pub struct Checkpoint {
    doc: Doc,
    active: Option<String>,
    path: Option<PathBuf>,
    saved: Doc,
    undo: Vec<(Doc, Option<String>)>,
    redo: Vec<(Doc, Option<String>)>,
}

/// A part of the product: its name, the variant chosen, and the bodies it makes by feature, or
/// why it makes none.
/// A part of the product: the feature that began its body, the variant chosen (none: the root's
/// own), and its body by its final feature, or why not.
pub type Part = (String, Option<String>, Result<Vec<(String, mcadr_graph::ValueRef)>, String>);

/// Changes `undo` goes back through.
pub(crate) const UNDO_DEPTH: usize = 100;

impl Default for Session {
    fn default() -> Self {
        let evaluator = Evaluator::default();
        let last = evaluator.evaluate(&Graph::default());
        Self {
            graph: Graph::default(),
            doc: Doc::default(),
            active: None,
            evaluator,
            last,
            path: None,
            project: None,
            saved: Doc::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            flat_memo: BTreeMap::new(),
            drawing_cache: RefCell::new(crate::drawing::ProjectionCache::default()),
            bending_config: mcadr_bends::PartBendingConfig::default(),
            flat_bend_line_types: None,
        }
    }
}

struct Command {
    name: &'static str,
    description: &'static str,
    params: fn() -> Value,
    run: fn(&mut Session, &Map<String, Value>) -> Result<Value, String>,
}

const COMMANDS: &[Command] = &[
    Command {
        name: "new",
        description: "Start an empty model; `project`: the folder of the project it works in until it is saved (its library, its rules).",
        params: || json!({"type": "object", "properties": {"project": {"type": "string"}}}),
        run: |s, p| {
            s.project = p.get("project").and_then(Value::as_str).map(PathBuf::from);
            Ok(s.replace(Doc::default(), None))
        },
    },
    Command {
        name: "set_project",
        description: "The project a model without a file works in (`project`: its folder; none: no project): its library, its rules. \
                      A model with a file works in the project of its file.",
        params: || json!({"type": "object", "properties": {"project": {"type": "string"}}}),
        run: |s, p| {
            s.project = p.get("project").and_then(Value::as_str).map(PathBuf::from);
            Ok(s.rebuild())
        },
    },
    Command {
        name: "open",
        description: "Open a model file (.json). If supplied, `project` sets the fallback project for files outside a project (null clears it).",
        params: || json!({"type": "object", "properties": {"path": {"type": "string"}, "project": {"type": ["string", "null"]}}, "required": ["path"]}),
        run: |s, p| {
            let path = PathBuf::from(text(p, "path")?);
            let src = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let d = parse_doc(&src).map_err(|e| format!("{}: {e}", path.display()))?;
            if let Some(project) = p.get("project") {
                s.project = project.as_str().map(PathBuf::from);
            }
            Ok(s.replace(d, Some(path)))
        },
    },
    Command {
        name: "export_dxf",
        description: "Write the flat blank of feature `name` as DXF (R2000: lines, arcs, circles on layer 0, mm; path flange guides on BEND) to `path`: \
                      an `unfold` feature's, or a sheet or plate body's, seen from the side `set_flat` chose (front by default). \
                      Curves DXF has no exact entity for (a trim's cut through a rolled sheet, a branch's hole or end) are refused; with `approximate: true` \
                      they are written as polylines within 0.001 mm and told of in `<path>.txt`. That is the engineer's decision: \
                      ask before passing it.",
        params: || json!({"type": "object", "properties": {"name": {"type": "string"}, "path": {"type": "string"}, "approximate": {"type": "boolean"}}, "required": ["name", "path"]}),
        run: |s, p| {
            let name = text(p, "name")?;
            let flat = s.flat_of(name)?;
            let path = PathBuf::from(text(p, "path")?);
            let approximate = p.get("approximate").and_then(Value::as_bool).unwrap_or(false);
            let polylines = crate::write_dxf(&flat, &path, approximate)?;
            Ok(
                json!({"written": path.display().to_string(), "width": flat.size.x, "height": flat.size.y, "pieces": flat.pieces.len(), "polylines": polylines}),
            )
        },
    },
    Command {
        name: "export_sketch_dxf",
        description: "Write 2D sketch feature `name` as DXF (R2000) to `path`, with optional stencil bridges (`with_bridges`), engraving hatch on layer ENGRAVE (`engrave_hatch`, `hatch_step`, `hatch_angle`), and curve mode (`curves`: `spline` | `arc` | `polyline`, `tolerance`).",
        params: || {
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "path": {"type": "string"},
                    "with_bridges": {"type": "boolean"},
                    "engrave_hatch": {"type": "boolean"},
                    "hatch_step": {"type": "number"},
                    "hatch_angle": {"type": "number"},
                    "curves": {"type": "string", "enum": ["spline", "arc", "polyline"]},
                    "tolerance": {"type": "number"}
                },
                "required": ["name", "path"]
            })
        },
        run: |s, p| {
            let name = text(p, "name")?;
            let ix = s.find(name)?;
            let Op::Sketch { sketch, .. } = &s.graph.nodes()[ix as usize].op else {
                return Err(format!("`{name}` is not a sketch"));
            };
            let values = parameter_values(s.graph.parameters());
            let resolved = sketch
                .resolve(&|k| values.get(k).cloned().unwrap_or_else(|| Err(ExprError::Unknown(k.into()))))
                .map_err(|e| format!("sketch `{name}`: {e}"))?;
            let mut opts = mcadr_ops::SketchDxfOptions::default();
            if let Some(v) = p.get("with_bridges").and_then(Value::as_bool) {
                opts.with_bridges = v;
            }
            if let Some(v) = p.get("engrave_hatch").and_then(Value::as_bool) {
                opts.engrave_hatch = v;
            }
            if let Some(v) = p.get("hatch_step").and_then(Value::as_f64) {
                opts.hatch_step = v;
            }
            if let Some(v) = p.get("hatch_angle").and_then(Value::as_f64) {
                opts.hatch_angle = v;
            }
            if let Some(v) = p.get("curves").and_then(Value::as_str) {
                opts.curves = match v {
                    "arc" => mcadr_ops::DxfCurveMode::Arc,
                    "polyline" => mcadr_ops::DxfCurveMode::Polyline,
                    _ => mcadr_ops::DxfCurveMode::Spline,
                };
            }
            if let Some(v) = p.get("tolerance").and_then(Value::as_f64) {
                opts.tolerance = v;
            }
            let path = PathBuf::from(text(p, "path")?);
            let out = crate::write_sketch_dxf_with(&resolved, &path, &opts)?;
            Ok(json!({
                "written": path.display().to_string(),
                "pieces": out.pieces,
                "splines": out.splines,
                "warnings": out.warnings,
            }))
        },
    },
    Command {
        name: "import_sketch_dxf",
        description: "Import DXF geometry from `path` into sketch feature `name` as its own points, lines, arcs and circles: \
                      `LINE`, `ARC`, `CIRCLE`, `LWPOLYLINE` and `POLYLINE` (bulges become arcs) in file order; text, points, inserts, \
                      hatches, dimensions and ignored layers are skipped, and endpoints and centres closer than `CONNECT_TOL` \
                      (0.001 mm) are joined to one point. Replies with counts (`points`, `lines`, `arcs`, `circles`, `skipped`) \
                      as one undo step. Refuses a feature that is not a sketch and a file with no usable geometry. The engineer's \
                      DXF is imported as real sketch geometry, not an underlay.",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "path": {"type": "string"},
                "layer": {"type": ["string", "null"]}
            }, "required": ["name", "path"]})
        },
        run: |s, p| {
            let layer = p.get("layer").and_then(Value::as_str);
            s.import_sketch_dxf(text(p, "name")?, &PathBuf::from(text(p, "path")?), layer)
        },
    },
    Command {
        name: "import_sketch_pdf",
        description: "Import vector paths from a PDF page at `path` into sketch feature `name` as its own points, lines, arcs, \
                      circles and cubic Beziers. Closed 4-segment cubic loops matching a circle become `circles`; tight single-segment \
                      circular cubics become `arcs`; other cubics stay `beziers`. Endpoints closer than `CONNECT_TOL` (0.001 mm) are \
                      welded to one point. Optionally aligns coordinates with `metadata.underlay` (`use_underlay: true`), filters by \
                      `crop` or stroke width (`min_stroke_mm`, `max_stroke_mm`), and groups curves into style layers (`group_by_style: true`). \
                      Replies with counts (`points`, `lines`, `arcs`, `circles`, `beziers`, `skipped`, `page`, `page_count`, `layers`) \
                      as one undo step. Refuses raster-only scans and non-sketch features.",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "path": {"type": "string"},
                "page": {"type": "integer", "minimum": 1},
                "layer": {"type": ["string", "null"]},
                "use_underlay": {"type": "boolean"},
                "crop": {
                    "type": ["array", "null"],
                    "items": {"type": "integer", "minimum": 0},
                    "minItems": 4,
                    "maxItems": 4
                },
                "min_stroke_mm": {"type": ["number", "null"], "minimum": 0},
                "max_stroke_mm": {"type": ["number", "null"], "minimum": 0},
                "group_by_style": {"type": "boolean"},
                "round_step_mm": {"type": ["number", "null"], "minimum": 0}
            }, "required": ["name", "path"]})
        },
        run: |s, p| {
            let page = parse_optional_u32(p, "page")?;
            let layer = p.get("layer").and_then(Value::as_str);
            let use_underlay = parse_optional_bool(p, "use_underlay")?.unwrap_or(false);
            let crop = parse_optional_crop(p, "crop")?;
            let min_stroke_mm = parse_optional_f64(p, "min_stroke_mm")?;
            let max_stroke_mm = parse_optional_f64(p, "max_stroke_mm")?;
            let group_by_style = parse_optional_bool(p, "group_by_style")?.unwrap_or(false);
            let round_step_mm = parse_optional_f64(p, "round_step_mm")?;
            s.import_sketch_pdf(
                text(p, "name")?,
                &PathBuf::from(text(p, "path")?),
                PdfImportParams { page, layer, use_underlay, crop, min_stroke_mm, max_stroke_mm, group_by_style, round_step_mm },
            )
        },
    },
    Command {
        name: "trace_underlay",
        description: "Trace centerline strokes from a raster or PDF underlay into sketch feature `name` as real points, lines, arcs, \
                      circles and cubic Beziers. Uses `metadata.underlay` for placement (and file path when `path` is omitted), reads \
                      default per-layer `TraceSettings` from `metadata['layer.<layer>.trace']`, and applies any explicit overrides. \
                      Replies with counts (`points`, `lines`, `arcs`, `circles`, `beziers`, `skipped`, `matched_pixels`, `layer`) \
                      as one undo step. Refuses non-sketch features, missing/mismatched underlay metadata, and empty matches.",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "path": {"type": ["string", "null"]},
                "layer": {"type": ["string", "null"]},
                "width_px": {"type": ["number", "null"], "minimum": 0},
                "width_tol_pct": {"type": ["number", "null"], "minimum": 1, "maximum": 100},
                "color": {
                    "type": ["array", "null"],
                    "items": {"type": "integer", "minimum": 0, "maximum": 255},
                    "minItems": 3,
                    "maxItems": 3
                },
                "color_tol": {"type": ["integer", "null"], "minimum": 0, "maximum": 255},
                "luma_threshold": {"type": ["integer", "null"], "minimum": 0, "maximum": 255},
                "fit_tol_mm": {"type": ["number", "null"], "exclusiveMinimum": 0},
                "round_step_mm": {"type": ["number", "null"], "minimum": 0},
                "region": {
                    "oneOf": [
                        {"type": "string", "enum": ["full"]},
                        {"type": "object", "properties": {"roi": {"type": "array", "items": {"type": "integer", "minimum": 0}, "minItems": 4, "maxItems": 4}}, "required": ["roi"], "additionalProperties": false},
                        {"type": "object", "properties": {"point": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2}}, "required": ["point"], "additionalProperties": false}
                    ]
                }
            }, "required": ["name"]})
        },
        run: |s, p| {
            let path = match p.get("path") {
                None | Some(Value::Null) => None,
                Some(v) => Some(PathBuf::from(v.as_str().ok_or("expected string `path`")?)),
            };
            let layer = match p.get("layer") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_str().ok_or("expected string `layer`")?),
            };
            let params = TraceUnderlayParams {
                path: path.as_deref(),
                layer,
                width_px: parse_optional_f64(p, "width_px")?,
                width_tol_pct: parse_optional_f64(p, "width_tol_pct")?,
                color: parse_optional_rgb_override(p, "color")?,
                color_tol: parse_optional_u8(p, "color_tol")?,
                luma_threshold: parse_optional_u8(p, "luma_threshold")?,
                fit_tol_mm: parse_optional_f64(p, "fit_tol_mm")?,
                round_step_mm: parse_optional_f64(p, "round_step_mm")?,
                region: parse_trace_region(p)?,
            };
            s.trace_underlay(text(p, "name")?, params)
        },
    },
    Command {
        name: "export_pdf",
        description: "Write enabled drawing sheets of the current document level as a vector PDF to `path`.",
        params: || {
            json!({"type": "object", "properties": {
            "path": {"type": "string"},
            "monochrome": {"type":"boolean","description":"Print in black. Omit to follow each sheet standard."},
            "thin_lines": {"type":"boolean","description":"Scale line weights by the standard's thin factor. Omit to follow each sheet standard."}
        }, "required": ["path"]})
        },
        run: |s, p| {
            let path = PathBuf::from(text(p, "path")?);
            let flag = |name: &str| p.get(name).map(|value| value.as_bool().ok_or_else(|| format!("expected boolean `{name}`"))).transpose();
            let options = crate::drawing::PdfOverrides { monochrome: flag("monochrome")?, thin_lines: flag("thin_lines")? };
            let pages = crate::drawing::write_pdf_with_bending(
                &s.graph,
                &s.last,
                s.project().as_deref(),
                &path,
                options,
                &s.render_settings(),
                Some((&s.doc, s.active.as_deref())),
            )?;
            Ok(json!({"written": path.display().to_string(), "pages": pages}))
        },
    },
    Command {
        name: "drawing",
        description: "Work on an existing standalone drawing file without touching the model or its history: apply sheet `edits` in order \
                      (`rename_sheet`, `add_sheet`, `remove_sheet`, `update_sheet_format`, `update_sheet_standard`, `project_view`, \
                      `orient_view`, `rename_section`, `add_leader`, `add_roughness`, `remove_annotation`, `set_overall_roughness`, `set_hole_group_roughness`, `set_dimension_tolerance`, `set_general_tolerance`, `set_tolerance_table`, `move_tolerance_table`, `set_tolerance_zone_boundaries`, `set_tolerance_notes`, `move_bend_callout`, `reset_bend_callout`, `set_bend_callout_note`, \
                      `set_bend_callout_hidden`, `show_all_bend_callouts`, `set_hole_table`, `move_hole_table`, `move_hole_callout`, \
                      `reset_hole_callout`, `set_hole_callout_note`, `set_hole_callout_hidden`, `show_all_hole_callouts`, `set_dimension_semantics`, `set_all_dimensions_reference`, `sync_reference_technical_requirements`, `mute_normcontrol_issue`, `clear_muted_normcontrol_issues`, `index` from 0), optionally `save` it back, and optionally export `pdf` with \
                      `monochrome`/`thin_lines` overrides. Edits are not written unless `save` is true; PDF of unsaved edits is refused. \
                      Returns `sheets`, `saved` and `pages`.",
        params: || json!(schemars::schema_for!(crate::drawing::DrawingCommand)),
        run: |_s, p| {
            let params: crate::drawing::DrawingCommand = serde_json::from_value(Value::Object(p.clone())).map_err(|e| format!("drawing: {e}"))?;
            crate::drawing::run_drawing(&params)
        },
    },
    Command {
        name: "extract_drawing",
        description: "Move embedded drawing sheets out of a legacy model into files beside it: write a new model copy without \
                      `drawing_sheet` features (`.mpt`) and a standalone drawing (`.mdw`) referencing that copy by relative path. \
                      The source file is left unchanged; existing outputs are never overwritten; an error leaves no partial pair. \
                      Optional `model` and `drawing` paths override the adjacent defaults. Returns `model`, `drawing` and `sheets`.",
        params: || json!(schemars::schema_for!(crate::drawing::ExtractDrawingCommand)),
        run: |_s, p| {
            let params: crate::drawing::ExtractDrawingCommand =
                serde_json::from_value(Value::Object(p.clone())).map_err(|e| format!("extract_drawing: {e}"))?;
            crate::drawing::run_extract_drawing(&params)
        },
    },
    Command {
        name: "export_step",
        description: "Write the final bodies as a STEP part (AP242, mm) to `path`, with validation properties (volume, area, \
                      centroid). Geometry STEP has no exact type for (cuts through a rolled sheet along circles or oblique lines) \
                      is refused, naming the features; with `approximate: true` it is written as B-splines within 1e-7 mm and \
                      told of in `<path>.txt`. That is the engineer's decision: ask before passing it.",
        params: || json!({"type": "object", "properties": {"path": {"type": "string"}, "approximate": {"type": "boolean"}}, "required": ["path"]}),
        run: |s, p| {
            let path = PathBuf::from(text(p, "path")?);
            let approximate = p.get("approximate").and_then(Value::as_bool).unwrap_or(false);
            let approximated = crate::write_step(&s.graph, &s.last, &path, approximate)?;
            Ok(json!({"written": path.display().to_string(), "approximated_faces": approximated}))
        },
    },
    Command {
        name: "save",
        description: "Save the model as canonical JSON. Without `path`: to the file it was opened from.",
        params: || json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        run: |s, p| {
            let path = match p.get("path").and_then(Value::as_str) {
                Some(x) => PathBuf::from(x),
                None => s.path.clone().ok_or("the model has no file yet: give `path`")?,
            };
            std::fs::write(&path, to_json_doc(&s.doc)).map_err(|e| format!("{}: {e}", path.display()))?;
            s.path = Some(path.clone());
            s.saved = s.doc.clone();
            Ok(json!({"saved": path.display().to_string()}))
        },
    },
    Command {
        name: "add",
        description: "Add a feature at the end of the history: `name`, `inputs` (names of earlier features), `op` and its parameters, \
                      exactly as a feature in the model file.",
        params: feature_schema,
        run: |s, p| {
            if p.get("op").and_then(Value::as_str) == Some("extrude") && !p.contains_key("mode") {
                return Err(extrude::MODE_REQUIRED.into());
            }
            if p.get("op").and_then(Value::as_str) == Some("component") {
                component_of(p)?;
            }
            let ix = add_feature(&mut s.graph, p.clone())?;
            if matches!(s.graph.nodes()[ix as usize].op, Op::DrawingSheet { .. }) {
                s.accept_standard(ix)?;
                let summary = s.rebuild();
                if s.initialize_sheet_views(ix)? {
                    return Ok(s.rebuild());
                }
                return Ok(summary);
            }
            Ok(s.rebuild_recording(ix))
        },
    },
    Command {
        name: "feature_group",
        description: "Group features from one body history, or group edges on one body. With editing: true, replace the named group's selection. Use remove to ungroup.",
        params: || {
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "members": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string"}},
                    "body": {"type": "string"},
                    "edges": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"type": "string"}},
                    "editing": {"type": "boolean"}
                },
                "required": ["name"],
                "oneOf": [{"required": ["members"]}, {"required": ["body", "edges"]}],
                "additionalProperties": false
            })
        },
        run: |s, p| s.feature_group(p),
    },
    Command {
        name: "mirror_cuts",
        description: "Mirror selected sheet features into the current body. Select through cuts, cut mirrors or groups of through cuts, sheet additions or edge finishes, or one flange and a contiguous run of cuts or cut patterns after it. \
                      Select an origin plane (base), a work plane (support), a planar face (face, with support when on another body), or use auto with a flange. \
                      With editing: true, update the named mirror in place using its original body.",
        params: || {
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "body": {"type": "string"},
                    "sources": {"type": "array", "minItems": 1, "items": {"type": "string"}},
                    "base": {"type": "string", "enum": ["xy", "xz", "yz"]},
                    "support": {"type": "string"},
                    "face": {"type": "string"},
                    "auto": {"type": "boolean"},
                    "editing": {"type": "boolean"}
                },
                "required": ["name", "sources"], "additionalProperties": false,
                "if": {"properties": {"editing": {"const": true}}, "required": ["editing"]},
                "else": {"required": ["body"]}
            })
        },
        run: |s, p| s.mirror_cuts(p),
    },
    Command {
        name: "pattern_cuts",
        description: "Repeat through cuts, cut mirrors and additions on a sheet along its blank axes or around an axis normal to a flat sheet. Give selected features or feature groups as sources. A group can also contain edge finishes. \
                      The counts include the original cell. The body defaults to the current body containing the sources. \
                      Grid cells other than the original [0,0] can be suppressed or moved along the blank axes. \
                      With editing: true, update the named pattern in place using its original body. \
                      Omit instances to keep existing grid overrides, or give an empty array to clear them.",
        params: || {
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "body": {"type": "string"},
                    "sources": {"type": "array", "minItems": 1, "items": {"type": "string"}},
                    "count_x": {"type": "integer", "minimum": 1, "maximum": u32::MAX},
                    "count_y": {"type": "integer", "minimum": 1, "maximum": u32::MAX},
                    "step_x": {"type": ["number", "string"]},
                    "step_y": {"type": ["number", "string"]},
                    "grow_x": {"type": ["number", "string"], "description": "Signed increment added to each successive X pitch; defaults to zero."},
                    "grow_y": {"type": ["number", "string"], "description": "Signed increment added to each successive Y pitch; defaults to zero."},
                    "instances": {
                        "type": "array",
                        "description": "At most one override per zero-based [x,y] grid cell. Out-of-range cells are kept for future edits.",
                        "items": {
                            "type": "object", "required": ["cell"], "additionalProperties": false,
                            "properties": {
                                "cell": {"type": "array", "minItems": 2, "maxItems": 2,
                                         "items": {"type": "integer", "minimum": 0, "maximum": u32::MAX},
                                         "not": {"const": [0, 0]}},
                                "suppressed": {"type": "boolean", "default": false},
                                "offset": {"type": "array", "minItems": 2, "maxItems": 2,
                                           "items": {"type": "number"}, "default": [0, 0]}
                            }
                        }
                    },
                    "axis": {"type": "string", "description": "Work axis, or the body containing the selected straight edge or cylindrical face"},
                    "edge": {"type": "string", "description": "Stable ID of a straight edge on the axis input body"},
                    "face": {"type": "string", "description": "Stable ID of a cylindrical face on the axis input body"},
                    "count": {"type": "integer", "minimum": 1, "maximum": u32::MAX},
                    "angle": {"type": ["number", "string"], "description": "Signed total sweep in degrees. Full turns omit the duplicate endpoint."},
                    "editing": {"type": "boolean"}
                },
                "required": ["name", "sources"], "additionalProperties": false,
                "if": {"required": ["axis"]},
                "then": {"required": ["count", "angle"], "not": {"anyOf": [{"required": ["instances"]}, {"required": ["grow_x"]}, {"required": ["grow_y"]}]}},
                "else": {"required": ["count_x", "count_y", "step_x", "step_y"]},
                "dependentRequired": {"edge": ["axis"], "face": ["axis"], "count": ["axis"], "angle": ["axis"]},
                "not": {"required": ["edge", "face"]}
            })
        },
        run: |s, p| s.pattern_cuts(p),
    },
    Command {
        name: "extrude",
        description: "Extrude sketch `sketch` as feature `name` (D185). `mode` is required: `new` makes a body of its own; `join`, `cut` \
                      and `intersect` change a target body: `body` (the feature that began it, or its last), else the body whose \
                      face the sketch lies on, else the one the extrusion meets (several: give `body`). From a face of the target \
                      the depth's sign is geometry, out of the body positive: a boss is `join` with `z1` > 0, a pocket `cut` with \
                      `z1` < 0; `through: true` cuts through to the opposite face. Else `z0`, `z1` (either larger), `symmetric` \
                      (`z1` deep, half each side), or `plane`: a work plane to go up to. `rule`: the part's rule, as `set_part` \
                      gives it. `profiles`: curves of the sketch, each choosing the closed loop it is on with its holes \
                      (a skeleton sketch holds many); none: every closed loop, open chains left out. Sheet metal (a part begun by \
                      `sheet` or `plate`) is cut through its thickness alone, as its blank is punched (`mode: cut`), or added to \
                      (`join`): a profile off the blank meeting its edge, the wall going on in its plane; no depth either way. \
                      `blank_only: true` (a cut of sheet metal): on its blank and DXF alone, the part as it was (a mark at a bend \
                      line for the press brake). The reply names the mode, the body and its rule.",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "sketch": {"type": "string"},
                "blank_only": {"type": "boolean"},
                "mode": {"type": "string", "enum": ["new", "join", "cut", "intersect"]},
                "body": {"type": "string"},
                "z0": {"type": ["number", "string"]},
                "z1": {"type": ["number", "string"]},
                "symmetric": {"type": "boolean"},
                "through": {"type": "boolean"},
                "plane": {"type": "string"},
                "rule": {"type": ["string", "null"]},
                "profiles": {"type": "array", "items": {"type": "string"}},
                "layer": {"type": "string"}
            }, "required": ["name", "sketch", "mode"], "additionalProperties": false})
        },
        run: |s, p| s.extrude(p),
    },
    Command {
        name: "sheet",
        description: "Sheet metal from an open chain of lines of sketch `sketch` as feature `name`, a part of its own (D185): \
                      `rule` is required, a sheet rule of the library (`library` with level `rule`) whose thickness and bend \
                      radius it takes, then and whenever the rule changes. `path`: a curve of the chain (a skeleton sketch holds \
                      many; closed contours are left out); none: the sketch's only chain. `start`: the end point it starts from \
                      (none: the end named first); `side`: where the material lies looking along the path from the start, \
                      `left` (default), `right` or `middle`. `z1`: how far it goes along the sketch's normal from `z0` (0), \
                      or, `symmetric`, half each way. Arcs in the path (rolled sections) come later. The reply names the part and its rule.",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "sketch": {"type": "string"},
                "rule": {"type": "string"},
                "path": {"type": "string"},
                "start": {"type": "string"},
                "side": {"type": "string", "enum": ["left", "right", "middle"]},
                "z0": {"type": ["number", "string"]},
                "z1": {"type": ["number", "string"]},
                "symmetric": {"type": "boolean"}
            }, "required": ["name", "sketch", "rule", "z1"], "additionalProperties": false})
        },
        run: |s, p| s.sheet(p),
    },
    Command {
        name: "plate",
        description: "A face of sheet metal (D195) from the closed profiles of sketch `sketch` as feature `name`, a part of its own: \
                      a plate as thick as `rule` (required, a sheet rule of the library) says, then and whenever the rule \
                      changes; flanges go on its edges. `profiles`: curves of the sketch, each choosing the closed loop it is on \
                      with its holes (a skeleton sketch holds many); none: every closed loop, open chains left out. On the \
                      sketch's front, `flip`: its back, `symmetric`: half each way. The reply names the part and its rule.",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "sketch": {"type": "string"},
                "rule": {"type": "string"},
                "profiles": {"type": "array", "items": {"type": "string"}},
                "flip": {"type": "boolean"},
                "symmetric": {"type": "boolean"}
            }, "required": ["name", "sketch", "rule"], "additionalProperties": false})
        },
        run: |s, p| s.plate(p),
    },
    Command {
        name: "loft",
        description: "A loft-flange between two sketch profiles (D264). A straight line transitions to a parallel coplanar line, a two-line V, or a three-line chain. Aligned concentric arcs on parallel planes with equal sweep form chordal facets joined by bends. A circle and a rectangle on parallel planes form a sheet-metal transition with a seam. The optional positive gap (mm, default 1) opens the seam for the closed profiles. The required sheet rule supplies thickness, bend radius and K-factor. The required tolerance (mm) controls chordal deviation. side is left (default), right or middle. The reply names the part and its rule.",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "first": {"type": "string"},
                "second": {"type": "string"},
                "rule": {"type": "string"},
                "side": {"type": "string", "enum": ["left", "right", "middle"]},
                "tolerance": {"type": ["number", "string"]},
                "gap": {"type": ["number", "string"]}
            }, "required": ["name", "first", "second", "rule", "tolerance"], "additionalProperties": false})
        },
        run: |s, p| s.loft(p),
    },
    Command {
        name: "rolled",
        description: "Rolled sheet metal (D207) as feature `name`, a part of its own: line `path` of sketch `sketch` (none: its only \
                      line besides the axis and construction lines) turned about the sketch's line `axis`. Parallel to the axis it \
                      rolls into a shell, oblique into a cone; a line square to the axis is refused (a flat ring is a `plate`). \
                      `rule` is required, a sheet rule of the library giving thickness and K-factor. `side`: where the material \
                      lies looking along the line, `left` (default), `right` or `middle`. `angle` (degrees, default 360): how far \
                      round; a whole turn needs `gap` (mm, above 0) left open at the seam so the sheet unrolls, along the neutral \
                      layer at the larger end, half each side of the sketch's plane; a piece (half a shell…) starts at the sketch's \
                      plane, no gap. The reply names the part and its rule.",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "sketch": {"type": "string"},
                "rule": {"type": "string"},
                "axis": {"type": "string"},
                "path": {"type": "string"},
                "side": {"type": "string", "enum": ["left", "right", "middle"]},
                "angle": {"type": ["number", "string"]},
                "gap": {"type": ["number", "string"]}
            }, "required": ["name", "sketch", "rule", "axis"], "additionalProperties": false})
        },
        run: |s, p| s.rolled(p),
    },
    Command {
        name: "branch",
        description: "A branch pipe set on a main pipe (D227), both rolled shells (`rolled`, not parallel, the branch within the main \
                      pipe's width), as they are cut before rolling: feature `hole` cuts the main pipe (`main`: the feature of its \
                      body, its last) where the branch's bore meets the main pipe's outside; feature `saddle` cuts the end of the \
                      branch (`branch`, likewise) along its middle diameter to sit on the main pipe's outside, a gap left inside for \
                      the weld. Both walls square to the sheet. Both are added, or, if either is refused, neither.",
        params: || {
            json!({"type": "object", "properties": {
                "main": {"type": "string"},
                "branch": {"type": "string"},
                "hole": {"type": "string"},
                "saddle": {"type": "string"}
            }, "required": ["main", "branch", "hole", "saddle"], "additionalProperties": false})
        },
        run: |s, p| s.branch(p),
    },
    Command {
        name: "set_parameter",
        description: "Set a model parameter to a number or an expression of other parameters (e.g. {name: \"t\", value: \"w / 5\"}). \
                      Numbers of features and sketch dimensions may be expressions of parameters: `+ - * /`, parentheses, `pi`, \
                      sqrt, abs, min, max, sin, cos, tan (degrees).",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "value": {"type": ["number", "string"]}
            }, "required": ["name", "value"]})
        },
        run: |s, p| {
            let value: Num = serde_json::from_value(p.get("value").cloned().unwrap_or(Value::Null)).map_err(|e| format!("value: {e}"))?;
            s.graph.set_parameter(text(p, "name")?, value).map_err(|e| e.to_string())?;
            Ok(s.rebuild())
        },
    },
    Command {
        name: "remove_parameter",
        description: "Remove a model parameter; features still using it then fail and say so.",
        params: name_param,
        run: |s, p| {
            s.graph.remove_parameter(text(p, "name")?).map_err(|e| e.to_string())?;
            Ok(s.rebuild())
        },
    },
    Command {
        name: "edit",
        description: "Change a feature's parameters: give `name` and only the fields to change (e.g. {name: \"moved\", angle_deg: 45}); \
                      `op` changes its kind. A flange follows its planes in `to`, a loft accepts new sketch names in `inputs`, and a body mirror accepts its body and optional plane support in `inputs`. `enabled` (true, false, a number, 0: off, or a formula) turns it off or on: \
                      off, it passes its first input on unchanged — in a variant, the way to do without a parent's feature.",
        params: || json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"], "additionalProperties": true}),
        run: |s, p| {
            let ix = s.find(text(p, "name")?)?;
            let mut fields = match serde_json::to_value(&s.graph.nodes()[ix as usize].op) {
                Ok(Value::Object(m)) => m,
                _ => Map::new(),
            };
            let name = text(p, "name")?;
            let enabled = p.get("enabled").cloned().map(|e| crate::enabled_of(name, e)).transpose()?;
            let inputs = p.get("inputs");
            fields.extend(p.iter().filter(|(k, _)| !matches!(k.as_str(), "name" | "enabled" | "inputs")).map(|(k, v)| (k.clone(), v.clone())));
            let mut op: Op = serde_json::from_value(Value::Object(fields)).map_err(|e| e.to_string())?;
            op.normalize_metadata().map_err(|e| format!("`{name}`: {e}"))?;
            // A flange's inputs follow the planes its wall goes to (D229): the sheet, then those,
            // then the body whose face it reaches (D305).
            let inputs = match (&op, inputs) {
                (Op::Flange { path: true, .. }, Some(inputs)) => {
                    let names: Vec<String> = serde_json::from_value(inputs.clone()).map_err(|_| "path flange inputs must be feature names")?;
                    let all = names.iter().map(|name| s.find(name)).collect::<Result<Vec<_>, _>>()?;
                    if all.is_empty() || all.first() != s.graph.nodes()[ix as usize].inputs.first() {
                        return Err("the body of an existing flange cannot be changed".into());
                    }
                    Some(all)
                }
                (Op::Flange { path: false, to, to_face, .. }, _) => {
                    let planes = to.iter().map(|p| match s.graph.find(&p.plane) {
                        Some(i) if i < ix => Ok(i),
                        _ => Err(format!("a flange goes to `{}`, not a feature before it", p.plane)),
                    });
                    let mut all: Vec<NodeIx> = s.graph.nodes()[ix as usize].inputs.iter().copied().take(1).collect();
                    for plane in planes {
                        let plane = plane?;
                        if !all.contains(&plane) {
                            all.push(plane);
                        }
                    }
                    if let Some(f) = to_face {
                        match s.graph.find(&f.from) {
                            Some(i) if i < ix => {
                                if !all.contains(&i) {
                                    all.push(i);
                                }
                            }
                            _ => return Err(format!("a flange reaches a face of `{}`, not a feature before it", f.from)),
                        }
                    }
                    Some(all)
                }
                (Op::Loft { .. }, Some(inputs)) => {
                    let profiles = inputs.as_array().ok_or("loft inputs must be two sketch names")?;
                    let [first, second] = profiles.as_slice() else { return Err("loft inputs must be two sketch names".into()) };
                    let (Some(first), Some(second)) = (first.as_str(), second.as_str()) else {
                        return Err("loft inputs must be two sketch names".into());
                    };
                    Some(s.loft_inputs(first, second, ix)?.to_vec())
                }
                (Op::Mirror { .. }, Some(inputs)) => {
                    let names: Vec<String> = serde_json::from_value(inputs.clone()).map_err(|_| "mirror inputs must be feature names")?;
                    let all = names.iter().map(|name| s.find(name)).collect::<Result<Vec<_>, _>>()?;
                    if all.is_empty() || all.first() != s.graph.nodes()[ix as usize].inputs.first() {
                        return Err("the body of an existing mirror cannot be changed".into());
                    }
                    Some(all)
                }
                _ => None,
            };
            let before = &s.graph.nodes()[ix as usize].op;
            let changed_standard =
                matches!(&op,Op::DrawingSheet {standard,..} if !matches!(before,Op::DrawingSheet {standard:old,..} if old==standard));
            let removed_sheet = matches!(before, Op::DrawingSheet { .. }) && !matches!(op, Op::DrawingSheet { .. });
            if let Some(inputs) = inputs {
                s.graph.set_operation(ix, op, &inputs).map_err(|e| e.to_string())?;
            } else {
                s.graph.set_op(ix, op).map_err(|e| e.to_string())?;
            }
            if changed_standard {
                s.accept_standard(ix)?;
            } else if removed_sheet {
                let mut metadata = s.graph.nodes()[ix as usize].metadata.clone();
                metadata.remove(crate::drawing::STANDARD_KEY);
                s.graph.set_metadata(ix, metadata);
            }
            if let Some(enabled) = enabled {
                s.graph.set_enabled(ix, enabled);
            }
            Ok(s.rebuild_recording(ix))
        },
    },
    Command {
        name: "set_title",
        description: "Give feature `name` (its key) a `title` shown instead of the key: any text in any language, unique in the model \
                      and not another feature's key. Empty or null removes it. Commands always take the key.",
        params: || json!({"type": "object", "properties": {"name": {"type": "string"}, "title": {"type": ["string", "null"]}}, "required": ["name"]}),
        run: |s, p| {
            let ix = s.find(text(p, "name")?)?;
            let title = crate::title_of(text(p, "name")?, p.get("title").cloned().unwrap_or(Value::Null))?;
            crate::set_title(&mut s.graph, ix, title.filter(|t| !t.trim().is_empty()))?;
            Ok(s.rebuild_recording(ix))
        },
    },
    Command {
        name: "edit_sketch",
        description: "Change part of a sketch feature `name` without rewriting it. `points`, `lines`, `arcs`, `circles`, `measures`, \
                      `groups`, `patterns`, `project` and `metadata` are merged by name: an entry replaces the one of that name, null removes it, and with it \
                      whatever refers to it (the lines through a removed point, the constraints and dimensions naming either: \
                      listed in `also_removed`; a removed element leaves its groups, and a group left empty goes; its metadata goes too). \
                      `metadata` holds the properties of the sketch's own points, lines, arcs and circles: `{\"<line>\": {\"stamp.role\": \"cut\"}}` \
                      (D276), an element's whole property map replaced; any property name and any JSON value. \
                      A group is a \
                      list of element names (`{\"cell\": [\"h1\", \"h2\"]}`): only a union, removing it removes no element. \
                      A pattern copies the closed profiles of a group (or a curve) `of` on the grid of `step`: `count` \
                      copies along each step, or as many as `fill` (a group bounding a region, or a circle) holds, centred, \
                      `clearance` from its edge and every other profile; `skip` [[i, j]] leaves copies out, `shift` \
                      {\"i,j\": [dx, dy]} moves one: `{\"perf\": {\"of\": \"cell\", \"step\": [[19, 0], [0, 17]], \"fill\": \"panel\", \
                      \"clearance\": 3}}`; `grow` [[dx, dy], [dx, dy]] makes each step longer than the one before. Or copies go \
                      `along` a path: `{\"path\": \"edge\", \"step\": 20, \"count\": 10}` (a group of lines and arcs end to end, or \
                      a curve; copy 0 where the cell is nearest it, turned with the path unless `rotate` false; `count` alone spreads \
                      them to the path's end, `step` alone fits them centred; `grow`; shift [along, across]); or `around` a point: \
                      `{\"center\": \"c\", \"count\": 6}` (`step` degrees or `angle` spread, 360 by default; `grow`; shift \
                      [degrees, outward]); their copies are `i,0`. A cut and an extrusion take the copies with the sketch's own profiles; `inspect` \
                      gives each pattern's copies, profiles and open area. `add_constraints` appends constraints; `remove_constraints` removes those equal \
                      to the ones given (as `inspect` lists them). With `component`, `name` is its embedded forming section or boundary.",
        params: || {
            let map = json!({"type": "object", "additionalProperties": true});
            let list = json!({"type": "array", "items": {"type": "object"}});
            json!({"type": "object", "properties": {
                "name": {"type": "string"}, "component": {"type": "string"},
                "points": map, "lines": map, "arcs": map, "circles": map, "beziers": map, "texts": map, "measures": map, "groups": map, "patterns": map, "layers": map, "project": map, "metadata": map,
                "rename_layer": {"type": "object", "properties": {"from": {"type": "string"}, "to": {"type": "string"}}, "required": ["from", "to"], "additionalProperties": false},
                "set_layer": {"type": "object", "properties": {"layer": {"type": ["string", "null"]}, "elements": {"type": "array", "items": {"type": "string"}}}, "required": ["layer", "elements"], "additionalProperties": false},
                "add_constraints": list, "remove_constraints": list
            }, "required": ["name"], "additionalProperties": false})
        },
        run: |s, p| s.edit_sketch(text(p, "name")?, component_scope(p)?, p),
    },
    Command {
        name: "query_metadata",
        description: "Properties of sketch feature `name`'s own points, lines, arcs and circles (D276): each `{\"element\": <name>, \"properties\": {…}}`, \
                      with `elements` those named (an unmarked element has no properties), without it every marked primitive of the sketch. \
                      With `target: feature`, return the properties of the feature itself. Properties are any JSON values.",
        params: || {
            json!({"type": "object", "properties": {"name": {"type": "string"},
            "target": {"const": "feature"}, "elements": {"type": "array", "items": {"type": "string"}}}, "required": ["name"], "additionalProperties": false})
        },
        run: |s, p| {
            if feature_metadata_target(p)? {
                let name = text(p, "name")?;
                let ix = s.find(name)?;
                return Ok(json!({"name": name, "properties": s.graph.nodes()[ix as usize].metadata}));
            }
            let elements: Option<Vec<String>> = match p.get("elements") {
                None | Some(Value::Null) => None,
                Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| format!("`elements`: {e}"))?),
            };
            s.query_metadata(text(p, "name")?, elements.as_deref())
        },
    },
    Command {
        name: "add_flat_dimension",
        description: "Place a linear dimension on a flat-pattern drawing sheet. Anchors name blank topology IDs and point kinds or straight bend axes, and placement is in sheet-local millimetres.",
        params: || {
            json!({"type": "object", "required": ["sheet", "dimension"], "additionalProperties": false,
            "properties": {"sheet": {"type": "string"}, "dimension": schemars::schema_for!(crate::drawing::dimensions::DrawingDimension)}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let dimension: crate::drawing::dimensions::DrawingDimension =
                serde_json::from_value(p.get("dimension").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid flat dimension: {e}"))?;
            if dimension.view != crate::drawing::dimensions::DimensionView::Flat {
                return Err("expected a flat-pattern dimension".to_owned());
            }
            s.place_drawing_dimension(sheet, DrawingAnnotation::Linear(dimension), None)
        },
    },
    Command {
        name: "set_drawing_views",
        description: "Set the full list of orthographic views on a body sheet. Add or move views without removing existing ones. Origins are in sheet millimetres. Dimensions follow their views.",
        params: || {
            json!({"type":"object","required":["sheet","views"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},"views":schemars::schema_for!(Vec<crate::drawing::DrawingView>)}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let views = serde_json::from_value(p.get("views").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid drawing views: {e}"))?;
            s.set_drawing_views(sheet, views)
        },
    },
    Command {
        name: "delete_drawing_view",
        description: "Preview removal of a view, its descendants and their dimensions. Repeat with the returned confirm object to delete exactly those items in one undo step.",
        params: || {
            json!({"type":"object","required":["sheet","view"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},"view":schemars::schema_for!(DimensionView),
            "confirm":schemars::schema_for!(crate::drawing::deletion::ViewDeletion)}})
        },
        run: |s, p| {
            let view = serde_json::from_value(p.get("view").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid drawing view: {e}"))?;
            s.delete_drawing_view(text(p, "sheet")?, view, p.get("confirm"))
        },
    },
    Command {
        name: "add_drawing_dimension",
        description: "Place a linear (optionally square), angular, arc length, radius, shared radius, diameter (with optional sphere prefix), or rectangular section dimension on a drawing view using topology IDs. Placement is in sheet-local millimetres. Omit the view for a flat pattern.",
        params: || {
            json!({"type": "object", "required": ["sheet", "dimension"], "additionalProperties": false,
            "properties": {"sheet": {"type": "string"}, "dimension": schemars::schema_for!(crate::drawing::dimensions::DrawingAnnotation)}})
        },
        run: |s, p| s.place_drawing_dimension(text(p, "sheet")?, drawing_annotation(p, "dimension")?, None),
    },
    Command {
        name: "add_leader",
        description: "Place a leader or note callout on a drawing view: contour anchors, a surface face plus sheet-local point, or a free point; optional explicit ending, bend points, text above and below the shelf, shelf side and positional/note style. Placement is in sheet-local millimetres. Omit the view for a flat pattern.",
        params: || {
            json!({"type": "object", "required": ["sheet", "leader"], "additionalProperties": false,
            "properties": {"sheet": {"type": "string"}, "leader": schemars::schema_for!(crate::drawing::dimensions::LeaderAnnotation)}})
        },
        run: |s, p| {
            let leader: crate::drawing::dimensions::LeaderAnnotation =
                serde_json::from_value(p.get("leader").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid leader: {e}"))?;
            s.place_drawing_leader(text(p, "sheet")?, leader)
        },
    },
    Command {
        name: "add_roughness",
        description: "Place a local surface roughness designation (GOST 2.309) on a drawing view: contour anchor, surface face, dimension line, delimited area or standalone shelf; designation holds sign shape, parameters, ranges, processing method, direction and all-around flag. Placement is in sheet-local millimetres. Omit the view for a flat pattern.",
        params: || {
            json!({"type": "object", "required": ["sheet", "roughness"], "additionalProperties": false,
            "properties": {"sheet": {"type": "string"}, "roughness": schemars::schema_for!(crate::drawing::dimensions::RoughnessAnnotation)}})
        },
        run: |s, p| {
            let roughness: crate::drawing::dimensions::RoughnessAnnotation =
                serde_json::from_value(p.get("roughness").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid roughness: {e}"))?;
            s.place_drawing_roughness(text(p, "sheet")?, roughness)
        },
    },
    Command {
        name: "remove_drawing_annotation",
        description: "Remove one drawing annotation (dimension, leader, roughness sign) from a drawing sheet by supplying the exact annotation object.",
        params: || {
            json!({"type": "object", "required": ["sheet", "annotation"], "additionalProperties": false,
            "properties": {"sheet": {"type": "string"}, "annotation": schemars::schema_for!(crate::drawing::dimensions::DrawingAnnotation)}})
        },
        run: |s, p| {
            let annotation: crate::drawing::dimensions::DrawingAnnotation =
                serde_json::from_value(p.get("annotation").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid annotation: {e}"))?;
            s.remove_drawing_annotation(text(p, "sheet")?, &annotation)
        },
    },
    Command {
        name: "set_overall_roughness",
        description: "Set or clear (`overall: null`) the overall surface roughness in the top-right corner of a drawing sheet (GOST 2.309, cl. 2.3-2.4): main designation, scope (all surfaces or part of surfaces), optional bracketed exception designation or automatic exceptions, and optional manual placement.",
        params: || {
            json!({"type": "object", "required": ["sheet"], "additionalProperties": false,
            "properties": {"sheet": {"type": "string"}, "overall": schemars::schema_for!(Option<crate::drawing::OverallRoughness>)}})
        },
        run: |s, p| {
            let overall: Option<crate::drawing::OverallRoughness> =
                serde_json::from_value(p.get("overall").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid overall roughness: {e}"))?;
            s.set_overall_roughness(text(p, "sheet")?, overall)
        },
    },
    Command {
        name: "set_hole_group_roughness",
        description: "Set or clear (`roughness: null`) the surface roughness designation of one hole table group (GOST 2.307-2011, fig. 77 column) by its stable group key (e.g. `dia-10`).",
        params: || {
            json!({"type": "object", "required": ["sheet", "key"], "additionalProperties": false,
            "properties": {"sheet": {"type": "string"}, "key": {"type": "string"}, "roughness": schemars::schema_for!(Option<mcadr_drawing::roughness::RoughnessDesignation>)}})
        },
        run: |s, p| {
            let roughness: Option<mcadr_drawing::roughness::RoughnessDesignation> =
                serde_json::from_value(p.get("roughness").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid group roughness: {e}"))?;
            s.set_hole_group_roughness(text(p, "sheet")?, text(p, "key")?, roughness)
        },
    },
    Command {
        name: "auto_dimension_bends",
        description: "Automatically generate and place missing 3D sheet-metal bend dimensions (flanges, angles, radii, sheet thickness, overall spans) on the views of a drawing sheet using its standard automation rules, without overwriting existing manual dimensions.",
        params: || {
            json!({"type": "object", "required": ["sheet"], "additionalProperties": false,
            "properties": {"sheet": {"type": "string"}}})
        },
        run: |s, p| s.auto_dimension_bends(text(p, "sheet")?),
    },
    Command {
        name: "replace_drawing_dimension",
        description: "Repair an unresolved dimension. Supply the exact previous annotation and a valid replacement of the same kind on the same view.",
        params: || {
            let annotation = schemars::schema_for!(DrawingAnnotation);
            json!({"type":"object","required":["sheet","previous","dimension"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},"previous":annotation,"dimension":annotation}})
        },
        run: |s, p| s.place_drawing_dimension(text(p, "sheet")?, drawing_annotation(p, "dimension")?, Some(drawing_annotation(p, "previous")?)),
    },
    Command {
        name: "update_drawing_dimension",
        description: "Move or reposition an existing resolved dimension on a drawing sheet. Supply the exact previous annotation and the changed annotation of the same kind and view; placement, fraction and label offset may change.",
        params: || {
            let annotation = schemars::schema_for!(DrawingAnnotation);
            json!({"type":"object","required":["sheet","previous","dimension"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},"previous":annotation,"dimension":annotation}})
        },
        run: |s, p| s.update_drawing_dimension(text(p, "sheet")?, drawing_annotation(p, "previous")?, drawing_annotation(p, "dimension")?),
    },
    Command {
        name: "update_sheet_standard",
        description: "Accept the latest revision or switch to a named standard for one drawing sheet. Other sheets keep their accepted revisions.",
        params: || json!({"type":"object","required":["sheet"],"additionalProperties":false,"properties":{"sheet":{"type":"string"},"standard":{"type":"string"}}}),
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let ix = s.find(sheet)?;
            if p.contains_key("standard") {
                let mut op = s.graph.nodes()[ix as usize].op.clone();
                let Op::DrawingSheet { standard, .. } = &mut op else { return Err(format!("`{sheet}` is not a drawing sheet")) };
                *standard = text(p, "standard")?.to_owned();
                s.graph.set_op(ix, op).map_err(|e| e.to_string())?;
            }
            s.accept_standard(ix)?;
            let summary = s.rebuild();
            let (pages, _) = s.drawing_pages()?;
            if !pages.iter().any(|page| page.name == sheet) {
                return Err("Sheet is disabled".into());
            }
            Ok(summary)
        },
    },
    Command {
        name: "update_sheet_format",
        description: "Change the format or the orientation of one drawing sheet. The sheets after it in the chain move with it.",
        params: || {
            json!({"type":"object","required":["sheet"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},"format":{"type":"string"},
            "orientation":{"type":"string","enum":["portrait","landscape"]}}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let ix = s.find(sheet)?;
            let node = &s.graph.nodes()[ix as usize];
            let Op::DrawingSheet { standard, format: old_format, orientation: old_orientation, .. } = &node.op else {
                return Err(format!("`{sheet}` is not a drawing sheet"));
            };
            let template = match node.metadata.get(crate::drawing::STANDARD_KEY) {
                Some(snapshot) => crate::drawing::resolve_standard(snapshot)?,
                None => crate::drawing::load_standard(standard, s.project().as_deref())?,
            };
            let format = p.get("format").map(|value| value.as_str().ok_or("format must be a string".to_owned())).transpose()?;
            if let Some(name) = format
                && !template.formats.contains_key(name)
            {
                return Err(format!("`{name}` is not a format of standard `{}`", template.name));
            }
            let orientation: Option<mcadr_ops::DrawingOrientation> = p
                .get("orientation")
                .map(|value| serde_json::from_value(value.clone()).map_err(|e| format!("invalid orientation: {e}")))
                .transpose()?;
            let mut op = node.op.clone();
            if let Op::DrawingSheet { format: current, orientation: current_orientation, .. } = &mut op {
                if let Some(name) = format {
                    *current = name.to_owned();
                }
                if orientation.is_some() {
                    *current_orientation = orientation;
                }
            }
            if let Op::DrawingSheet { format, orientation, .. } = &op
                && let Some(fmt) = template.formats.get(format)
                && let Some(centers) = fmt.centers(orientation.map(crate::drawing::sheet_orientation))
                && (format != old_format
                    || orientation.map(crate::drawing::sheet_orientation).unwrap_or(fmt.default_orientation)
                        != old_orientation.map(crate::drawing::sheet_orientation).unwrap_or(fmt.default_orientation))
                && !node.inputs.is_empty()
            {
                let page = s.drawing_page(sheet)?;
                if let Some(views) = page.centered_views(&page.views, centers) {
                    s.store_drawing_views(ix, page, views)?;
                }
            }
            s.graph.set_op(ix, op).map_err(|e| e.to_string())?;
            // Session::run rolls back the edit if the proposed pages cannot be laid out.
            let summary = s.rebuild();
            let (pages, _) = s.drawing_pages()?;
            if !pages.iter().any(|page| page.name == sheet) {
                return Err("Sheet is disabled".into());
            }
            Ok(summary)
        },
    },
    Command {
        name: "set_sheet_table",
        description: "Fill a separate drawing sheet from parameters, bends or holes. Pass null to remove the table.",
        params: || json!({"type":"object","required":["sheet","table"],"additionalProperties":false,"properties":{"sheet":{"type":"string"},"table":schemars::schema_for!(Option<crate::drawing::LinkedTable>)}}),
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let ix = s.find(sheet)?;
            let node = &s.graph.nodes()[ix as usize];
            if !matches!(node.op, Op::DrawingSheet { .. }) {
                return Err(format!("`{sheet}` is not a drawing sheet"));
            }
            let mut metadata = node.metadata.clone();
            let table = p.get("table").ok_or("Missing table")?;
            if table.is_null() {
                metadata.remove(crate::drawing::TABLE_KEY);
            } else {
                metadata.insert(crate::drawing::TABLE_KEY.into(), table.clone());
            }
            s.graph.set_metadata(ix, metadata);
            // Session::run rolls back the edit if the proposed pages cannot be laid out.
            if !table.is_null() {
                let (pages, _) = s.drawing_pages()?;
                if !pages.iter().any(|p| p.name == sheet && p.linked_table.is_some()) {
                    return Err("Sheet is disabled".into());
                }
            }
            Ok(s.rebuild())
        },
    },
    Command {
        name: "set_technical_requirements",
        description: "Set technical requirement lines (GOST 2.316) on a drawing sheet above the title block.",
        params: || {
            json!({"type": "object", "required": ["sheet", "lines"], "additionalProperties": false,
            "properties": {"sheet": {"type": "string"}, "lines": {"type": "array", "items": {"type": "string"}}}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let lines: Vec<String> = serde_json::from_value(p.get("lines").cloned().unwrap_or(Value::Null))
                .map_err(|e| format!("invalid technical requirement lines: {e}"))?;
            s.set_technical_requirements(sheet, lines)
        },
    },
    Command {
        name: "set_dimension_tolerance",
        description: "Set or clear structured limit deviations, tolerance field or fit of drawing annotation `index` on `sheet` as one undoable step.",
        params: || {
            json!({"type":"object","required":["sheet","index"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},"index":{"type":"integer","minimum":0},
            "tolerance":schemars::schema_for!(Option<mcadr_drawing::tolerance::DimensionTolerance>)}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let index = p.get("index").and_then(Value::as_u64).ok_or("index must be a non-negative integer")? as usize;
            let tolerance =
                serde_json::from_value::<Option<mcadr_drawing::tolerance::DimensionTolerance>>(p.get("tolerance").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("invalid tolerance: {e}"))?;
            s.set_dimension_tolerance(sheet, index, tolerance)
        },
    },
    Command {
        name: "set_general_tolerance",
        description: "Set or clear the general tolerance record (GOST 2.307 table 1) of a drawing sheet and sync it in technical requirements.",
        params: || {
            json!({"type":"object","required":["sheet"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},
            "tolerance":schemars::schema_for!(Option<mcadr_drawing::tolerance::GeneralTolerance>)}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let tolerance =
                serde_json::from_value::<Option<mcadr_drawing::tolerance::GeneralTolerance>>(p.get("tolerance").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("invalid general tolerance: {e}"))?;
            s.set_general_tolerance(sheet, tolerance)
        },
    },
    Command {
        name: "set_tolerance_table",
        description: "Set or remove the automatic limit-deviation table (GOST 2.307 table 2) configuration of a drawing sheet.",
        params: || {
            json!({"type":"object","required":["sheet"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},
            "table":schemars::schema_for!(Option<crate::drawing::ToleranceTableConfig>)}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let table = serde_json::from_value::<Option<crate::drawing::ToleranceTableConfig>>(p.get("table").cloned().unwrap_or(Value::Null))
                .map_err(|e| format!("invalid tolerance table: {e}"))?;
            s.set_sheet_tolerance_table(sheet, table)
        },
    },
    Command {
        name: "set_tolerance_table_origin",
        description: "Set or reset the manual bottom-left origin of the limit-deviation table on a drawing sheet.",
        params: || {
            json!({"type":"object","required":["sheet"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},"origin":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2}}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let origin = serde_json::from_value::<Option<[f64; 2]>>(p.get("origin").cloned().unwrap_or(Value::Null))
                .map_err(|e| format!("invalid tolerance table origin: {e}"))?;
            s.set_sheet_tolerance_table_origin(sheet, origin)
        },
    },
    Command {
        name: "set_tolerance_zone_boundaries",
        description: "Replace zone boundaries with different limit deviations (GOST 2.307 cl. 6.9) on a drawing sheet.",
        params: || {
            json!({"type":"object","required":["sheet"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},
            "boundaries":{"type":"array","items":schemars::schema_for!(crate::drawing::ToleranceZoneBoundary)}}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let boundaries: Vec<crate::drawing::ToleranceZoneBoundary> =
                serde_json::from_value(p.get("boundaries").cloned().unwrap_or_else(|| json!([])))
                    .map_err(|e| format!("invalid tolerance zone boundaries: {e}"))?;
            s.set_tolerance_zone_boundaries(sheet, boundaries)
        },
    },
    Command {
        name: "set_tolerance_notes",
        description: "Replace technical-requirement tolerance notes (scatter, accumulated error, hole axes; cl. 6.10/6.12) on a drawing sheet.",
        params: || {
            json!({"type":"object","required":["sheet"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},
            "notes":{"type":"array","items":schemars::schema_for!(crate::drawing::ToleranceNote)}}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let notes: Vec<crate::drawing::ToleranceNote> =
                serde_json::from_value(p.get("notes").cloned().unwrap_or_else(|| json!([]))).map_err(|e| format!("invalid tolerance notes: {e}"))?;
            s.set_tolerance_notes(sheet, notes)
        },
    },
    Command {
        name: "set_dimension_semantics",
        description: "Set reference flag, role (working/overall/mounting/mating) and qualifier (none/tool_controlled/approximate/fitting_allowance) of drawing annotation `index` on `sheet` as one undoable step.",
        params: || {
            let role = schemars::schema_for!(mcadr_drawing::dimension::DimensionRole);
            let qualifier = schemars::schema_for!(mcadr_drawing::dimension::DimensionQualifier);
            json!({"type":"object","required":["sheet","index"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},"index":{"type":"integer","minimum":0},
            "reference":{"type":"boolean"},"role":role,"qualifier":qualifier,
            "surface_link":schemars::schema_for!(mcadr_drawing::dimension::SurfaceLink)}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let index = p.get("index").and_then(Value::as_u64).ok_or("index must be a non-negative integer")? as usize;
            let reference = p.get("reference").map(|v| v.as_bool().ok_or("reference must be boolean".to_owned())).transpose()?;
            let role = p
                .get("role")
                .map(|v| serde_json::from_value::<mcadr_drawing::dimension::DimensionRole>(v.clone()).map_err(|e| format!("invalid role: {e}")))
                .transpose()?;
            let qualifier = p
                .get("qualifier")
                .map(|v| {
                    serde_json::from_value::<mcadr_drawing::dimension::DimensionQualifier>(v.clone()).map_err(|e| format!("invalid qualifier: {e}"))
                })
                .transpose()?;
            let surface_link = p
                .get("surface_link")
                .map(|v| serde_json::from_value::<mcadr_drawing::dimension::SurfaceLink>(v.clone()).map_err(|e| format!("invalid surface_link: {e}")))
                .transpose()?;
            s.set_dimension_semantics(sheet, index, reference, role, qualifier, surface_link)
        },
    },
    Command {
        name: "set_all_dimensions_reference",
        description: "Switch all-reference sheet mode (`drawing.all_dimensions_reference`) for a drawing sheet as one undoable step.",
        params: || {
            json!({"type":"object","required":["sheet"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},"all_dimensions_reference":{"type":"boolean"},"all":{"type":"boolean"},"value":{"type":"boolean"}}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let enabled = ["all_dimensions_reference", "all", "value"]
                .iter()
                .find_map(|key| p.get(*key))
                .ok_or("missing boolean `all_dimensions_reference`")?
                .as_bool()
                .ok_or("all_dimensions_reference must be boolean")?;
            s.set_all_dimensions_reference(sheet, enabled)
        },
    },
    Command {
        name: "sync_reference_technical_requirements",
        description: "Synchronize GOST reference/tool/fitting notes in the technical requirements block of a drawing sheet as one undoable step.",
        params: || json!({"type":"object","required":["sheet"],"additionalProperties":false,"properties":{"sheet":{"type":"string"}}}),
        run: |s, p| s.sync_reference_technical_requirements(text(p, "sheet")?),
    },
    Command {
        name: "mute_normcontrol_issue",
        description: "Mute or unmute one norm-control issue on a drawing sheet by its stable key as one undoable step.",
        params: || {
            json!({"type":"object","required":["sheet","key","muted"],"additionalProperties":false,
            "properties":{"sheet":{"type":"string"},"key":{"type":"string"},"muted":{"type":"boolean"}}})
        },
        run: |s, p| {
            let sheet = text(p, "sheet")?;
            let key = text(p, "key")?;
            let muted = p.get("muted").and_then(Value::as_bool).ok_or("muted must be boolean")?;
            s.mute_normcontrol_issue(sheet, key, muted)
        },
    },
    Command {
        name: "clear_muted_normcontrol_issues",
        description: "Unmute all norm-control issues on a drawing sheet as one undoable step.",
        params: || json!({"type":"object","required":["sheet"],"additionalProperties":false,"properties":{"sheet":{"type":"string"}}}),
        run: |s, p| s.clear_muted_normcontrol_issues(text(p, "sheet")?),
    },
    Command {
        name: "check_drawing_normcontrol",
        description: "Run deterministic norm-control checks on a drawing sheet: `*`/`**` reference/controlled note consistency with technical requirements, dangling letter references from technical requirements, and intersecting leader lines or dimension lines.",
        params: || {
            json!({"type": "object", "required": ["sheet"], "additionalProperties": false,
            "properties": {"sheet": {"type": "string"}}})
        },
        run: |s, p| s.check_drawing_normcontrol(text(p, "sheet")?),
    },
    Command {
        name: "edit_metadata",
        description: "Properties of `elements` (points, lines, arcs and circles of sketch feature `name`) in one change, undone as one: `set` gives every \
                      target the property (a JSON value; null is a value, not a removal), `remove` takes the properties away. Every target \
                      and property is checked first: an unknown primitive is an error, a missing property is not. Any property name and any \
                      JSON value is kept as written (D276); a preset the window offers is only a way to fill `set`. An element left with no \
                      properties loses its entry. With `target: feature`, change the properties of the feature itself without `elements`. \
                      With `component`, `name` is its embedded forming section or boundary.",
        params: || {
            json!({"type": "object", "properties": {"name": {"type": "string"}, "component": {"type": "string"},
            "target": {"const": "feature"}, "elements": {"type": "array", "items": {"type": "string"}, "minItems": 1},
            "set": {"type": "object", "additionalProperties": true},
            "remove": {"type": "array", "items": {"type": "string"}}}, "required": ["name"], "oneOf": [{"required": ["elements"]}, {"required": ["target"]}], "additionalProperties": false})
        },
        run: |s, p| {
            let feature = feature_metadata_target(p)?;
            let elements: Option<Vec<String>> = if feature {
                None
            } else {
                Some(
                    serde_json::from_value(p.get("elements").cloned().unwrap_or(Value::Null))
                        .map_err(|e| format!("`elements` names the sketch primitives to change: {e}"))?,
                )
            };
            let set = match p.get("set") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(m)) => m.clone(),
                Some(_) => return Err("`set` is an object of properties".into()),
            };
            let remove: Vec<String> = match p.get("remove") {
                None | Some(Value::Null) => Vec::new(),
                Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("`remove` lists property names: {e}"))?,
            };
            s.edit_metadata(text(p, "name")?, component_scope(p)?, elements.as_deref(), &set, &remove)
        },
    },
    Command {
        name: "query_document_properties",
        description: "Document/part metadata properties (designation, title, material, roles, custom keys) for the active level or a specified `level`, including root properties and level overrides.",
        params: || json!({"type": "object", "properties": {"level": {"type": "string"}}, "additionalProperties": false}),
        run: |s, p| {
            let level = match p.get("level") {
                None | Some(Value::Null) => s.active.as_deref(),
                Some(Value::String(l)) => Some(l.as_str()),
                Some(_) => return Err("`level` must be a string".into()),
            };
            let resolved = s.doc.resolved_properties(level)?;
            let overrides = match level {
                Some(lvl) => Some(s.doc.level_property_overrides(lvl)?),
                None => None,
            };
            Ok(json!({
                "level": level,
                "properties": resolved,
                "root": s.doc.properties,
                "level_overrides": overrides,
            }))
        },
    },
    Command {
        name: "edit_document_properties",
        description: "Set or remove document/part metadata properties on the root model or a specified `level` (defaults to the active level) in one undo step.",
        params: || {
            json!({"type": "object", "properties": {
                "level": {"type": "string"},
                "set": {"type": "object", "additionalProperties": {"type": "string"}},
                "remove": {"type": "array", "items": {"type": "string"}}
            }, "additionalProperties": false})
        },
        run: |s, p| {
            let level: Option<String> = match p.get("level") {
                None | Some(Value::Null) => s.active.clone(),
                Some(Value::String(l)) => Some(l.clone()),
                Some(_) => return Err("`level` must be a string".into()),
            };
            let set: BTreeMap<String, String> = match p.get("set") {
                None | Some(Value::Null) => BTreeMap::new(),
                Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("`set` must map strings to strings: {e}"))?,
            };
            let remove: Vec<String> = match p.get("remove") {
                None | Some(Value::Null) => Vec::new(),
                Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("`remove` must be an array of strings: {e}"))?,
            };
            crate::drawing::properties::apply_doc_property_edits(&mut s.doc, level.as_deref(), &set, &remove)?;
            let resolved = s.doc.resolved_properties(level.as_deref())?;
            Ok(json!({"level": level, "properties": resolved}))
        },
    },
    Command {
        name: "query_linked_properties",
        description: "Collect the tabular linked-properties snapshot (rows with inheritance provenance, validation issues and column profiles) for the active model (`scope: \"model\"`), a standalone drawing (`scope: \"drawing\"`, `path`), or a project folder (`scope: \"folder\"`, optional `path`).",
        params: || {
            json!({"type": "object", "properties": {
                "scope": {"type": "string", "enum": ["model", "drawing", "folder"]},
                "path": {"type": "string"}
            }, "additionalProperties": false})
        },
        run: |s, p| {
            let scope_name = p.get("scope").and_then(Value::as_str).unwrap_or("model");
            let project = s.project();
            let snapshot = match scope_name {
                "model" => crate::drawing::collect_in_memory_model_table(&s.doc, s.path.as_deref(), project.as_deref())?,
                "drawing" => {
                    let path = PathBuf::from(text(p, "path")?);
                    crate::drawing::collect_property_table(&crate::drawing::PropertyTableScope::Drawing(path), project.as_deref(), &|_| None)?
                }
                "folder" => {
                    let folder = match p.get("path").and_then(Value::as_str) {
                        Some(dir) => PathBuf::from(dir),
                        None => project
                            .clone()
                            .or_else(|| s.path.as_deref().and_then(Path::parent).map(Path::to_path_buf))
                            .ok_or("`path` is required when no project directory is active")?,
                    };
                    crate::drawing::collect_property_table(&crate::drawing::PropertyTableScope::Folder(folder), project.as_deref(), &|_| None)?
                }
                other => return Err(format!("unknown linked properties scope `{other}`")),
            };
            let profiles = crate::drawing::load_property_profiles(project.as_deref());
            Ok(json!({
                "snapshot": snapshot,
                "profiles": profiles,
            }))
        },
    },
    Command {
        name: "apply_linked_properties",
        description: "Apply a batch of linked-property edits to `mcadr-project.json` and referenced model files (and sync the open session when its own file is among them).",
        params: || {
            json!({"type": "object", "properties": {
                "project_set": {"type": "object", "additionalProperties": {"type": "string"}},
                "project_remove": {"type": "array", "items": {"type": "string"}},
                "rows": {"type": "array", "items": {"type": "object"}}
            }, "additionalProperties": false})
        },
        run: |s, p| {
            let batch: crate::drawing::PropertyTableBatchUpdate =
                serde_json::from_value(Value::Object(p.clone())).map_err(|e| format!("invalid batch update: {e}"))?;
            let project = s.project();
            let report = crate::drawing::apply_property_table_batch(&batch, project.as_deref())?;
            // Keep the open session's in-memory `Doc` synchronized if its own path was edited.
            if let Some(open_path) = s.path.as_deref() {
                let open_canon = std::fs::canonicalize(open_path).unwrap_or_else(|_| open_path.to_path_buf());
                for patch in &batch.rows {
                    let patch_canon = std::fs::canonicalize(&patch.model_path).unwrap_or_else(|_| patch.model_path.clone());
                    if patch_canon == open_canon {
                        crate::drawing::properties::apply_doc_property_edits(&mut s.doc, patch.level.as_deref(), &patch.set, &patch.remove)?;
                    }
                }
            }
            Ok(json!(report))
        },
    },
    Command {
        name: "list_metadata_presets",
        description: "The metadata presets the window offers (D277): `presets` by ID, each with its `set` of properties, its `label` (text \
                      or a dictionary of languages) and its `source` (`built-in`, `settings` or `project`); `diagnostics` says what could not \
                      be read. The shipped JSON first, then the engineer's `settings.json`, then `metadata_presets` of the active document's \
                      `mcadr-project.json`; an ID replaces the whole entry, `null` hides it. A preset is only a way to fill `edit_metadata.set`: \
                      its values are written into the model, no reference to the settings.",
        params: no_params,
        run: |s, _| Ok(crate::presets::metadata_presets(workspace::settings_path().as_deref(), s.project().as_deref())),
    },
    Command {
        name: "library",
        description: "The library's elements of a `level` (VISION §10; `sketch`, `material`, `rule`, `part` or `tool`, the punch press's): built in, then from `library/<level>` \
                      beside the program, then from `library/<level>` of the model's project (the nearest folder above the model \
                      file with `mcadr-project.json`); one of a name already listed takes its place. Each with its `source`, \
                      `group` (the subfolder of `library/<level>` it lives in; none at the top) and \
                      all but its geometry: a sketch element's `parameters` in the order they are asked, `presets` (typical values \
                      by name) and `anchors`; a material's `designation` and `density`; a rule's `kind`, `material`, `thickness` and \
                      `radius`, `k_factor`; a part's `kind`, `features`, `roles`, `anchor`, `axis` and `fit` (placed by a line, its length feeds the parameter), `thickness` and size series. `skipped`: files that are not elements, \
                      with why.",
        params: || json!({"type": "object", "properties": {"level": {"type": "string", "enum": library::LEVELS}}}),
        run: |s, p| {
            let level = p.get("level").and_then(Value::as_str).unwrap_or("sketch");
            let lib = library::load(level, s.project().as_deref());
            let list: Vec<Value> = lib
                .entries
                .iter()
                .map(|e| {
                    let mut v = json!({"source": e.source});
                    if let Some(g) = &e.group {
                        v["group"] = json!(g);
                    }
                    for (k, x) in e.element.as_object().into_iter().flatten().filter(|(k, _)| *k != "sketch" && *k != "group") {
                        v[k] = x.clone();
                    }
                    v
                })
                .collect();
            Ok(json!({"elements": list, "skipped": lib.skipped}))
        },
    },
    Command {
        name: "create_stamp",
        description: "Check the named section and boundary sketches with the sheet forming operation and return a part library definition.",
        params: || {
            json!({
                "type": "object",
                "properties": {"section": {"type": "string"}, "boundary": {"type": "string"}},
                "required": ["section", "boundary"],
                "additionalProperties": false
            })
        },
        run: |s, p| {
            let (part, _) = s.create_stamp(text(p, "section")?, text(p, "boundary")?)?;
            serde_json::to_value(part).map_err(|e| e.to_string())
        },
    },
    Command {
        name: "insert_stamp",
        description: "Form the named sheet body on a planar face using a self-contained library stamp. Optional `preset` selects a named size from `part`; its values override the part's defaults. Optional `values` override individual parameters in the embedded copy. Place it at face-sketch coordinates `at`, or on a named `point` in `sketch`. Quarter turns are counterclockwise from the face's positive X axis. Mirroring reflects across the stamp's local X axis.",
        params: stamp::params,
        run: Session::insert_stamp,
    },
    Command {
        name: "to_library",
        description: "Keep a piece of sketch feature `name` as a library element (D98): `select` names its curves (taken with \
                      their points) and points; the constraints and reference dimensions among them come along. `anchors`: \
                      its insertion points, one or two of its points (else the lowest, leftmost); with two, `fit` is `stretch` \
                      (along the axes, the default) or `align` (turned toward the second: a section of a chain). The model's \
                      parameters its dimensions name become the element's, with their values now, and so do the dimensions \
                      `ask` names (as `dimensions` of the reply lists them: `length l5` → its parameter name); `order` gives the order they are asked in (the rest follow). Saved as `element` (its name) \
                      with `description` to `path`, or else to `group` of `library/sketch` of the model's project (beside the program \
                      without one); an existing file is kept unless `replace`. `group`: the subfolder of `library/sketch` it lives in. \
                      The reply has the element and where it went.",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "select": {"type": "array", "items": {"type": "string"}, "minItems": 1},
                "element": {"type": "string"},
                "description": {"type": "string"},
                "order": {"type": "array", "items": {"type": "string"}},
                "anchors": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 2},
                "ask": {"type": "object", "additionalProperties": {"type": "string"}},
                "fit": {"type": "string", "enum": ["stretch", "align"]},
                "group": {"type": "string"},
                "path": {"type": "string"},
                "replace": {"type": "boolean"}
            }, "required": ["name", "select", "element"], "additionalProperties": false})
        },
        run: |s, p| {
            let name = text(p, "name")?;
            let element_name = text(p, "element")?;
            let Ok(Feature::Sketch(placed)) = s.value(name) else { return Err(format!("`{name}` is not a sketch that solves")) };
            let feature = serde_json::to_value(&s.graph.nodes()[s.find(name)? as usize].op).map_err(|e| e.to_string())?;
            let select: Vec<String> =
                p.get("select").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
            let sketch = &feature["sketch"];
            let curve = |n: &String| ["lines", "arcs", "circles", "beziers"].iter().any(|k| sketch[*k].get(n.as_str()).is_some());
            let of = |n: &String, section: &str| sketch[section].get(n.as_str()).is_some();
            if let Some(n) = select.iter().find(|n| !curve(n) && !of(n, "points") && !of(n, "groups") && !of(n, "patterns")) {
                return Err(format!("`select`: `{name}` has no point, curve, group or pattern `{n}` of its own"));
            }
            let (rest, groups): (Vec<String>, Vec<String>) = select.into_iter().partition(|n| !of(n, "groups"));
            let (rest, patterns): (Vec<String>, Vec<String>) = rest.into_iter().partition(|n| !of(n, "patterns"));
            let (curves, points): (Vec<String>, Vec<String>) = rest.into_iter().partition(curve);
            let params: BTreeMap<String, f64> =
                parameter_values(s.graph.parameters()).into_iter().filter_map(|(n, v)| v.ok().map(|v| (n, v))).collect();
            let taken = library::Selection { curves: &curves, points: &points, groups: &groups, patterns: &patterns };
            let mut element = library::extract(&feature, &placed.solved.points, taken, element_name, Some(&params)).ok_or("nothing to keep")?;
            for (label, n) in p.get("ask").and_then(Value::as_object).into_iter().flatten() {
                library::parametrize(&mut element, label, n.as_str().ok_or("`ask`: parameter names")?)?;
            }
            if let Some(d) = p.get("description").and_then(Value::as_str) {
                element["description"] = json!(d);
            }
            if let (Some(order), Some(list)) = (p.get("order").and_then(Value::as_array), element.get_mut("parameters").and_then(Value::as_array_mut))
            {
                let rank = |v: &Value| order.iter().position(|o| *o == v["name"]).unwrap_or(order.len());
                list.sort_by_key(rank);
            }
            if let Some(a) = p.get("anchors") {
                element["anchors"] = a.clone();
            }
            if let Some(f) = p.get("fit") {
                element["fit"] = f.clone();
            }
            library::check("sketch", &element)?;
            let path = match p.get("path").and_then(Value::as_str) {
                Some(x) => PathBuf::from(x),
                None => {
                    let dir = match p.get("group").and_then(Value::as_str) {
                        Some(g) => library::folder("sketch", s.path.as_deref())?.join(library::group_path(g)?),
                        None => library::folder("sketch", s.path.as_deref())?,
                    };
                    dir.join(library::file_name(element_name))
                }
            };
            if path.exists() && !p.get("replace").and_then(Value::as_bool).unwrap_or(false) {
                return Err(format!("{} exists: give `replace` to write over it", path.display()));
            }
            library::write(&path, &element)?;
            let dimensions: Vec<Value> = library::dimensions(&element).into_iter().map(|d| json!({"dimension": d.label, "value": d.value})).collect();
            Ok(json!({"element": element, "saved": path.display().to_string(), "dimensions": dimensions}))
        },
    },
    Command {
        name: "put_library",
        description: "Write library element `element` of `level` (D178): a new one, or in place of the one named `was` (renamed \
                      if its name differs; without `was`, the one of its own name). It goes into the file of the element it \
                      replaces, else into `group` of `library/<level>` of the model's project (beside the program without one). \
                      `group`: the subfolder of `library/<level>` it lives in, its names joined by `/`; an element of `was` in \
                      another folder is moved there. Materials \
                      are the enterprise's own, none built in: fill them in when the engineer asks, from the enterprise's \
                      standards. A material: `name` (as the engineer calls it: `08пс`, `Ст3 лист`), `designation` as written in \
                      the title block — a word, then a fraction `[over | under]`: the gauge and its standard over the bar, the \
                      grade and its standard under it, `{t}` where a part's thickness goes (`Лист [Б-ПН-{t} ГОСТ 19903-2015 | 08пс \
                      ГОСТ 16523-97]`), `density` in kg/m³ (for masses), `description`. Renamed, its rules follow. A rule (D179) is \
                      what a part is made by — every part has one: `name` (as the engineer calls it: `08пс 2 мм`), `material` \
                      (a material's name in the library), `kind`: `sheet` for sheet metal, with `thickness` in mm (the sheet's: \
                      its only place, a sheet part's feature has none) and inner bend `radius` in mm or as a formula of the \
                      thickness `t` (`t`, `1.5 * t`), both required, or `part` for an ordinary part (neither of them); `description`. The \
                      reply says where it went.",
        params: || {
            json!({"type": "object", "properties": {
                "level": {"type": "string", "enum": library::LEVELS},
                "element": {"type": "object"},
                "was": {"type": "string"},
                "group": {"type": "string"}
            }, "required": ["level", "element"], "additionalProperties": false})
        },
        run: |s, p| {
            let level = text(p, "level")?;
            let group = p.get("group").and_then(Value::as_str);
            let path = library::put(level, &p["element"], p.get("was").and_then(Value::as_str), group, s.project().as_deref())?;
            // A rule edited: the sheets made by it take its thickness (D193).
            if level == "rule" {
                s.rebuild();
            }
            Ok(json!({"saved": path.display().to_string()}))
        },
    },
    Command {
        name: "remove_library",
        description: "Remove library element `name` of `level`: its file, the most specific one (one of the same name from a less \
                      specific place shows again); a built-in element stays, and so does a material with rules. `group`: the \
                      subfolder of `library/<level>` it lives in — needed when two groups hold the name.",
        params: || {
            json!({"type": "object", "properties": {
                "level": {"type": "string", "enum": library::LEVELS},
                "name": {"type": "string"},
                "group": {"type": "string"}
            }, "required": ["level", "name"], "additionalProperties": false})
        },
        run: |s, p| {
            let level = text(p, "level")?;
            let path = library::delete(level, text(p, "name")?, p.get("group").and_then(Value::as_str), s.project().as_deref())?;
            if level == "rule" {
                s.rebuild();
            }
            Ok(json!({"removed": path.display().to_string()}))
        },
    },
    Command {
        name: "insert_element",
        description: "Insert a library element into sketch feature `name` as a copy (D98): its geometry, constraints and \
                      dimensions under new names, nothing tied to the library. `element`: a name from `library`, or an element \
                      object itself; `group`: the subfolder of `library/sketch` the named one lives in, when two groups hold \
                      the name. Parameter values: the element's, over them `preset`'s, over those `values` (a number, or an \
                      expression of the model's parameters); with a spot for each of two anchors of a stretched element, a parameter \
                      not given that a dimension holds alone is measured between the spots. `at`: a spot for the first anchor or for each, a point of the sketch \
                      by name (the anchor is made coincident with it) or `[x, y]`; two anchors stretch the element along the \
                      sketch's axes, or with `fit: align` turn it toward the second. `names`: element names that take the given \
                      free names (a section put in place of one removed keeps its name, and so what referred to it downstream). \
                      With a `preset`, the placed geometry is a sketch group named after it. `mirror`: placed reflected left-right \
                      about its first anchor; only the mirrored copy is placed, the original is not kept. \
                      `links`: the element's sockets (constraints reaching out of it, `perpendicular l5 ?`, as `library` lists \
                      them) completed by a point, line or curve of the sketch. The reply has the edit's result, `names`: each \
                      element name with the name it got, and `open_links`: the sockets left open.",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "element": {"oneOf": [{"type": "string"}, {"type": "object"}]},
                "group": {"type": "string"},
                "preset": {"type": "string"},
                "values": {"type": "object", "additionalProperties": {"oneOf": [{"type": "number"}, {"type": "string"}]}},
                "at": {"type": "array", "minItems": 1, "maxItems": 2,
                       "items": {"oneOf": [{"type": "string"}, {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2}]}},
                "names": {"type": "object", "additionalProperties": {"type": "string"}},
                "links": {"type": "object", "additionalProperties": {"type": "string"}},
                "construction": {"type": "boolean"},
                "mirror": {"type": "boolean"}
            }, "required": ["name", "element", "at"], "additionalProperties": false})
        },
        run: |s, p| {
            let name = text(p, "name")?;
            let mut element = match &p["element"] {
                Value::String(n) => {
                    let lib = library::load("sketch", s.project().as_deref());
                    let found = match p.get("group").and_then(Value::as_str) {
                        Some(g) => lib.get_in(Some(g), n).ok_or_else(|| format!("no element `{n}` in group `{g}` of the library"))?,
                        None => lib.one(n)?,
                    };
                    found.element.clone()
                }
                e => {
                    library::check("sketch", e)?;
                    e.clone()
                }
            };
            if p.get("mirror").and_then(Value::as_bool).unwrap_or(false) {
                element = library::mirrored(&element)?;
            }
            let Ok(Feature::Sketch(placed)) = s.value(name) else { return Err(format!("`{name}` is not a sketch that solves")) };
            let mut at = Vec::new();
            for spot in p.get("at").and_then(Value::as_array).into_iter().flatten() {
                at.push(match spot {
                    Value::String(n) => {
                        let q = placed.solved.points.get(n).ok_or_else(|| format!("`at`: `{name}` has no point `{n}`"))?;
                        library::Anchor { at: [q.x, q.y], point: Some(n.clone()) }
                    }
                    q => library::Anchor { at: serde_json::from_value(q.clone()).map_err(|e| format!("`at`: {e}"))?, point: None },
                });
            }
            let names: BTreeMap<String, String> = match p.get("names") {
                Some(n) => serde_json::from_value(n.clone()).map_err(|e| format!("`names`: {e}"))?,
                None => BTreeMap::new(),
            };
            let parameters = parameter_values(s.graph.parameters());
            let lookup = |n: &str| parameters.get(n).and_then(|v| v.as_ref().ok()).copied().ok_or_else(|| ExprError::Unknown(n.to_string()));
            let empty = Map::new();
            let given = p.get("values").and_then(Value::as_object).unwrap_or(&empty);
            let spots: Vec<[f64; 2]> = at.iter().map(|a| a.at).collect();
            let values = library::answers(&element, p.get("preset").and_then(Value::as_str), given, &spots, &lookup)?;
            let feature = serde_json::to_value(&s.graph.nodes()[s.find(name)? as usize].op).map_err(|e| e.to_string())?;
            let mut patch = SketchPatch::new(&feature);
            let construction = p.get("construction").and_then(Value::as_bool).unwrap_or(false);
            let renamed = library::place(
                &mut patch,
                &element,
                &values,
                &at,
                &names,
                library::Put { construction, group: p.get("preset").and_then(Value::as_str) },
                &lookup,
            )?;
            // Sockets completed now, by the names given; the rest stay open, listed in the reply.
            let mut open = Vec::new();
            let given = p.get("links").and_then(Value::as_object);
            let sockets = library::links(&element, &values, &renamed)?;
            if let Some(l) = given.into_iter().flat_map(|g| g.keys()).find(|l| !sockets.iter().any(|k| k.label == **l)) {
                return Err(format!("`links`: the element has no socket `{l}`"));
            }
            for link in sockets {
                match given.and_then(|g| g.get(&link.label)).and_then(Value::as_str) {
                    Some(target) if library::fits(placed, &link.kind, target) => patch.constrain(link.to(target)),
                    Some(target) => return Err(format!("`links`: `{}` takes a {}, `{target}` is not one in `{name}`", link.label, link.kind)),
                    None => open.push(link.shown),
                }
            }
            let mut params = patch.done().unwrap_or_default();
            params.insert("name".into(), json!(name));
            let mut reply = s.edit_sketch(name, None, &params)?;
            reply["names"] = json!(renamed);
            reply["open_links"] = json!(open);
            Ok(reply)
        },
    },
    Command {
        name: "rename_in_sketch",
        description: "Rename a point, line, arc, circle, reference dimension, group or projection of sketch feature `name` from `from` \
                      to `to`, everywhere it is used: the sketch's constraints and groups, a sheet's `start`, projections of it into other sketches                       (`element`). Names of faces made from the sketch \
                      change with it; faces, edges and vertices referred to downstream by ID are found again by their geometry, \
                      which a rename leaves as it was. The reply lists references it could not find again.",
        params: || {
            json!({"type": "object", "properties": {"name": {"type": "string"}, "from": {"type": "string"}, "to": {"type": "string"}},
                   "required": ["name", "from", "to"]})
        },
        run: |s, p| s.rename_in_sketch(text(p, "name")?, text(p, "from")?, text(p, "to")?),
    },
    Command {
        name: "remove",
        description: "Remove a feature that no other feature uses.",
        params: name_param,
        run: |s, p| {
            let ix = s.find(text(p, "name")?)?;
            // A mirror of the part goes back with its end, if the part goes on before it.
            let node = &s.graph.nodes()[ix as usize];
            if let Some(&back) = node.inputs.first().filter(|&&j| crate::levels::makes_body(&s.graph.nodes()[j as usize].op))
                && !matches!(node.op, Op::Mirror { .. })
            {
                let mirrors: Vec<NodeIx> = (0..s.graph.nodes().len() as NodeIx)
                    .filter(|&m| {
                        matches!(s.graph.nodes()[m as usize].op, Op::Mirror { .. }) && s.graph.nodes()[m as usize].inputs.first() == Some(&ix)
                    })
                    .collect();
                for m in mirrors {
                    let mut inputs = s.graph.nodes()[m as usize].inputs.clone();
                    inputs[0] = back;
                    s.graph.set_inputs(m, &inputs).map_err(|e| e.to_string())?;
                }
            }
            if let Some(user) = s.graph.nodes().iter().find(|n| n.inputs.contains(&ix)) {
                return Err(format!("`{}` uses it: remove or change that first", user.name));
            }
            let mut g = Graph::default();
            for (n, v) in s.graph.parameters() {
                g.set_parameter(n, v.clone()).map_err(|e| e.to_string())?;
            }
            for i in (0..s.graph.nodes().len() as NodeIx).filter(|&i| i != ix) {
                add_feature(&mut g, feature_json(&s.graph, i))?;
            }
            s.graph = g;
            Ok(s.rebuild())
        },
    },
    Command {
        name: "levels",
        description: "The model's parts and their variants (D152, D169). The root is a multi-body part, the product's base: its \
                      bodies are the parts, each keyed by the feature that began it (`parts`: key, name, variant chosen, visible); \
                      `environment`: its turned copies of parts (key, name, the part it copies, visible). \
                      Variants are levels below the root, each of a part: with its parent, depth, part, what it sets otherwise; \
                      `active` the one worked in. A level holds only what differs from its parent; a change to the parent reaches \
                      every level below. `sets`: the product's variants by name, `set` the one the product is as now.",
        params: no_params,
        run: |s, _| Ok(s.levels()),
    },
    Command {
        name: "add_level",
        description: "Add variant `name` of part `part` (the feature that began its body) below `parent` (a variant of that part; \
                      left out or null: the root), the same as it to begin with, and work in it. Commands then change it: `set_parameter` gives a parameter another value, `edit` and \
                      `edit_sketch` change an inherited feature (sketch holes added, a size changed), `add` adds its own features. \
                      Inherited features and parameters cannot be removed in it.",
        params: || {
            json!({"type": "object", "properties": {"name": {"type": "string"}, "parent": {"type": ["string", "null"]}, "part": {"type": "string"}},
                   "required": ["name"]})
        },
        run: |s, p| {
            let parent = p.get("parent").and_then(Value::as_str);
            s.doc.add_level(text(p, "name")?, parent, p.get("part").and_then(Value::as_str))?;
            s.activate(Some(text(p, "name")?.to_string()))
        },
    },
    Command {
        name: "remove_level",
        description: "Remove level `name`, if no level is below it; the root is worked in if it was.",
        params: name_param,
        run: |s, p| {
            let name = text(p, "name")?;
            s.doc.remove_level(name)?;
            if s.active.as_deref() == Some(name) {
                return s.activate(None);
            }
            Ok(s.levels())
        },
    },
    Command {
        name: "activate",
        description: "Work in level `level` (null: the root): commands then change it, `inspect` lists its features.",
        params: || json!({"type": "object", "properties": {"level": {"type": ["string", "null"]}}, "required": ["level"]}),
        run: |s, p| s.activate(p.get("level").and_then(Value::as_str).map(String::from)),
    },
    Command {
        name: "flats",
        description: "The flat blanks of the parts the level worked in makes (the root: every part; a variant: its part): feature, side \
                      (`front`: seen from where a sketch on XY is, `back`), K-factor, and size, pieces and bend lines, or why the body \
                      is no sheet.",
        params: no_params,
        run: |s, _| Ok(s.flats_report()),
    },
    Command {
        name: "nest",
        description: "Nest the sheet-metal bodies of the level worked in onto sheets by nesting profile `profile`, JSON file \
                      `profile_path`, or named profile `profile_name` from `settings.json` (empty string uses the active profile; \
                      give exactly one), writing DXF under directory `out` (one `group-N` folder per material and \
                      thickness) and a JSON report to `report`. `counts` maps a part id to a non-negative integer (default 1); \
                      unknown ids and invalid counts are errors. Returns `groups` with material, thickness, report and DXF paths.",
        params: || {
            json!({
                "type": "object",
                "properties": {
                    "profile": {"type": "object"},
                    "profile_path": {"type": "string"},
                    "profile_name": {"type": "string"},
                    "settings_path": {"type": "string"},
                    "dxf_dir": {"type": "string"},
                    "counts": {"type": "object", "additionalProperties": {"type": "integer", "minimum": 0}},
                    "out": {"type": "string"},
                    "report": {"type": "string"}
                },
                "oneOf": [{"required": ["profile"]}, {"required": ["profile_path"]}, {"required": ["profile_name"]}],
                "additionalProperties": false
            })
        },
        run: |s, p| s.nest_command(p),
    },
    Command {
        name: "set_flat",
        description: "How body `feature` is laid flat: `back` (true: seen from the other side), `k_factor` (a number or a formula; 0.5 \
                      by default; a part's sheet rule with a `k_factor` overrides it; cuts on bends take the same), plus optional named \
                      orientations (`active_orientation`, `save_orientation`: {name, orientation}, `delete_orientation`), manual \
                      `bend_orders`, per-bend `bend_overrides`, and part-level bending `rules`. Saved with the model.",
        params: || {
            json!({
                "type": "object",
                "properties": {
                    "feature": {"type": "string"},
                    "back": {"type": "boolean"},
                    "k_factor": {"type": ["number", "string"]},
                    "active_orientation": {"type": ["string", "null"]},
                    "save_orientation": {
                        "type": "object",
                        "properties": {
                            "name": {"type": "string"},
                            "orientation": {"type": "object"},
                            "activate": {"type": "boolean"}
                        },
                        "required": ["name", "orientation"]
                    },
                    "delete_orientation": {"type": "string"},
                    "bend_orders": {
                        "type": ["object", "null"],
                        "additionalProperties": {"type": "integer", "minimum": 1}
                    },
                    "bend_overrides": {
                        "type": ["object", "null"],
                        "additionalProperties": schemars::schema_for!(mcadr_bends::BendMetadataOverride)
                    },
                    "rules": {
                        "type": ["array", "null"],
                        "items": schemars::schema_for!(mcadr_bends::BendRule)
                    }
                },
                "required": ["feature"]
            })
        },
        run: |s, p| {
            let feature = text(p, "feature")?;
            if s.graph.find(feature).is_none() {
                return Err(format!("no feature named `{feature}`"));
            }
            let mut set = s.doc.flats.get(feature).cloned().unwrap_or_default();
            if let Some(b) = p.get("back") {
                let back = b.as_bool().ok_or("`back` must be true or false")?;
                set.back = back;
                if let Some(ref active_name) = set.active_orientation
                    && let Some(o) = set.orientations.get_mut(active_name)
                {
                    o.flip = back;
                }
            }
            if let Some(k) = p.get("k_factor") {
                set.k_factor = serde_json::from_value(k.clone()).map_err(|e| format!("k_factor: {e}"))?;
            }
            if let Some(save) = p.get("save_orientation") {
                let name = save
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .ok_or("`save_orientation.name` must be a non-empty string")?;
                let orientation: mcadr_ops::FlatOrientation =
                    serde_json::from_value(save.get("orientation").cloned().ok_or("missing `save_orientation.orientation`")?)
                        .map_err(|e| format!("save_orientation.orientation: {e}"))?;
                let activate = save.get("activate").and_then(Value::as_bool).unwrap_or(true);
                set.back = orientation.flip;
                set.orientations.insert(name.to_string(), orientation);
                if activate {
                    set.active_orientation = Some(name.to_string());
                }
            }
            if let Some(del) = p.get("delete_orientation") {
                let name = del.as_str().ok_or("`delete_orientation` must be a string")?;
                set.orientations.remove(name);
                if set.active_orientation.as_deref() == Some(name) {
                    set.active_orientation = None;
                }
            }
            if let Some(active) = p.get("active_orientation") {
                if active.is_null() {
                    set.active_orientation = None;
                } else {
                    let name = active.as_str().ok_or("`active_orientation` must be a string or null")?;
                    if !set.orientations.contains_key(name) {
                        return Err(format!("no saved orientation named `{name}`"));
                    }
                    set.active_orientation = Some(name.to_string());
                    if let Some(o) = set.orientations.get(name) {
                        set.back = o.flip;
                    }
                }
            }
            if let Some(orders) = p.get("bend_orders") {
                if orders.is_null() {
                    set.bend_orders.clear();
                } else {
                    let map = orders.as_object().ok_or("`bend_orders` must be an object or null")?;
                    let mut parsed = BTreeMap::new();
                    for (face_id, val) in map {
                        let n = val
                            .as_u64()
                            .and_then(|v| u32::try_from(v).ok())
                            .filter(|&v| v >= 1)
                            .ok_or_else(|| format!("`bend_orders.{face_id}` must be an integer >= 1"))?;
                        parsed.insert(face_id.clone(), n);
                    }
                    set.bend_orders = parsed;
                }
            }
            if let Some(overrides) = p.get("bend_overrides") {
                if overrides.is_null() {
                    set.bend_overrides.clear();
                } else {
                    let map = overrides.as_object().ok_or("`bend_overrides` must be an object or null")?;
                    let mut parsed = BTreeMap::new();
                    for (face_id, val) in map {
                        let ov: mcadr_bends::BendMetadataOverride =
                            serde_json::from_value(val.clone()).map_err(|e| format!("`bend_overrides.{face_id}`: {e}"))?;
                        if !ov.is_empty() {
                            parsed.insert(face_id.clone(), ov);
                        }
                    }
                    set.bend_overrides = parsed;
                }
            }
            if let Some(rules) = p.get("rules") {
                if rules.is_null() {
                    set.rules.clear();
                } else {
                    let parsed: Vec<mcadr_bends::BendRule> = serde_json::from_value(rules.clone()).map_err(|e| format!("`rules`: {e}"))?;
                    set.rules = parsed;
                }
            }
            if set.is_default() {
                s.doc.flats.remove(feature);
            } else {
                s.doc.flats.insert(feature.to_string(), set);
            }
            // A sheet whose rule gives no K lays its cuts at the blank's (see `Doc::built`).
            s.rebuild();
            Ok(s.flats_report())
        },
    },
    Command {
        name: "choose",
        description: "Variant `level` is the one of its part that goes into the product: the view of the whole model shows it, \
                      `product` lists it; `part` with no `level`: the root's own. Saved with the model.",
        params: || json!({"type": "object", "properties": {"level": {"type": ["string", "null"]}, "part": {"type": "string"}}}),
        run: |s, p| {
            s.doc.choose(p.get("level").and_then(Value::as_str), p.get("part").and_then(Value::as_str))?;
            Ok(s.levels())
        },
    },
    Command {
        name: "show",
        description: "Part `part` (the feature that began its body), or a turned copy of a part, shown in the product (`visible`: true) or hidden: the view of the whole model and around a part \
                      leaves hidden parts out (the part worked in is always shown). Saved with the model.",
        params: || json!({"type": "object", "properties": {"part": {"type": "string"}, "visible": {"type": "boolean"}}, "required": ["part", "visible"]}),
        run: |s, p| {
            let visible = p.get("visible").and_then(Value::as_bool).ok_or("`visible` must be true or false")?;
            s.doc.show(text(p, "part")?, visible)?;
            Ok(s.levels())
        },
    },
    Command {
        name: "set_part",
        description: "Body `body` (the feature that began it) as a part: `name` its name (null: the feature's), `part` false: no part \
                      (an envelope, a surface to cut by; not in the product's list, no flat), true: a part again. `rule`: a library \
                      rule (`library` with level `rule`) of the part's kind, its material the part's; null: none, a part of no \
                      material. With `level`, a variant of the part takes that rule instead (null: its parent's). Saved with the model.",
        params: || {
            json!({"type": "object", "properties": {
                "body": {"type": "string"}, "name": {"type": ["string", "null"]}, "part": {"type": "boolean"}, "rule": {"type": ["string", "null"]}
            }, "required": ["body"]})
        },
        run: |s, p| {
            let body = text(p, "body")?;
            if !crate::levels::bodies(&s.doc.root).iter().any(|(b, _)| b == body) {
                return Err(format!("no body begun by `{body}` in the root"));
            }
            if let Some(r) = p.get("rule") {
                s.set_rule(body, r.as_str().map(String::from))?;
            }
            let rule = p.contains_key("rule");
            let mut entry = s.doc.parts.get(body).cloned().unwrap_or(Some(crate::levels::PartInfo::default()));
            if let Some(n) = p.get("name") {
                let n = n.as_str().unwrap_or_default().trim();
                let mut e = entry.unwrap_or_default();
                e.name = (!n.is_empty()).then(|| n.to_string());
                entry = Some(e);
            }
            if let Some(part) = p.get("part") {
                let part = part.as_bool().ok_or("`part` must be true or false")?;
                entry = if part { Some(entry.unwrap_or_default()) } else { None };
            }
            s.doc.put_part(body, entry);
            // A sheet's thickness is its rule's (D193).
            if rule {
                s.rebuild();
            }
            Ok(s.levels())
        },
    },
    Command {
        name: "save_set",
        description: "The product as it is now (each part's variant chosen, the parts hidden) kept as set `name` (D169): a product \
                      variant, switched to at once by `apply_set`. A set of that name is replaced. Saved with the model.",
        params: name_param,
        run: |s, p| {
            s.doc.save_set(text(p, "name")?)?;
            Ok(s.levels())
        },
    },
    Command {
        name: "apply_set",
        description: "The product as set `name` has it: each part in the set's variant, the set's parts hidden.",
        params: name_param,
        run: |s, p| {
            s.doc.apply_set(text(p, "name")?)?;
            Ok(s.levels())
        },
    },
    Command {
        name: "remove_set",
        description: "Remove set `name`; the product stays as it is.",
        params: name_param,
        run: |s, p| {
            let name = text(p, "name")?;
            s.doc.sets.remove(name).ok_or_else(|| format!("no set `{name}`"))?;
            Ok(s.levels())
        },
    },
    Command {
        name: "product",
        description: "The product: each part in its chosen variant (`choose`; null: the root's own), with its body (volume, centre of mass), \
                      its `rule` there, the rule's `material` and the part's `mass` in kg (null: no rule, or the library lacks what it \
                      needs; `rule_missing`: the rule is not in the library).",
        params: no_params,
        run: |s, _| {
            let rules = library::load("rule", s.project().as_deref());
            let materials = library::load("material", s.project().as_deref());
            let parts: Vec<Value> = s
                .product()
                .into_iter()
                .map(|(part, level, bodies)| {
                    let mut volume = 0.0;
                    let out: Vec<Value> = match bodies {
                        Ok(b) => b
                            .iter()
                            .filter_map(|(n, v)| v.body().map(|b| (n, b.mass_properties())))
                            .map(|(n, m)| {
                                volume += m.volume;
                                json!({"name": n, "volume": m.volume, "centroid": m.centroid})
                            })
                            .collect(),
                        Err(e) => vec![json!({"error": e})],
                    };
                    let mut v = json!({"part": part, "name": s.doc.part_name(&part), "level": level, "visible": !s.doc.hidden.contains(&part), "bodies": out});
                    rule_report(&mut v, s.doc.rule(&part, level.as_deref()), &rules, &materials, volume);
                    v
                })
                .collect();
            Ok(json!({ "parts": parts }))
        },
    },
    Command {
        name: "revert",
        description: "In the level worked in, a parent's feature `feature` or parameter `parameter` as the parent has it again: \
                      what the level changed in it dropped.",
        params: || json!({"type": "object", "properties": {"feature": {"type": "string"}, "parameter": {"type": "string"}}}),
        run: |s, p| {
            let level = s.active.clone().ok_or("the root has no parent to go back to: work in a level")?;
            let (feature, parameter) = (p.get("feature").and_then(Value::as_str), p.get("parameter").and_then(Value::as_str));
            if feature.is_none() && parameter.is_none() {
                return Err("give `feature` or `parameter`".into());
            }
            s.doc.revert(&level, feature, parameter)?;
            s.activate(Some(level))
        },
    },
    Command {
        name: "undo",
        description: "Go back one change of the model: one command, whatever it changed.",
        params: no_params,
        run: |s, _| s.step(true),
    },
    Command { name: "redo", description: "Make a change undone again.", params: no_params, run: |s, _| s.step(false) },
    Command {
        name: "inspect",
        description: "The feature history with each feature's status: volume, element counts and hash, or why it failed; \
                      `warnings` of a feature built but worth a word (a cut of sheet metal near a bend: `code`, numbers, \
                      `message`); `modified`: whether the model differs from its file as last opened or saved.",
        params: no_params,
        run: |s, _| Ok(s.inspect()),
    },
    Command {
        name: "mass_properties",
        description: "Volume, surface area, centre of mass and bounding box of a feature's body.",
        params: name_param,
        run: |s, p| {
            let m = s.body(text(p, "name")?)?.mass_properties();
            Ok(json!({"volume": m.volume, "area": m.area, "centroid": m.centroid, "min": m.min, "max": m.max}))
        },
    },
    Command {
        name: "query_faces",
        description: "Faces of a feature's body with their stable IDs and areas: a plane face with its unit normal and offset and \
                      the axes a sketch on it has (`sketch_axes`: its origin, X and Y in the model: a point (u, v) of the sketch is \
                      origin + u·X + v·Y), a \
                      cylindrical one with its axis, radius and whether it is convex (a boss) or not (a hole). With `normal`, only \
                      plane faces facing that direction within `tolerance_deg` (default 0.01°).",
        params: || {
            json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "normal": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
                "tolerance_deg": {"type": "number", "minimum": 0}
            }, "required": ["name"]})
        },
        run: |s, p| {
            let want = match p.get("normal") {
                Some(v) => Some(serde_json::from_value::<Vec3>(v.clone()).map_err(|e| format!("normal: {e}"))?),
                None => None,
            };
            let cos_tol = libm::cos(p.get("tolerance_deg").and_then(Value::as_f64).unwrap_or(0.01).to_radians());
            let b = s.body(text(p, "name")?)?;
            let unit = |v: Vec3| v * (1.0 / v.dot(v).sqrt());
            let faces: Vec<Value> = b
                .faces()
                .iter()
                .enumerate()
                .filter(|(_, f)| want.is_none_or(|w| f.surface.plane().is_some_and(|p| unit(p.normal).dot(unit(w)) >= cos_tol)))
                .map(|(i, f)| {
                    let (id, area) = (format!("{:?}", f.id), b.face_area(i as Ix));
                    match f.surface {
                        Surface::Plane(p) => {
                            let n = unit(p.normal);
                            // The axes of a sketch on it: where its (0, 0) is and where X and Y go.
                            let axes = mcadr_ops::face_plane(b, &id).and_then(|q| q.axes()).ok();
                            let sketch = axes.map(|[o, x, y, _]| json!({"origin": o, "x": x, "y": y}));
                            json!({"id": id, "normal": n, "offset": n.dot(p.origin), "area": area, "sketch_axes": sketch})
                        }
                        Surface::Cylinder(c) => {
                            json!({"id": id, "cylinder": {"origin": c.origin, "axis": c.axis, "radius": c.radius, "convex": c.convex}, "area": area})
                        }
                        // `radius` at `origin`, growing by `slope` per unit along `axis`.
                        Surface::Cone(c) => {
                            json!({"id": id, "cone": {"origin": c.origin, "axis": c.axis, "radius": c.radius, "slope": c.slope, "convex": c.convex}, "area": area})
                        }
                        // A sphere when `major` is zero.
                        Surface::Torus(t) => {
                            json!({"id": id, "torus": {"center": t.center, "axis": t.axis, "major": t.major, "minor": t.minor, "convex": t.convex}, "area": area})
                        }
                        // A wall of a cut through a rolled sheet: its piece in the sheet's development.
                        Surface::Bicubic(p) => json!({"id": id, "bicubic": p.points, "area": area}),
                        Surface::CubicWall(w) => json!({"id": id, "cubic_wall": w.edges.map(|c| c.points), "area": area}),
                        Surface::Wall(w) => {
                            let arc = w.arc.map(|a| json!({"center": a.center, "ccw": a.ccw}));
                            json!({"id": id, "wall": {"axis": w.dev.axis, "neutral_radius": w.dev.neutral, "from": w.from, "to": w.to, "arc": arc}, "area": area})
                        }
                    }
                })
                .collect();
            Ok(json!({"count": faces.len(), "faces": faces}))
        },
    },
    Command {
        name: "query_edges",
        description: "Edges of a feature's body with their stable IDs, to project into a sketch: each runs from its lower-ID vertex \
                      (`from`, a sketch projection's `<name>.start`) to the other (`to`), with the vertices' IDs and points; an arc \
                      with its centre, axis and radius, or a cubic with its control points. With `face` (an ID from query_faces), only that face's edges, loop by loop.",
        params: || json!({"type": "object", "properties": {"name": {"type": "string"}, "face": {"type": "string"}}, "required": ["name"]}),
        run: |s, p| {
            let b = s.body(text(p, "name")?)?;
            let edges: Vec<Ix> = match p.get("face").and_then(Value::as_str) {
                None => (0..b.edges().len() as Ix).collect(),
                Some(id) => {
                    let f = u128::from_str_radix(id, 16)
                        .ok()
                        .and_then(|id| b.faces().binary_search_by_key(&id, |f| f.id.0).ok())
                        .ok_or_else(|| format!("no face `{id}` in `{}`", text(p, "name").unwrap_or_default()))?;
                    b.face_loops(f as Ix).flat_map(|l| b.loop_half_edges(l)).map(|h| b.half_edges()[h as usize].edge).collect()
                }
            };
            let vertex = |v: Ix| json!({"id": format!("{:?}", b.vertices()[v as usize].id), "point": b.point(v)});
            let list: Vec<Value> = edges
                .iter()
                .map(|&e| {
                    let edge = &b.edges()[e as usize];
                    let (from, to) = (b.half_edges()[edge.half as usize].origin, b.half_edges()[b.next(edge.half) as usize].origin);
                    let mut j = json!({"id": format!("{:?}", edge.id), "from": vertex(from), "to": vertex(to)});
                    match b.edge_curve(edge) {
                        Some(Curve::Arc(a)) => j["arc"] = json!({"center": a.center, "axis": a.axis, "radius": a.radius}),
                        Some(Curve::Cubic(c)) => j["cubic"] = json!(c.points),
                        Some(Curve::Rolled { .. }) => j["rolled"] = json!(true),
                        None => {}
                    }
                    j
                })
                .collect();
            Ok(json!({"count": list.len(), "edges": list}))
        },
    },
];

fn no_params() -> Value {
    json!({"type": "object", "properties": {}})
}

fn name_param() -> Value {
    json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]})
}

/// Said when a component is added without what places it: the definition of the tool and where
/// it goes.
const COMPONENT_REQUIRED: &str = "a component needs `part` (the definition of the tool: its features and roles) and `placements` \
                                  (where it goes: at least one point or line of the sketch)";

/// What a component given as `p` must have (D260): a `part` that is a part of the library, and
/// `placements`, each a point or a line of a sketch it names. The definition is checked as the
/// library checks it; its body is built when the model is.
fn component_of(p: &Map<String, Value>) -> Result<(), String> {
    let def = library::part_definition(p.get("part").ok_or(COMPONENT_REQUIRED)?).map_err(|e| format!("`part`: {e}"))?;
    def.validate().map_err(|e| format!("`part`: {e}"))?;
    match p.get("placements").and_then(Value::as_array) {
        Some(a) if !a.is_empty() => a.iter().try_for_each(placement_of),
        _ => Err(COMPONENT_REQUIRED.into()),
    }
}

/// What a placement given as `v` must have: `placement` `point` or `line`; a point one of a `point`
/// of the sketch or `at` [x, y], exactly one; a line a `line` of the sketch.
fn placement_of(v: &Value) -> Result<(), String> {
    match v.get("placement").and_then(Value::as_str) {
        Some("point") => {
            let point = v.get("point").and_then(Value::as_str).is_some();
            // `at` is `[x, y]`, each a number or an expression of the part's parameters.
            let num = |v: &Value| v.is_number() || v.is_string();
            let at = matches!(v.get("at").and_then(Value::as_array).map(std::vec::Vec::as_slice), Some([x, y]) if num(x) && num(y));
            if point == at { Err("a point placement is a `point` of the sketch or `at` [x, y], exactly one".into()) } else { Ok(()) }
        }
        Some("line") if v.get("line").and_then(Value::as_str).is_some() => Ok(()),
        Some("line") => Err("a line placement is a `line` of the sketch".into()),
        _ => Err("a placement is `point` or `line`".into()),
    }
}

/// A feature object: the operation's generated schema plus `name` and `inputs`.
fn feature_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"name": {"type": "string"}, "inputs": {"type": "array", "items": {"type": "string"}},
                       "enabled": {"type": ["boolean", "number", "string"], "description": "Off (false, 0 or a formula coming to 0): the feature passes its first input on unchanged"},
                       "metadata": {"type": "object", "additionalProperties": true}},
        "required": ["name", "op"],
        "allOf": [schemars::schema_for!(Op)]
    })
}

/// Sets `rule`, `material` and `mass` (kg, from `volume` in mm³) of a part in `v`, null where the
/// library lacks what they need or the part has no body; `rule_missing` when it lacks the rule.
fn rule_report(v: &mut Value, rule: Option<String>, rules: &library::Library, materials: &library::Library, volume: f64) {
    let found = rule.as_deref().and_then(|r| rules.get(r));
    let material = found.and_then(|r| r.element["material"].as_str());
    let density = material.and_then(|m| materials.get(m)).and_then(|m| m.element["density"].as_f64());
    if rule.is_some() && found.is_none() {
        v["rule_missing"] = json!(true);
    }
    v["mass"] = json!(density.filter(|_| volume > 0.0).map(|d| volume * d * 1e-9));
    v["material"] = json!(material);
    v["rule"] = json!(rule);
}

fn drawing_annotation(p: &Map<String, Value>, key: &str) -> Result<DrawingAnnotation, String> {
    serde_json::from_value(p.get(key).cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid drawing {key}: {e}"))
}

fn text<'p>(p: &'p Map<String, Value>, key: &str) -> Result<&'p str, String> {
    p.get(key).and_then(Value::as_str).ok_or_else(|| format!("`{key}` must be a string"))
}

fn component_scope(p: &Map<String, Value>) -> Result<Option<&str>, String> {
    p.get("component").map(|_| text(p, "component")).transpose()
}

fn apply_sketch_patch(op: &mut Op, name: &str, p: &Map<String, Value>) -> Result<Vec<String>, String> {
    if !matches!(op, Op::Sketch { .. }) {
        return Err(format!("`{name}` is not a sketch"));
    }
    let Ok(Value::Object(mut fields)) = serde_json::to_value(&*op) else { return Err("unreadable feature".into()) };
    let also = patch_sketch(&mut fields, p)?;
    *op = serde_json::from_value(Value::Object(fields)).map_err(|e| e.to_string())?;
    op.normalize_metadata().map_err(|e| format!("`{name}`: {e}"))?;
    Ok(also)
}

struct SketchDxfPatch {
    params: Map<String, Value>,
    points: usize,
    lines: usize,
    arcs: usize,
    circles: usize,
    skipped: usize,
}

enum ImportedCurve {
    Line(usize, usize, Option<String>),
    Arc { center: usize, from: usize, to: usize, layer: Option<String> },
    Circle { center: usize, diameter: f64, layer: Option<String> },
}

/// Point index of a welded position: the first existing point within `CONNECT_TOL`, or a new one.
fn weld_point(positions: &mut Vec<Vec2>, p: Vec2) -> usize {
    for (i, &q) in positions.iter().enumerate() {
        if libm::hypot(p.x - q.x, p.y - q.y) <= mcadr_nest::CONNECT_TOL {
            return i;
        }
    }
    positions.push(p);
    positions.len() - 1
}

/// Builds an `edit_sketch` patch from loose DXF geometry: welded points and `dxf_p*`, `dxf_l*`,
/// `dxf_a*`, `dxf_c*` names clear of the sketch's existing names. When `target_layer` is `Some`,
/// every imported curve is placed on that layer; otherwise DXF layer names and ACI colors are
/// preserved into `sketch.layers`.
fn sketch_patch_from_dxf(feature: &Value, dxf: &mcadr_nest::DxfGeometry, target_layer: Option<&str>) -> SketchDxfPatch {
    let fixed_layer = target_layer.filter(|l| !l.is_empty() && *l != mcadr_sketch::DEFAULT_LAYER).map(String::from);
    let curve_layer = |dxf_layer: &str| -> Option<String> {
        if target_layer.is_some() {
            return fixed_layer.clone();
        }
        let name = dxf_layer.trim();
        (!name.is_empty() && name != mcadr_sketch::DEFAULT_LAYER).then(|| name.to_string())
    };
    let mut positions: Vec<Vec2> = Vec::new();
    let mut curves: Vec<ImportedCurve> = Vec::new();
    let mut skipped = 0usize;
    for (dxf_layer, piece) in &dxf.pieces {
        let layer = curve_layer(dxf_layer);
        match *piece {
            FlatPiece::Line(a, b) => {
                let a = weld_point(&mut positions, a);
                let b = weld_point(&mut positions, b);
                if a == b {
                    skipped += 1;
                } else {
                    curves.push(ImportedCurve::Line(a, b, layer));
                }
            }
            FlatPiece::Arc { center, radius, start, end } => {
                if radius <= mcadr_nest::CONNECT_TOL {
                    skipped += 1;
                    continue;
                }
                let (sin_s, cos_s) = libm::sincos(start);
                let from = Vec2::new(center.x + radius * cos_s, center.y + radius * sin_s);
                let (sin_e, cos_e) = libm::sincos(end);
                let to = Vec2::new(center.x + radius * cos_e, center.y + radius * sin_e);
                let c = weld_point(&mut positions, center);
                let f = weld_point(&mut positions, from);
                let t = weld_point(&mut positions, to);
                if c == f || c == t || f == t {
                    skipped += 1;
                } else {
                    curves.push(ImportedCurve::Arc { center: c, from: f, to: t, layer });
                }
            }
            FlatPiece::Circle { center, radius } => {
                let c = weld_point(&mut positions, center);
                curves.push(ImportedCurve::Circle { center: c, diameter: 2.0 * radius, layer });
            }
            FlatPiece::Polyline(_) | FlatPiece::Spline { .. } => skipped += 1,
        }
    }
    let mut patch = SketchPatch::new(feature);
    let existing_layers = feature["sketch"]["layers"].as_object();
    if target_layer.is_none() {
        for (layer_name, info) in &dxf.layers {
            if layer_name == mcadr_sketch::DEFAULT_LAYER && info.color.is_none() {
                continue;
            }
            if existing_layers.is_some_and(|m| m.contains_key(layer_name)) {
                continue;
            }
            let mut def = Map::new();
            if let Some(rgb) = info.color {
                def.insert("color".into(), json!(rgb));
            }
            patch.set("layers", layer_name, Value::Object(def));
        }
    } else if let Some(l) = &fixed_layer
        && existing_layers.is_none_or(|m| !m.contains_key(l))
    {
        patch.set("layers", l, json!({}));
    }
    let mut point_names: Vec<Option<String>> = vec![None; positions.len()];
    let (mut lines, mut arcs, mut circles) = (0usize, 0usize, 0usize);
    for curve in curves {
        match curve {
            ImportedCurve::Line(a, b, layer) => {
                let from = imported_point(&mut patch, &mut point_names, &positions, a, "dxf_p");
                let to = imported_point(&mut patch, &mut point_names, &positions, b, "dxf_p");
                let name = patch.fresh("dxf_l");
                let mut v = json!({"from": from, "to": to});
                if let Some(l) = layer {
                    v["layer"] = json!(l);
                }
                patch.set("lines", &name, v);
                lines += 1;
            }
            ImportedCurve::Arc { center, from, to, layer } => {
                let center = imported_point(&mut patch, &mut point_names, &positions, center, "dxf_p");
                let from = imported_point(&mut patch, &mut point_names, &positions, from, "dxf_p");
                let to = imported_point(&mut patch, &mut point_names, &positions, to, "dxf_p");
                let name = patch.fresh("dxf_a");
                let mut v = json!({"center": center, "from": from, "to": to});
                if let Some(l) = layer {
                    v["layer"] = json!(l);
                }
                patch.set("arcs", &name, v);
                arcs += 1;
            }
            ImportedCurve::Circle { center, diameter, layer } => {
                let center = imported_point(&mut patch, &mut point_names, &positions, center, "dxf_p");
                let name = patch.fresh("dxf_c");
                let mut v = json!({"center": center, "diameter": diameter});
                if let Some(l) = layer {
                    v["layer"] = json!(l);
                }
                patch.set("circles", &name, v);
                circles += 1;
            }
        }
    }
    let points = point_names.iter().filter(|n| n.is_some()).count();
    let params = patch.done().unwrap_or_default();
    SketchDxfPatch { params, points, lines, arcs, circles, skipped }
}

fn imported_point(patch: &mut SketchPatch, names: &mut [Option<String>], positions: &[Vec2], index: usize, prefix: &str) -> String {
    if let Some(name) = &names[index] {
        return name.clone();
    }
    let name = patch.fresh(prefix);
    let p = positions[index];
    patch.set("points", &name, json!([p.x, p.y]));
    names[index] = Some(name.clone());
    name
}

struct PdfImportParams<'a> {
    page: Option<u32>,
    layer: Option<&'a str>,
    use_underlay: bool,
    crop: Option<[u32; 4]>,
    min_stroke_mm: Option<f64>,
    max_stroke_mm: Option<f64>,
    group_by_style: bool,
    round_step_mm: Option<f64>,
}

struct SketchPdfPatch {
    params: Map<String, Value>,
    points: usize,
    lines: usize,
    arcs: usize,
    circles: usize,
    beziers: usize,
    skipped: usize,
    layers: Vec<String>,
}

struct CurvePrefixes {
    point: &'static str,
    line: &'static str,
    arc: &'static str,
    circle: &'static str,
    bezier: &'static str,
}

const PDF_PREFIXES: CurvePrefixes = CurvePrefixes { point: "pdf_p", line: "pdf_l", arc: "pdf_a", circle: "pdf_c", bezier: "pdf_b" };
const TRACE_PREFIXES: CurvePrefixes = CurvePrefixes { point: "tr_p", line: "tr_l", arc: "tr_a", circle: "tr_c", bezier: "tr_b" };

struct TraceUnderlayParams<'a> {
    path: Option<&'a Path>,
    layer: Option<&'a str>,
    width_px: Option<f64>,
    width_tol_pct: Option<f64>,
    /// `None` keeps metadata value; `Some(None)` clears color filter; `Some(Some(rgb))` sets it.
    color: Option<Option<[u8; 3]>>,
    color_tol: Option<u8>,
    luma_threshold: Option<u8>,
    fit_tol_mm: Option<f64>,
    round_step_mm: Option<f64>,
    region: mcadr_trace::TraceRegion,
}

struct UnderlayMeta {
    file: Option<String>,
    width_px: u32,
    height_px: u32,
    scale: f64,
    center: [f64; 2],
    rotation_deg: f64,
    crop: Option<[u32; 4]>,
    page: Option<u32>,
    dpi: Option<u16>,
}

struct SketchTracePatch {
    params: Map<String, Value>,
    points: usize,
    lines: usize,
    arcs: usize,
    circles: usize,
    beziers: usize,
    skipped: usize,
}

enum ImportedVectorCurve {
    Line(usize, usize, Option<String>),
    Arc { center: usize, from: usize, to: usize, layer: Option<String> },
    Circle { center: usize, diameter: f64, layer: Option<String> },
    Bezier { from: usize, c1: usize, c2: usize, to: usize, layer: Option<String> },
}

fn parse_optional_bool(p: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or_else(|| format!("expected boolean `{key}`")),
    }
}

fn parse_optional_u8(p: &Map<String, Value>, key: &str) -> Result<Option<u8>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().and_then(|n| u8::try_from(n).ok()).map(Some).ok_or_else(|| format!("expected integer 0..=255 for `{key}`")),
    }
}

fn parse_optional_u32(p: &Map<String, Value>, key: &str) -> Result<Option<u32>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().and_then(|n| u32::try_from(n).ok()).map(Some).ok_or_else(|| format!("expected non-negative integer `{key}`")),
    }
}

fn parse_optional_f64(p: &Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().filter(|n| n.is_finite()).map(Some).ok_or_else(|| format!("expected finite number `{key}`")),
    }
}

fn parse_optional_rgb_override(p: &Map<String, Value>, key: &str) -> Result<Option<Option<[u8; 3]>>, String> {
    match p.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(v) => {
            let arr = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| format!("expected [r, g, b] array or null for `{key}`"))?;
            let mut rgb = [0u8; 3];
            for (i, item) in arr.iter().enumerate() {
                rgb[i] = item.as_u64().and_then(|n| u8::try_from(n).ok()).ok_or_else(|| format!("expected integer 0..=255 at `{key}[{i}]`"))?;
            }
            Ok(Some(Some(rgb)))
        }
    }
}

fn parse_trace_region(p: &Map<String, Value>) -> Result<mcadr_trace::TraceRegion, String> {
    match p.get("region") {
        None | Some(Value::Null) => Ok(mcadr_trace::TraceRegion::Full),
        Some(Value::String(s)) if s == "full" => Ok(mcadr_trace::TraceRegion::Full),
        Some(Value::Object(map)) if map.len() == 1 => {
            if let Some(v) = map.get("roi") {
                Ok(mcadr_trace::TraceRegion::Roi(parse_crop_array(v, "region.roi")?))
            } else if let Some(v) = map.get("point") {
                let arr = v.as_array().filter(|a| a.len() == 2).ok_or("expected 2-element array `region.point`")?;
                let x = arr[0].as_f64().filter(|n| n.is_finite()).ok_or("expected finite number at `region.point[0]`")?;
                let y = arr[1].as_f64().filter(|n| n.is_finite()).ok_or("expected finite number at `region.point[1]`")?;
                Ok(mcadr_trace::TraceRegion::SingleContour([x, y]))
            } else {
                Err("expected `region` to be \"full\", {\"roi\": [x, y, w, h]}, or {\"point\": [x, y]}".into())
            }
        }
        Some(_) => Err("expected `region` to be \"full\", {\"roi\": [x, y, w, h]}, or {\"point\": [x, y]}".into()),
    }
}

fn parse_crop_array(v: &Value, key: &str) -> Result<[u32; 4], String> {
    let arr = v.as_array().filter(|a| a.len() == 4).ok_or_else(|| format!("expected 4-element array `{key}`"))?;
    let mut out = [0u32; 4];
    for (i, item) in arr.iter().enumerate() {
        out[i] = item.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| format!("expected non-negative integer at `{key}[{i}]`"))?;
    }
    Ok(out)
}

fn parse_optional_crop(p: &Map<String, Value>, key: &str) -> Result<Option<[u32; 4]>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => parse_crop_array(v, key).map(Some),
    }
}

fn parse_underlay_metadata(metadata: &BTreeMap<String, Value>, crop_override: Option<[u32; 4]>) -> Result<UnderlayMeta, String> {
    let u = metadata.get("underlay").and_then(Value::as_object).ok_or("sketch has no `metadata.underlay`")?;
    let u32_field = |key: &str| -> Result<u32, String> {
        u.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).ok_or_else(|| format!("underlay: missing or invalid `{key}`"))
    };
    let f64_field = |key: &str| -> Result<f64, String> {
        u.get(key).and_then(Value::as_f64).filter(|n| n.is_finite()).ok_or_else(|| format!("underlay: missing or invalid `{key}`"))
    };
    let file = match u.get("file") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_str().ok_or("underlay: invalid `file`")?.to_string()),
    };
    let width_px = u32_field("width_px")?;
    let height_px = u32_field("height_px")?;
    let scale = f64_field("scale")?;
    let center_arr = u.get("center").and_then(Value::as_array).filter(|a| a.len() == 2).ok_or("underlay: missing or invalid `center`")?;
    let cx = center_arr[0].as_f64().filter(|n| n.is_finite()).ok_or("underlay: invalid `center[0]`")?;
    let cy = center_arr[1].as_f64().filter(|n| n.is_finite()).ok_or("underlay: invalid `center[1]`")?;
    let rotation_deg = match u.get("rotation_deg") {
        None | Some(Value::Null) => 0.0,
        Some(v) => v.as_f64().filter(|n| n.is_finite()).ok_or("underlay: invalid `rotation_deg`")?,
    };
    let underlay_crop = match u.get("crop") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_crop_array(v, "underlay.crop")?),
    };
    let page = match u.get("page") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("underlay: invalid `page`")?),
    };
    let dpi = match u.get("dpi") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_u64().and_then(|n| u16::try_from(n).ok()).ok_or("underlay: invalid `dpi`")?),
    };
    Ok(UnderlayMeta { file, width_px, height_px, scale, center: [cx, cy], rotation_deg, crop: crop_override.or(underlay_crop), page, dpi })
}

fn parse_pdf_underlay(
    metadata: &BTreeMap<String, Value>,
    crop_override: Option<[u32; 4]>,
) -> Result<(mcadr_trace::PdfPlacement, Option<u32>), String> {
    let u = parse_underlay_metadata(metadata, crop_override)?;
    Ok((
        mcadr_trace::PdfPlacement {
            width_px: u.width_px,
            height_px: u.height_px,
            scale: u.scale,
            center: u.center,
            rotation_deg: u.rotation_deg,
            crop: u.crop,
        },
        u.page,
    ))
}

fn pdf_style_layer_name(stroke_width_mm: f64, stroke_rgb: Option<[u8; 3]>) -> String {
    match stroke_rgb {
        Some([r, g, b]) => format!("pdf_{stroke_width_mm:.2}mm_#{r:02x}{g:02x}{b:02x}"),
        None => format!("pdf_{stroke_width_mm:.2}mm"),
    }
}

/// Default rounding step in mm for imported PDF/traced circle diameters when not specified.
const DEFAULT_IMPORT_ROUND_STEP_MM: f64 = 0.01;

/// Rounds an imported circle diameter to `step` mm (`step <= 0` disables rounding).
fn round_imported_diameter(d: f64, step: f64) -> f64 {
    if !step.is_finite() || step <= 0.0 {
        return d;
    }
    let snapped = libm::round(d / step) * step;
    (libm::round(snapped * 1e6) / 1e6).max(step.min(0.001))
}

fn emit_imported_curves(
    patch: &mut SketchPatch,
    positions: &[Vec2],
    curves: Vec<ImportedVectorCurve>,
    prefixes: &CurvePrefixes,
    round_step_mm: f64,
) -> (usize, usize, usize, usize, usize) {
    let mut point_names: Vec<Option<String>> = vec![None; positions.len()];
    let (mut lines, mut arcs, mut circles, mut beziers) = (0usize, 0usize, 0usize, 0usize);
    for curve in curves {
        match curve {
            ImportedVectorCurve::Line(a, b, layer) => {
                let from = imported_point(patch, &mut point_names, positions, a, prefixes.point);
                let to = imported_point(patch, &mut point_names, positions, b, prefixes.point);
                let name = patch.fresh(prefixes.line);
                let mut v = json!({"from": from, "to": to});
                if let Some(l) = layer {
                    v["layer"] = json!(l);
                }
                patch.set("lines", &name, v);
                lines += 1;
            }
            ImportedVectorCurve::Arc { center, from, to, layer } => {
                let center = imported_point(patch, &mut point_names, positions, center, prefixes.point);
                let from = imported_point(patch, &mut point_names, positions, from, prefixes.point);
                let to = imported_point(patch, &mut point_names, positions, to, prefixes.point);
                let name = patch.fresh(prefixes.arc);
                let mut v = json!({"center": center, "from": from, "to": to});
                if let Some(l) = layer {
                    v["layer"] = json!(l);
                }
                patch.set("arcs", &name, v);
                arcs += 1;
            }
            ImportedVectorCurve::Circle { center, diameter, layer } => {
                let center = imported_point(patch, &mut point_names, positions, center, prefixes.point);
                let name = patch.fresh(prefixes.circle);
                let mut v = json!({"center": center, "diameter": round_imported_diameter(diameter, round_step_mm)});
                if let Some(l) = layer {
                    v["layer"] = json!(l);
                }
                patch.set("circles", &name, v);
                circles += 1;
            }
            ImportedVectorCurve::Bezier { from, c1, c2, to, layer } => {
                let from = imported_point(patch, &mut point_names, positions, from, prefixes.point);
                let c1 = imported_point(patch, &mut point_names, positions, c1, prefixes.point);
                let c2 = imported_point(patch, &mut point_names, positions, c2, prefixes.point);
                let to = imported_point(patch, &mut point_names, positions, to, prefixes.point);
                let name = patch.fresh(prefixes.bezier);
                let mut v = json!({"from": from, "c1": c1, "c2": c2, "to": to});
                if let Some(l) = layer {
                    v["layer"] = json!(l);
                }
                patch.set("beziers", &name, v);
                beziers += 1;
            }
        }
    }
    let points = point_names.iter().filter(|n| n.is_some()).count();
    (points, lines, arcs, circles, beziers)
}

fn sketch_patch_from_pdf(
    feature: &Value,
    vectors: &mcadr_trace::PdfVectors,
    target_layer: Option<&str>,
    group_by_style: bool,
    round_step_mm: f64,
) -> SketchPdfPatch {
    let fixed_layer = target_layer.filter(|l| !l.is_empty() && *l != mcadr_sketch::DEFAULT_LAYER).map(String::from);
    let mut positions: Vec<Vec2> = Vec::new();
    let mut curves: Vec<ImportedVectorCurve> = Vec::new();
    let mut style_layers: BTreeMap<String, Option<[u8; 3]>> = BTreeMap::new();
    let mut skipped = vectors.skipped;

    for item in &vectors.items {
        let layer = if target_layer.is_some() {
            fixed_layer.clone()
        } else if group_by_style {
            let name = pdf_style_layer_name(item.stroke_width_mm, item.stroke_rgb);
            style_layers.entry(name.clone()).or_insert(item.stroke_rgb);
            Some(name)
        } else {
            None
        };
        match item.curve {
            mcadr_trace::PdfCurve::Line { from, to } => {
                let a = weld_point(&mut positions, from);
                let b = weld_point(&mut positions, to);
                if a == b {
                    skipped += 1;
                } else {
                    curves.push(ImportedVectorCurve::Line(a, b, layer));
                }
            }
            mcadr_trace::PdfCurve::Arc { center, from, to } => {
                let c = weld_point(&mut positions, center);
                let f = weld_point(&mut positions, from);
                let t = weld_point(&mut positions, to);
                if c == f || c == t || f == t {
                    skipped += 1;
                } else {
                    curves.push(ImportedVectorCurve::Arc { center: c, from: f, to: t, layer });
                }
            }
            mcadr_trace::PdfCurve::Circle { center, radius } => {
                if radius <= mcadr_nest::CONNECT_TOL {
                    skipped += 1;
                } else {
                    let c = weld_point(&mut positions, center);
                    curves.push(ImportedVectorCurve::Circle { center: c, diameter: 2.0 * radius, layer });
                }
            }
            mcadr_trace::PdfCurve::Bezier { from, c1, c2, to } => {
                let f = weld_point(&mut positions, from);
                let p1 = weld_point(&mut positions, c1);
                let p2 = weld_point(&mut positions, c2);
                let t = weld_point(&mut positions, to);
                if f == t && f == p1 && f == p2 {
                    skipped += 1;
                } else {
                    curves.push(ImportedVectorCurve::Bezier { from: f, c1: p1, c2: p2, to: t, layer });
                }
            }
        }
    }

    let mut patch = SketchPatch::new(feature);
    let existing_layers = feature["sketch"]["layers"].as_object();
    let mut created_layers: Vec<String> = Vec::new();
    if let Some(l) = &fixed_layer {
        if existing_layers.is_none_or(|m| !m.contains_key(l)) {
            patch.set("layers", l, json!({}));
        }
        created_layers.push(l.clone());
    } else if group_by_style {
        for (layer_name, rgb) in &style_layers {
            created_layers.push(layer_name.clone());
            if existing_layers.is_some_and(|m| m.contains_key(layer_name)) {
                continue;
            }
            let mut def = Map::new();
            if let Some(rgb) = rgb {
                def.insert("color".into(), json!(rgb));
            }
            patch.set("layers", layer_name, Value::Object(def));
        }
    }

    let (points, lines, arcs, circles, beziers) = emit_imported_curves(&mut patch, &positions, curves, &PDF_PREFIXES, round_step_mm);
    let params = patch.done().unwrap_or_default();
    SketchPdfPatch { params, points, lines, arcs, circles, beziers, skipped, layers: created_layers }
}

fn sketch_patch_from_trace(feature: &Value, traced: &mcadr_trace::TraceResult, target_layer: &str, round_step_mm: f64) -> SketchTracePatch {
    let fixed_layer = (target_layer != mcadr_sketch::DEFAULT_LAYER).then(|| target_layer.to_string());
    let mut positions: Vec<Vec2> = Vec::new();
    let mut curves: Vec<ImportedVectorCurve> = Vec::new();
    let mut skipped = traced.skipped;

    for item in &traced.curves {
        match *item {
            mcadr_trace::TracedCurve::Line { from, to } => {
                let a = weld_point(&mut positions, from);
                let b = weld_point(&mut positions, to);
                if a == b {
                    skipped += 1;
                } else {
                    curves.push(ImportedVectorCurve::Line(a, b, fixed_layer.clone()));
                }
            }
            mcadr_trace::TracedCurve::Arc { center, from, to } => {
                let c = weld_point(&mut positions, center);
                let f = weld_point(&mut positions, from);
                let t = weld_point(&mut positions, to);
                if c == f || c == t || f == t {
                    skipped += 1;
                } else {
                    curves.push(ImportedVectorCurve::Arc { center: c, from: f, to: t, layer: fixed_layer.clone() });
                }
            }
            mcadr_trace::TracedCurve::Circle { center, radius } => {
                if radius <= mcadr_nest::CONNECT_TOL {
                    skipped += 1;
                } else {
                    let c = weld_point(&mut positions, center);
                    curves.push(ImportedVectorCurve::Circle { center: c, diameter: 2.0 * radius, layer: fixed_layer.clone() });
                }
            }
            mcadr_trace::TracedCurve::Bezier { from, c1, c2, to } => {
                let f = weld_point(&mut positions, from);
                let p1 = weld_point(&mut positions, c1);
                let p2 = weld_point(&mut positions, c2);
                let t = weld_point(&mut positions, to);
                if f == t && f == p1 && f == p2 {
                    skipped += 1;
                } else {
                    curves.push(ImportedVectorCurve::Bezier { from: f, c1: p1, c2: p2, to: t, layer: fixed_layer.clone() });
                }
            }
        }
    }

    let mut patch = SketchPatch::new(feature);
    if let Some(l) = &fixed_layer
        && feature["sketch"]["layers"].as_object().is_none_or(|m| !m.contains_key(l))
    {
        patch.set("layers", l, json!({}));
    }

    let (points, lines, arcs, circles, beziers) = emit_imported_curves(&mut patch, &positions, curves, &TRACE_PREFIXES, round_step_mm);
    let params = patch.done().unwrap_or_default();
    SketchTracePatch { params, points, lines, arcs, circles, beziers, skipped }
}

fn feature_metadata_target(p: &Map<String, Value>) -> Result<bool, String> {
    match p.get("target") {
        None => Ok(false),
        Some(Value::String(target)) if target == "feature" && !p.contains_key("elements") && !p.contains_key("component") => Ok(true),
        _ => Err("`target` must be `feature` and used without `elements` or `component`".into()),
    }
}

/// Applies a property patch, preserving JSON null as a value.
fn apply_properties(properties: &mut BTreeMap<String, Value>, set: &Map<String, Value>, remove: &[String]) {
    properties.extend(set.iter().map(|(k, v)| (k.clone(), v.clone())));
    for k in remove {
        properties.remove(k);
    }
}

fn change_metadata(op: &mut Op, name: &str, elements: &[String], set: &Map<String, Value>, remove: &[String]) -> Result<bool, String> {
    let Op::Sketch { sketch, .. } = op else {
        return Err(format!("`{name}` is not a sketch"));
    };
    for n in elements {
        if !sketch.has_metadata_element(n) {
            return Err(format!("`{name}` has no sketch primitive `{n}`"));
        }
    }
    let mut changed = false;
    for n in unique(elements) {
        let before = sketch.metadata.get(&n).cloned().unwrap_or_default();
        let mut props = before.clone();
        apply_properties(&mut props, set, remove);
        if props.is_empty() {
            changed |= sketch.metadata.remove(&n).is_some();
        } else if props != before {
            sketch.metadata.insert(n, props);
            changed = true;
        }
    }
    if changed {
        sketch.normalize_metadata().map_err(|e| format!("`{name}`: {e}"))?;
    }
    Ok(changed)
}

fn projections_need_positions(op: &Op) -> bool {
    matches!(op, Op::Sketch { project, .. } if project.values().any(|p| p.single() && p.at.is_empty()))
}

fn record_projection_positions(op: &mut Op, placed: &Placed) {
    if let Op::Sketch { project, .. } = op {
        for (name, p) in project.iter_mut().filter(|(_, p)| p.single() && p.at.is_empty()) {
            p.at = placed.projected.get(name).cloned().unwrap_or_default();
        }
    }
}

impl Session {
    /// Current model including all levels, independent of the active one.
    pub fn document(&self) -> &Doc {
        &self.doc
    }

    /// All that says which model this is and what can be undone, to come back to with
    /// [`Self::restore`]. What was written to a library stays.
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            doc: self.doc.clone(),
            active: self.active.clone(),
            path: self.path.clone(),
            saved: self.saved.clone(),
            undo: self.undo.clone(),
            redo: self.redo.clone(),
        }
    }

    /// Back to `c`, the model rebuilt.
    pub fn restore(&mut self, c: Checkpoint) {
        self.doc = c.doc;
        self.path = c.path;
        self.saved = c.saved;
        self.undo = c.undo;
        self.redo = c.redo;
        // The level was there when the checkpoint was taken, in this same `doc`.
        let _ = self.activate(c.active);
    }

    /// The project worked in: that of the model's file (its root), if it has one; without a file,
    /// the one given.
    fn project(&self) -> Option<PathBuf> {
        crate::workspace::project_of(self.path.as_deref(), self.project.as_deref())
    }

    /// Collect independent library sketches and return the trial forming built for validation.
    pub fn create_stamp(&self, section: &str, boundary: &str) -> Result<(PartDef, Feature), String> {
        use mcadr_ops::{Forming, PartFeature, PartParameter, Roles, SectionSide, SketchPlane};

        if section == boundary {
            return Err("Select two distinct sketches: the section, then the boundary".into());
        }
        let mut indices = [self.find(section)?, self.find(boundary)?];
        indices.sort_unstable();
        let nodes = self.graph.nodes();
        let values = parameter_values(self.graph.parameters());
        let used = std::cell::RefCell::new(BTreeMap::new());
        let lookup = |name: &str| {
            let value = values.get(name).cloned().unwrap_or_else(|| Err(ExprError::Unknown(name.into())))?;
            used.borrow_mut().insert(name.to_string(), Num::Value(value));
            Ok(value)
        };
        let mut features = Vec::with_capacity(indices.len());
        for ix in indices {
            let node = &nodes[ix as usize];
            let name = &node.name;
            let enabled = node
                .enabled
                .resolve(&|name| values.get(name).cloned().unwrap_or_else(|| Err(ExprError::Unknown(name.into()))))
                .map_err(|e| format!("sketch `{name}`: {e}"))?;
            if enabled == 0.0 {
                return Err(format!("sketch `{name}` is disabled"));
            }
            let mut op = node.op.clone();
            let Op::Sketch { plane, face, flat, k_factor, project, .. } = &mut op else {
                return Err(format!("`{name}` is not a sketch"));
            };
            let placed = self.value(name)?.sketch().ok_or_else(|| format!("`{name}` is not an active solved sketch"))?;
            if placed.developed.is_some() || flat.is_some() {
                return Err(format!("sketch `{name}` needs a planar definition"));
            }
            let mut inputs = Vec::new();
            for (i, &input) in node.inputs.iter().enumerate() {
                let other = &nodes[input as usize].name;
                if indices.contains(&input) {
                    inputs.push(other.clone());
                } else if project.values().any(|p| p.from.as_deref().map_or(i == 0, |from| from == other)) {
                    return Err(format!("sketch `{name}` projects from `{other}` outside the two selected sketches"));
                }
            }
            let [origin, x_axis, _, normal] = placed.frame;
            *plane = Some(SketchPlane { origin, x_axis, normal });
            *face = None;
            *k_factor = None;
            let _ = op.resolve(&lookup).map_err(|e| format!("sketch `{name}`: {e}"))?;
            features.push(PartFeature { name: name.clone(), op, inputs, metadata: node.metadata.clone() });
        }
        let section_node = &nodes[self.find(section)? as usize];
        let section_side = match section_node.metadata.get("stamp.section_side") {
            None => SectionSide::Outer,
            Some(value) => {
                serde_json::from_value(value.clone()).map_err(|_| format!("sketch `{section}`: stamp.section_side must be outer or inner"))?
            }
        };
        let anchor = self.value(boundary)?.sketch().ok_or("the boundary is not a solved sketch")?.frame[0];
        let round_section = section_node
            .metadata
            .get("stamp.round_section")
            .map_or(Ok(false), |value| value.as_bool().ok_or_else(|| format!("sketch `{section}`: stamp.round_section must be true or false")))?;
        let part = PartDef {
            name: section_node.title.clone().unwrap_or_else(|| section.into()),
            kind: "stamp".into(),
            description: None,
            parameters: used.into_inner().into_iter().map(|(name, value)| PartParameter { name, value }).collect(),
            presets: BTreeMap::new(),
            features,
            roles: Roles::default(),
            forming: Some(Box::new(Forming { section: section.into(), boundary: boundary.into(), section_side, round_section })),
            anchor: anchor.to_array().map(Num::Value),
            axis: None,
            fit: None,
            thickness: None,
        };
        // An actual sheet rule is supplied by the containing part at placement.
        let preview = part.forming_preview().map_err(|e| e.to_string())?;
        Ok((part, preview))
    }

    /// Applies `edit_sketch` patch `p` to sketch feature `name`.
    fn edit_sketch(&mut self, name: &str, component: Option<&str>, p: &Map<String, Value>) -> Result<Value, String> {
        if let Some(owner) = component {
            let (mut reply, also) = self.edit_forming_sketch(owner, name, true, |op| apply_sketch_patch(op, name, p))?;
            reply["also_removed"] = json!(also);
            return Ok(reply);
        }
        let ix = self.find(name)?;
        let mut op = self.graph.nodes()[ix as usize].op.clone();
        let also = apply_sketch_patch(&mut op, name, p)?;
        // Its inputs follow its projections (D214): a source added, one no longer projected from gone.
        let node = &self.graph.nodes()[ix as usize];
        let now: Vec<String> = node.inputs.iter().map(|&i| self.graph.nodes()[i as usize].name.clone()).collect();
        let on_plane = node.inputs.first().is_some_and(|&i| matches!(self.graph.nodes()[i as usize].op, Op::Plane { .. }));
        let inputs = sketch_inputs(&op, &now, on_plane)
            .iter()
            .map(|n| match self.graph.find(n) {
                Some(i) if i < ix => Ok(i),
                _ => Err(format!("`{name}` projects from `{n}`, not a feature before it")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.graph.set_op(ix, op).map_err(|e| e.to_string())?;
        self.graph.set_inputs(ix, &inputs).map_err(|e| e.to_string())?;
        let mut reply = self.rebuild_recording(ix);
        reply["also_removed"] = json!(also);
        Ok(reply)
    }

    /// Imports DXF geometry of `path` into sketch feature `name` as one undoable edit.
    fn import_sketch_dxf(&mut self, name: &str, path: &Path, layer: Option<&str>) -> Result<Value, String> {
        let ix = self.find(name)?;
        if !matches!(self.graph.nodes()[ix as usize].op, Op::Sketch { .. }) {
            return Err(format!("`{name}` is not a sketch"));
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
        let dxf = mcadr_nest::parse_dxf_geometry_with_layers(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if dxf.pieces.is_empty() {
            return Err(format!("`{}`: no supported DXF geometry (LINE, ARC, CIRCLE, LWPOLYLINE, POLYLINE)", path.display()));
        }
        let feature = serde_json::to_value(&self.graph.nodes()[ix as usize].op).map_err(|e| e.to_string())?;
        let SketchDxfPatch { mut params, points, lines, arcs, circles, skipped } = sketch_patch_from_dxf(&feature, &dxf, layer);
        if lines + arcs + circles == 0 {
            return Err(format!("`{}`: no usable DXF geometry (degenerate curves only)", path.display()));
        }
        params.insert("name".into(), json!(name));
        let mut reply = self.edit_sketch(name, None, &params)?;
        reply["points"] = json!(points);
        reply["lines"] = json!(lines);
        reply["arcs"] = json!(arcs);
        reply["circles"] = json!(circles);
        reply["skipped"] = json!(skipped);
        reply["layers"] = json!(dxf.layers.keys().collect::<Vec<_>>());
        Ok(reply)
    }

    /// Imports vector paths of a PDF page at `path` into sketch feature `name` as one undoable edit.
    fn import_sketch_pdf(&mut self, name: &str, path: &Path, p: PdfImportParams<'_>) -> Result<Value, String> {
        let ix = self.find(name)?;
        let node = &self.graph.nodes()[ix as usize];
        if !matches!(node.op, Op::Sketch { .. }) {
            return Err(format!("`{name}` is not a sketch"));
        }
        let (placement, underlay_page) = if p.use_underlay {
            let (pl, pg) = parse_pdf_underlay(&node.metadata, p.crop)?;
            (Some(pl), pg)
        } else {
            if p.crop.is_some() {
                return Err("`crop` requires `use_underlay: true`".into());
            }
            (None, None)
        };
        let page = p.page.or(underlay_page).unwrap_or(1);
        let bytes = std::fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
        let options = mcadr_trace::PdfImportOptions { page, placement, min_stroke_mm: p.min_stroke_mm, max_stroke_mm: p.max_stroke_mm };
        let vectors = mcadr_trace::extract_pdf_vectors(&bytes, &options).map_err(|e| format!("{}: {e}", path.display()))?;
        if vectors.items.is_empty() {
            if vectors.raster_images > 0 {
                return Err(format!(
                    "`{}` (page {}): no vector paths found ({} raster image(s) detected; looks like a raster scan)",
                    path.display(),
                    vectors.page,
                    vectors.raster_images
                ));
            }
            return Err(format!("`{}` (page {}): no vector paths found", path.display(), vectors.page));
        }
        let feature = serde_json::to_value(&self.graph.nodes()[ix as usize].op).map_err(|e| e.to_string())?;
        let round_step = p.round_step_mm.unwrap_or(DEFAULT_IMPORT_ROUND_STEP_MM);
        let SketchPdfPatch { mut params, points, lines, arcs, circles, beziers, skipped, layers } =
            sketch_patch_from_pdf(&feature, &vectors, p.layer, p.group_by_style, round_step);
        if lines + arcs + circles + beziers == 0 {
            return Err(format!("`{}` (page {}): no usable vector geometry (degenerate curves only)", path.display(), vectors.page));
        }
        params.insert("name".into(), json!(name));
        let mut reply = self.edit_sketch(name, None, &params)?;
        reply["points"] = json!(points);
        reply["lines"] = json!(lines);
        reply["arcs"] = json!(arcs);
        reply["circles"] = json!(circles);
        reply["beziers"] = json!(beziers);
        reply["skipped"] = json!(skipped);
        reply["page"] = json!(vectors.page);
        reply["page_count"] = json!(vectors.page_count);
        reply["layers"] = json!(layers);
        Ok(reply)
    }

    /// Resolves the underlay image/PDF path: explicit `path` wins, otherwise `metadata.underlay.file`
    /// is resolved relative to `self.path`'s parent directory when relative.
    fn resolve_underlay_path(&self, explicit: Option<&Path>, meta_file: Option<&str>) -> Result<PathBuf, String> {
        if let Some(path) = explicit {
            return Ok(path.to_path_buf());
        }
        let file = meta_file.filter(|f| !f.is_empty()).ok_or("sketch has no `metadata.underlay.file`; pass `path`")?;
        let candidate = Path::new(file);
        if candidate.is_absolute() {
            return Ok(candidate.to_path_buf());
        }
        let model_path = self.path.as_deref().ok_or("relative `metadata.underlay.file` requires a saved model file or explicit `path`")?;
        Ok(match model_path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir.join(candidate),
            _ => candidate.to_path_buf(),
        })
    }

    /// Traces centerline strokes from the sketch's raster or PDF underlay into `name` as one undoable edit.
    fn trace_underlay(&mut self, name: &str, p: TraceUnderlayParams<'_>) -> Result<Value, String> {
        let ix = self.find(name)?;
        let node = &self.graph.nodes()[ix as usize];
        if !matches!(node.op, Op::Sketch { .. }) {
            return Err(format!("`{name}` is not a sketch"));
        }
        let underlay = parse_underlay_metadata(&node.metadata, None)?;
        let layer = p.layer.filter(|l| !l.is_empty()).unwrap_or(mcadr_sketch::DEFAULT_LAYER);
        let meta_key = mcadr_trace::layer_trace_metadata_key(layer);
        let mut settings: mcadr_trace::TraceSettings =
            node.metadata.get(&meta_key).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        if let Some(w) = p.width_px {
            settings.width_px = w;
        }
        if let Some(tol) = p.width_tol_pct {
            settings.width_tol_pct = tol;
        }
        if let Some(color) = p.color {
            settings.color = color;
        }
        if let Some(ct) = p.color_tol {
            settings.color_tol = ct;
        }
        if let Some(luma) = p.luma_threshold {
            settings.luma_threshold = luma;
        }
        if let Some(fit) = p.fit_tol_mm {
            settings.fit_tol_mm = fit;
        }
        let path = self.resolve_underlay_path(p.path, underlay.file.as_deref())?;
        let bytes = std::fs::read(&path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
        let raster = mcadr_trace::RasterRgba::decode_bytes(&bytes, underlay.page, underlay.dpi).map_err(|e| format!("{}: {e}", path.display()))?;
        if raster.width != underlay.width_px || raster.height != underlay.height_px {
            return Err(format!(
                "`{}`: image dimensions {}x{} do not match `metadata.underlay` {}x{}",
                path.display(),
                raster.width,
                raster.height,
                underlay.width_px,
                underlay.height_px
            ));
        }
        let placement = mcadr_trace::TracePlacement {
            width_px: underlay.width_px,
            height_px: underlay.height_px,
            scale: underlay.scale,
            center: underlay.center,
            rotation_deg: underlay.rotation_deg,
            crop: underlay.crop,
        };
        let traced = mcadr_trace::trace_raster(&raster, &settings, &placement, p.region)?;
        if traced.curves.is_empty() {
            return Err("no matching strokes found to trace".into());
        }
        let feature = serde_json::to_value(&self.graph.nodes()[ix as usize].op).map_err(|e| e.to_string())?;
        let round_step = p.round_step_mm.unwrap_or(DEFAULT_IMPORT_ROUND_STEP_MM);
        let SketchTracePatch { mut params, points, lines, arcs, circles, beziers, skipped } =
            sketch_patch_from_trace(&feature, &traced, layer, round_step);
        if lines + arcs + circles + beziers == 0 {
            return Err("no usable traced geometry (degenerate curves only)".into());
        }
        params.insert("name".into(), json!(name));
        let mut reply = self.edit_sketch(name, None, &params)?;
        reply["points"] = json!(points);
        reply["lines"] = json!(lines);
        reply["arcs"] = json!(arcs);
        reply["circles"] = json!(circles);
        reply["beziers"] = json!(beziers);
        reply["skipped"] = json!(skipped);
        reply["matched_pixels"] = json!(traced.matched_pixels);
        reply["layer"] = json!(layer);
        Ok(reply)
    }

    fn edit_forming_sketch<T>(
        &mut self,
        owner: &str,
        name: &str,
        update_inputs: bool,
        change: impl FnOnce(&mut Op) -> Result<T, String>,
    ) -> Result<(Value, T), String> {
        let ix = self.find(owner)?;
        let mut op = self.graph.nodes()[ix as usize].op.clone();
        let Op::Component { part, params, .. } = &mut op else { return Err(format!("`{owner}` is not a component")) };
        let index = part.forming_sketch_index(name).ok_or_else(|| format!("`{owner}` has no forming sketch `{name}`"))?;
        let (earlier, sketches) = part.features.split_at_mut(index);
        let sketch = &mut sketches[0];
        let result = change(&mut sketch.op)?;
        if update_inputs {
            let on_plane = sketch.inputs.first().is_some_and(|n| earlier.iter().any(|f| f.name == *n && matches!(f.op, Op::Plane { .. })));
            let inputs = sketch_inputs(&sketch.op, &sketch.inputs, on_plane);
            if let Some(n) = inputs.iter().find(|n| !earlier.iter().any(|f| f.name == **n)) {
                return Err(format!("`{owner}` sketch `{name}` projects from `{n}`, not a feature before it"));
            }
            sketch.inputs = inputs;
        }
        if projections_need_positions(&sketch.op)
            && let Some(overrides) = self.forming_overrides(params)
            && let Some(placed) = part.solve_forming_sketch(self.graph.nodes()[ix as usize].id, name, &overrides)
        {
            record_projection_positions(&mut part.features[index].op, &placed);
        }
        self.graph.set_op(ix, op).map_err(|e| e.to_string())?;
        Ok((self.rebuild(), result))
    }

    fn forming_overrides(&self, params: &BTreeMap<String, Num>) -> Option<BTreeMap<String, Num>> {
        let outer = parameter_values(self.graph.parameters());
        let lookup = |name: &str| outer.get(name).cloned().unwrap_or_else(|| Err(ExprError::Unknown(name.to_string())));
        params.iter().map(|(name, number)| Some((name.clone(), Num::Value(number.resolve(&lookup).ok()?)))).collect()
    }

    /// Context to solve and edit a forming sketch in its definition's frame, including local
    /// parameters and the component's overrides resolved in the containing model.
    pub fn forming_sketch(&self, component: &str, name: &str) -> Option<FormingSketch> {
        let node = &self.graph.nodes()[self.graph.find(component)? as usize];
        let Op::Component { part, params, .. } = &node.op else { return None };
        let index = part.forming_sketch_index(name)?;
        let sketch = &part.features[index];
        let overrides = self.forming_overrides(params);
        let context = part.forming_sketch_context(node.id, name, overrides.as_ref())?;
        let mut feature = serde_json::to_value(&sketch.op).ok()?;
        feature["name"] = json!(name);
        feature["inputs"] = json!(sketch.inputs);
        if !sketch.metadata.is_empty() {
            feature["metadata"] = json!(sketch.metadata);
        }
        let prefix: Vec<_> = context.prefix.into_iter().map(|value| value.map(Arc::new)).collect();
        let named = |i: usize| Some((part.features[i].name.clone(), prefix[i].as_ref()?.clone()));
        let inputs = sketch.inputs.iter().filter_map(|name| part.features[..index].iter().position(|f| f.name == *name).and_then(named)).collect();
        let body = |i: usize| prefix[i].as_ref().is_some_and(|v| v.body().is_some());
        let sources = (0..index)
            .filter(|&i| {
                prefix[i].as_ref().is_some_and(|v| {
                    v.sketch().is_some()
                        || (v.body().is_some() && !(i + 1..index).any(|j| body(j) && part.features[j].inputs.contains(&part.features[i].name)))
                })
            })
            .filter_map(named)
            .collect();
        Some(FormingSketch { id: context.id, feature, params: context.parameters, inputs, sources })
    }

    /// The properties of sketch feature `name`'s primitives (D276): those of `elements`, or
    /// every marked primitive of the sketch.
    fn query_metadata(&self, name: &str, elements: Option<&[String]>) -> Result<Value, String> {
        let ix = self.find(name)?;
        let Op::Sketch { sketch, .. } = &self.graph.nodes()[ix as usize].op else {
            return Err(format!("`{name}` is not a sketch"));
        };
        let is_primitive = |n: &str| sketch.has_metadata_element(n);
        let properties = |n: &str| sketch.metadata.get(n).cloned().unwrap_or_default();
        let mut list = Vec::new();
        match elements {
            Some(wanted) => {
                for n in unique(wanted) {
                    if !is_primitive(&n) {
                        return Err(format!("`{name}` has no sketch primitive `{n}`"));
                    }
                    list.push(json!({"element": n, "properties": properties(&n)}));
                }
            }
            None => {
                for n in sketch.metadata.keys().filter(|n| is_primitive(n)) {
                    list.push(json!({"element": n, "properties": properties(n)}));
                }
            }
        }
        Ok(json!({"sketch": name, "elements": list}))
    }

    /// The properties of `elements` in sketch feature `name`, one change (D276): `set` on every
    /// target, `remove` taken from every target, checked whole before any is written.
    fn edit_metadata(
        &mut self,
        name: &str,
        component: Option<&str>,
        elements: Option<&[String]>,
        set: &Map<String, Value>,
        remove: &[String],
    ) -> Result<Value, String> {
        if set.is_empty() && remove.is_empty() {
            return Err("give `set` or `remove`: nothing would change".into());
        }
        if let Some(k) = remove.iter().find(|k| set.contains_key(*k)) {
            return Err(format!("`{k}` is in both `set` and `remove`"));
        }
        if let Some(k) = remove.iter().find(|k| k.is_empty()) {
            return Err(format!("`remove` has no empty property name (got `{k}`)"));
        }
        if set.keys().any(String::is_empty) {
            return Err("`set` has an empty property name".into());
        }
        let Some(elements) = elements else {
            let ix = self.find(name)?;
            let mut props = self.graph.nodes()[ix as usize].metadata.clone();
            apply_properties(&mut props, set, remove);
            self.graph.set_metadata(ix, props);
            return Ok(self.rebuild());
        };
        if elements.is_empty() {
            return Err("`elements` names at least one sketch primitive to change".into());
        }
        let change = |op: &mut Op| change_metadata(op, name, elements, set, remove);
        if let Some(owner) = component {
            return self.edit_forming_sketch(owner, name, false, change).map(|(reply, _)| reply);
        }
        let ix = self.find(name)?;
        let mut op = self.graph.nodes()[ix as usize].op.clone();
        if change(&mut op)? {
            self.graph.set_op(ix, op).map_err(|e| e.to_string())?;
        }
        Ok(self.rebuild_recording(ix))
    }

    /// Command `command` tried, not made (a window's preview, D185 item 4): `look` sees the model
    /// as the command would leave it, with its reply; then the model, its history and its file
    /// state are as they were. What the command computed stays cached for when it is made.
    pub fn trial<T>(&mut self, command: &str, params: &Value, look: impl FnOnce(&Self, &Value) -> T) -> Result<T, String> {
        let (doc, active, graph, undo, redo) = (self.doc.clone(), self.active.clone(), self.graph.clone(), self.undo.len(), self.redo.clone());
        let seen = self.execute(command, params).map(|r| look(self, &r));
        (self.doc, self.active, self.graph, self.redo) = (doc, active, graph, redo);
        self.undo.truncate(undo);
        // Evaluated again from the cache: nothing is computed.
        self.rebuild();
        seen
    }

    /// The last evaluation: a result per feature.
    pub fn evaluation(&self) -> &Evaluation {
        &self.last
    }

    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    fn drawing_page(&self, sheet: &str) -> Result<crate::drawing::DrawingPage, String> {
        self.drawing_pages()?.0.into_iter().find(|p| p.name == sheet).ok_or_else(|| format!("missing drawing sheet `{sheet}`"))
    }

    fn delete_drawing_view(&mut self, sheet: &str, view: DimensionView, confirm: Option<&Value>) -> Result<Value, String> {
        use crate::drawing::{VIEWS_KEY, dimensions::METADATA_KEY};
        let ix = self.find(sheet)?;
        let mut page = self.drawing_page(sheet)?;
        let deletion = page.view_deletion(view).ok_or_else(|| format!("missing view {view:?} on sheet `{sheet}`"))?;
        let Some(confirm) = confirm else {
            return Ok(json!({"confirm": deletion}));
        };
        if *confirm != json!(deletion) {
            return Err("drawing view dependencies changed, review deletion again".into());
        }
        let keys: BTreeSet<_> = deletion.views.iter().map(|v| v.key()).collect();
        page.views.retain(|v| !keys.contains(&v.key()));
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        metadata.insert(VIEWS_KEY.into(), json!(page.views));
        if !deletion.dimensions.is_empty() {
            let mut annotations = page.into_annotations();
            annotations.retain(|d| !keys.contains(&d.view()));
            metadata.insert(METADATA_KEY.into(), json!(annotations));
        }
        self.graph.set_metadata(ix, metadata);
        self.drawing_pages()?;
        Ok(self.rebuild())
    }

    fn initialize_sheet_views(&mut self, ix: NodeIx) -> Result<bool, String> {
        use crate::drawing::{ProjectionDirection, VIEWS_KEY, dimensions::METADATA_KEY};
        let node = &self.graph.nodes()[ix as usize];
        if node.metadata.contains_key(VIEWS_KEY) || node.metadata.contains_key(METADATA_KEY) {
            return Ok(false);
        }
        let Some(&source) = node.inputs.last() else { return Ok(false) };
        let Some(body) = self.last.results[source as usize].as_ref().ok().and_then(|v| v.body()) else { return Ok(false) };
        let source = &self.graph.nodes()[source as usize];
        let profile = match (&source.op, source.inputs.as_slice()) {
            (Op::Plate { .. } | Op::Sheet { .. }, [sketch]) => match self.last.results[*sketch as usize].as_deref() {
                Ok(Feature::Sketch(sketch)) => {
                    let [_, x_axis, _, normal] = sketch.frame;
                    Some(ProjectionDirection::from_plane(&mcadr_ops::SketchPlane { origin: Vec3::ZERO, x_axis, normal }))
                }
                _ => None,
            },
            (Op::Flange { path: false, .. } | Op::Bend { .. }, _) => {
                // Conservatively keep three views for cylinders on different axes.
                let mut axes = body.faces().iter().filter_map(|face| match face.surface {
                    Surface::Cylinder(c) => Some(c.axis),
                    _ => None,
                });
                axes.next().filter(|&axis| axes.all(|other| other == axis || other == -axis)).map(ProjectionDirection::from_normal)
            }
            _ => None,
        };
        let Some(page) = self.drawing_pages()?.0.into_iter().find(|p| p.name == node.name) else { return Ok(false) };
        let Some(views) = page.initial_views(profile)? else { return Ok(false) };
        let mut metadata = node.metadata.clone();
        metadata.insert(VIEWS_KEY.into(), json!(views));
        self.graph.set_metadata(ix, metadata);
        Ok(true)
    }

    fn set_drawing_views(&mut self, sheet: &str, mut views: Vec<crate::drawing::DrawingView>) -> Result<Value, String> {
        use crate::drawing::resolve_view_links;
        let ix = self.find(sheet)?;
        views.sort_by_key(|v| v.key());
        resolve_view_links(&mut views)?;
        let page = self.drawing_page(sheet)?;
        if page.body_name.is_none() {
            return Err(format!("`{sheet}` must be an enabled drawing sheet with a body"));
        }
        let supports_to_check = self.store_drawing_views(ix, page, views)?;
        // Session::run rolls back both the views and their annotations if layout fails.
        let updated = self.drawing_page(sheet)?;
        if let Some(key) = supports_to_check.iter().find(|key| updated.lost_supports.contains_key(*key)) {
            return Err(format!("invalid support for view {key:?}"));
        }
        Ok(self.rebuild())
    }

    fn store_drawing_views(
        &mut self,
        ix: NodeIx,
        page: crate::drawing::DrawingPage,
        views: Vec<crate::drawing::DrawingView>,
    ) -> Result<BTreeSet<DimensionView>, String> {
        use crate::drawing::{VIEWS_KEY, dimensions::METADATA_KEY};
        let mut supports_to_check: BTreeSet<_> =
            views.iter().filter(|v| v.support.is_some() || v.plane.is_some() || v.section.is_some()).map(|v| v.key()).collect();
        let mut shifts = BTreeMap::new();
        for old in &page.views {
            let new = views
                .binary_search_by_key(&old.key(), |v| v.key())
                .ok()
                .map(|i| &views[i])
                .filter(|v| v.direction == old.direction || v.is_section())
                .ok_or_else(|| format!("cannot remove or replace view {:?}", old.key()))?;
            let same_supports = new.support == old.support && new.plane == old.plane;
            let same_section = new.section == old.section && new.parent == old.parent && new.direction == old.direction;
            if same_supports && same_section && (new.section.is_some() || old.section.is_none()) {
                supports_to_check.remove(&new.key());
            }
            let (before, after) = if new.scale != old.scale
                && same_supports
                && same_section
                && old.section.is_none()
                && let Some(projection) = page.view_projection(old)
            {
                (projection.view_center(old), projection.view_center(new))
            } else {
                (old.origin, new.origin)
            };
            if before != after {
                shifts.insert(old.key(), [after[0] - before[0], after[1] - before[1]]);
            }
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        let mut annotations = page.into_annotations();
        let mut changed = false;
        for dimension in &mut annotations {
            if let Some([dx, dy]) = shifts.get(&dimension.view()) {
                let [x, y] = dimension.placement();
                dimension.set_placement([x + dx, y + dy]);
                changed = true;
            }
        }
        if changed {
            metadata.insert(METADATA_KEY.into(), json!(annotations));
        }
        metadata.insert(VIEWS_KEY.into(), json!(views));
        self.graph.set_metadata(ix, metadata);
        Ok(supports_to_check)
    }

    fn place_drawing_dimension(&mut self, sheet: &str, dimension: DrawingAnnotation, previous: Option<DrawingAnnotation>) -> Result<Value, String> {
        self.place_drawing_annotation(sheet, dimension, previous, "dimension")
    }

    fn place_drawing_leader(&mut self, sheet: &str, leader: crate::drawing::dimensions::LeaderAnnotation) -> Result<Value, String> {
        self.place_drawing_annotation(sheet, DrawingAnnotation::Leader(leader), None, "leader")
    }

    fn place_drawing_roughness(&mut self, sheet: &str, roughness: crate::drawing::dimensions::RoughnessAnnotation) -> Result<Value, String> {
        self.place_drawing_annotation(sheet, DrawingAnnotation::Roughness(roughness), None, "roughness")
    }

    fn remove_drawing_annotation(&mut self, sheet: &str, annotation: &DrawingAnnotation) -> Result<Value, String> {
        use crate::drawing::dimensions::METADATA_KEY;
        let ix = self.find(sheet)?;
        let expected = serde_json::to_value(annotation).map_err(|e| e.to_string())?;
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        if metadata.contains_key(crate::drawing::TABLE_KEY) {
            return Err("Cannot remove annotations from a linked table sheet".into());
        }
        let dimensions = metadata.get_mut(METADATA_KEY).and_then(Value::as_array_mut).ok_or("drawing annotations are missing")?;
        let index = dimensions
            .iter()
            .position(|entry| {
                serde_json::from_value::<DrawingAnnotation>(entry.clone())
                    .ok()
                    .and_then(|parsed| serde_json::to_value(parsed).ok())
                    .is_some_and(|value| value == expected)
            })
            .ok_or("the annotation was not found on the sheet")?;
        dimensions.remove(index);
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn set_overall_roughness(&mut self, sheet: &str, overall: Option<crate::drawing::OverallRoughness>) -> Result<Value, String> {
        let ix = self.find(sheet)?;
        if let Some(overall) = &overall
            && overall.placement.is_some_and(|p| !p.iter().all(|v| v.is_finite()))
        {
            return Err("overall roughness placement must be finite".into());
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        if metadata.contains_key(crate::drawing::TABLE_KEY) {
            return Err("Cannot set overall roughness on a linked table sheet".into());
        }
        match overall {
            Some(overall) => {
                metadata.insert(crate::drawing::OVERALL_ROUGHNESS_KEY.into(), serde_json::to_value(&overall).map_err(|e| e.to_string())?);
            }
            None => {
                metadata.remove(crate::drawing::OVERALL_ROUGHNESS_KEY);
            }
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn set_hole_group_roughness(
        &mut self,
        sheet: &str,
        key: &str,
        roughness: Option<mcadr_drawing::roughness::RoughnessDesignation>,
    ) -> Result<Value, String> {
        let key = key.trim();
        if key.is_empty() {
            return Err("hole group key must not be empty".into());
        }
        let ix = self.find(sheet)?;
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        if metadata.contains_key(crate::drawing::TABLE_KEY) {
            return Err("Cannot set hole group roughness on a linked table sheet".into());
        }
        let mut map: std::collections::BTreeMap<String, mcadr_drawing::roughness::RoughnessDesignation> = metadata
            .get(crate::drawing::HOLE_ROUGHNESS_KEY)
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
            metadata.remove(crate::drawing::HOLE_ROUGHNESS_KEY);
        } else {
            metadata.insert(crate::drawing::HOLE_ROUGHNESS_KEY.into(), serde_json::to_value(&map).map_err(|e| e.to_string())?);
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn place_drawing_annotation(
        &mut self,
        sheet: &str,
        mut dimension: DrawingAnnotation,
        previous: Option<DrawingAnnotation>,
        noun: &str,
    ) -> Result<Value, String> {
        use crate::drawing::dimensions::METADATA_KEY;
        let ix = self.find(sheet)?;
        let mut page = self.drawing_page(sheet)?;
        let replace = if let Some(old) = previous {
            if old.view() != dimension.view() || std::mem::discriminant(&old) != std::mem::discriminant(&dimension) {
                return Err("a replacement must keep the same view and dimension kind".into());
            }
            Some(page.take_lost_dimension(&old)?)
        } else {
            None
        };
        if !page.dimension_resolves(&dimension) {
            return Err(format!("drawing {noun} has invalid anchors or support on sheet `{sheet}`"));
        }
        // A member that closes a chain is a reference size automatically (GOST 2.307-2011, 4.13).
        if page.annotation_closes_chain(&dimension) {
            dimension.set_reference(true);
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        if metadata.contains_key(crate::drawing::TABLE_KEY) {
            return Err(format!("Cannot add {noun}s to a linked table sheet"));
        }
        let dimensions = metadata.entry(METADATA_KEY.to_owned()).or_insert_with(|| json!([]));
        let dimensions = dimensions.as_array_mut().ok_or("drawing annotations must be an array")?;
        let value = serde_json::to_value(&dimension).map_err(|e| e.to_string())?;
        let target_index = if let Some(index) = replace {
            dimensions[index] = value;
            index
        } else {
            dimensions.push(value);
            dimensions.len() - 1
        };
        self.graph.set_metadata(ix, metadata);
        if matches!(dimension, DrawingAnnotation::Roughness(_)) {
            for _ in 0..8 {
                self.rebuild();
                let page = self.drawing_page(sheet)?;
                let Some(mark) = page.roughness_marks.iter().find(|mark| mark.annotation == target_index) else { break };
                let mark_rect = mark.rect;
                let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
                let dims = metadata.get_mut(METADATA_KEY).and_then(Value::as_array_mut).ok_or("drawing annotations are missing")?;
                if !crate::drawing::nudge_dimensions_away_from_roughness(&page, mark_rect, target_index, dims)? {
                    break;
                }
                self.graph.set_metadata(ix, metadata);
            }
        }
        Ok(self.rebuild())
    }

    fn auto_dimension_bends(&mut self, sheet: &str) -> Result<Value, String> {
        use crate::drawing::dimensions::METADATA_KEY;
        let ix = self.find(sheet)?;
        let node = &self.graph.nodes()[ix as usize];
        let Op::DrawingSheet { standard, .. } = &node.op else {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        };
        if node.metadata.contains_key(crate::drawing::TABLE_KEY) {
            return Err("Cannot add dimensions to a linked table sheet".into());
        }
        let template = match node.metadata.get(crate::drawing::STANDARD_KEY) {
            Some(snapshot) => crate::drawing::resolve_standard(snapshot)?,
            None => crate::drawing::load_standard(standard, self.project().as_deref())?,
        };
        let page = self.drawing_page(sheet)?;
        let eval = self.evaluator.evaluate(&self.graph);
        let body = node
            .inputs
            .iter()
            .rev()
            .find_map(|&inp| eval.results.get(inp as usize).and_then(|r| r.as_ref().ok()).and_then(|v| v.body()))
            .ok_or_else(|| format!("drawing sheet `{sheet}` has no 3D body source"))?;

        let synth = crate::drawing::automation::synthesize_sheet_bend_dimensions(body, &page, &template);
        if !synth.added.is_empty() {
            let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
            let dimensions = metadata.entry(METADATA_KEY.to_owned()).or_insert_with(|| json!([]));
            let dimensions = dimensions.as_array_mut().ok_or("drawing dimensions must be an array")?;
            let prev_len = dimensions.len();
            for ann in &synth.added {
                dimensions.push(serde_json::to_value(ann).map_err(|e| e.to_string())?);
            }
            self.graph.set_metadata(ix, metadata);

            // Drop any newly added auto-dimension that fails strict PDF number clearance,
            // never touching pre-existing manual dimensions (< prev_len).
            if let Ok(rebuilt_page) = self.drawing_page(sheet) {
                let blocked = crate::drawing::automation::blocked_new_annotation_indices(&rebuilt_page, prev_len);
                if !blocked.is_empty() {
                    let mut cleaned = self.graph.nodes()[ix as usize].metadata.clone();
                    if let Some(arr) = cleaned.get_mut(METADATA_KEY).and_then(Value::as_array_mut) {
                        let mut kept = Vec::with_capacity(arr.len().saturating_sub(blocked.len()));
                        for (idx, item) in arr.drain(..).enumerate() {
                            if !blocked.contains(&idx) {
                                kept.push(item);
                            }
                        }
                        *arr = kept;
                    }
                    self.graph.set_metadata(ix, cleaned);
                }
            }
        }
        Ok(self.rebuild())
    }

    fn update_drawing_dimension(&mut self, sheet: &str, previous: DrawingAnnotation, dimension: DrawingAnnotation) -> Result<Value, String> {
        use crate::drawing::dimensions::METADATA_KEY;
        let ix = self.find(sheet)?;
        if previous.view() != dimension.view() || std::mem::discriminant(&previous) != std::mem::discriminant(&dimension) {
            return Err("an update must keep the same view and dimension kind".into());
        }
        let page = self.drawing_page(sheet)?;
        if !page.dimension_resolves(&dimension) {
            return Err(format!("drawing dimension has invalid anchors on sheet `{sheet}`"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        if metadata.contains_key(crate::drawing::TABLE_KEY) {
            return Err("Cannot change dimensions on a linked table sheet".into());
        }
        let previous = serde_json::to_value(previous).map_err(|e| e.to_string())?;
        let dimensions = metadata.get_mut(METADATA_KEY).and_then(Value::as_array_mut).ok_or("drawing dimensions are missing")?;
        let index = dimensions
            .iter()
            .position(|entry| {
                serde_json::from_value::<DrawingAnnotation>(entry.clone())
                    .ok()
                    .and_then(|annotation| serde_json::to_value(annotation).ok())
                    .is_some_and(|value| value == previous)
            })
            .ok_or("the previous dimension was not found on the sheet")?;
        dimensions[index] = serde_json::to_value(dimension).map_err(|e| e.to_string())?;
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn check_drawing_normcontrol(&mut self, sheet: &str) -> Result<Value, String> {
        let ix = self.find(sheet)?;
        let (standard, snapshot) = {
            let node = &self.graph.nodes()[ix as usize];
            let Op::DrawingSheet { standard, .. } = &node.op else {
                return Err(format!("`{sheet}` is not a drawing sheet"));
            };
            (standard.clone(), node.metadata.get(crate::drawing::STANDARD_KEY).cloned())
        };
        let template = match snapshot {
            Some(snapshot) => crate::drawing::resolve_standard(&snapshot)?,
            None => crate::drawing::load_standard(&standard, self.project().as_deref())?,
        };
        let page = self.drawing_page(sheet)?;
        let report = crate::drawing::automation::analyze_leaders_and_tt_normcontrol(&page, &template.automation);
        serde_json::to_value(report).map_err(|e| e.to_string())
    }

    #[allow(clippy::too_many_arguments)]
    fn set_dimension_semantics(
        &mut self,
        sheet: &str,
        index: usize,
        reference: Option<bool>,
        role: Option<mcadr_drawing::dimension::DimensionRole>,
        qualifier: Option<mcadr_drawing::dimension::DimensionQualifier>,
        surface_link: Option<mcadr_drawing::dimension::SurfaceLink>,
    ) -> Result<Value, String> {
        use crate::drawing::dimensions::METADATA_KEY;
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, mcadr_ops::Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        let annotations = metadata.get_mut(METADATA_KEY).and_then(Value::as_array_mut).ok_or("drawing dimensions are missing")?;
        let entry = annotations.get_mut(index).ok_or_else(|| format!("drawing annotation index {index} is out of range"))?;
        let mut annotation: DrawingAnnotation = serde_json::from_value(entry.clone()).map_err(|e| format!("invalid drawing annotation: {e}"))?;
        if matches!(annotation, DrawingAnnotation::Leader(_)) {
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
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn set_all_dimensions_reference(&mut self, sheet: &str, enabled: bool) -> Result<Value, String> {
        use crate::drawing::dimensions::ALL_DIMENSIONS_REFERENCE_KEY;
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, mcadr_ops::Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        if enabled {
            metadata.insert(ALL_DIMENSIONS_REFERENCE_KEY.into(), Value::Bool(true));
        } else {
            metadata.remove(ALL_DIMENSIONS_REFERENCE_KEY);
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn mute_normcontrol_issue(&mut self, sheet: &str, key: &str, muted: bool) -> Result<Value, String> {
        use crate::drawing::dimensions::MUTED_NORMCONTROL_ISSUES_KEY;
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, mcadr_ops::Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let key = key.trim();
        if key.is_empty() {
            return Err("muted norm-control issue key must not be empty".into());
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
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
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn clear_muted_normcontrol_issues(&mut self, sheet: &str) -> Result<Value, String> {
        use crate::drawing::dimensions::MUTED_NORMCONTROL_ISSUES_KEY;
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, mcadr_ops::Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        metadata.remove(MUTED_NORMCONTROL_ISSUES_KEY);
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn sync_reference_technical_requirements(&mut self, sheet: &str) -> Result<Value, String> {
        use crate::drawing::dimensions::TECHNICAL_REQUIREMENTS_KEY;
        let ix = self.find(sheet)?;
        let (standard, snapshot) = {
            let node = &self.graph.nodes()[ix as usize];
            let Op::DrawingSheet { standard, .. } = &node.op else {
                return Err(format!("`{sheet}` is not a drawing sheet"));
            };
            (standard.clone(), node.metadata.get(crate::drawing::STANDARD_KEY).cloned())
        };
        let template = match snapshot {
            Some(snapshot) => crate::drawing::resolve_standard(&snapshot)?,
            None => crate::drawing::load_standard(&standard, self.project().as_deref())?,
        };
        let page = self.drawing_page(sheet)?;
        let lines = crate::drawing::automation::sync_reference_technical_requirements(&page, &template);
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        if lines.is_empty() {
            metadata.remove(TECHNICAL_REQUIREMENTS_KEY);
        } else {
            metadata.insert(TECHNICAL_REQUIREMENTS_KEY.into(), serde_json::to_value(&lines).map_err(|e| e.to_string())?);
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn set_dimension_tolerance(
        &mut self,
        sheet: &str,
        index: usize,
        tolerance: Option<mcadr_drawing::tolerance::DimensionTolerance>,
    ) -> Result<Value, String> {
        if let Some(tolerance) = &tolerance
            && !tolerance.is_valid()
        {
            return Err("invalid dimension tolerance".into());
        }
        use crate::drawing::dimensions::METADATA_KEY;
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        let annotations = metadata.get_mut(METADATA_KEY).and_then(Value::as_array_mut).ok_or("drawing dimensions are missing")?;
        let entry = annotations.get_mut(index).ok_or_else(|| format!("drawing annotation index {index} is out of range"))?;
        let mut annotation: DrawingAnnotation = serde_json::from_value(entry.clone()).map_err(|e| format!("invalid drawing annotation: {e}"))?;
        if !annotation.set_tolerance(tolerance) {
            return Err("this annotation does not support limit deviations".into());
        }
        *entry = serde_json::to_value(annotation).map_err(|e| e.to_string())?;
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn set_general_tolerance(&mut self, sheet: &str, tolerance: Option<mcadr_drawing::tolerance::GeneralTolerance>) -> Result<Value, String> {
        if let Some(tolerance) = &tolerance
            && !tolerance.is_valid()
        {
            return Err("invalid general tolerance".into());
        }
        use crate::drawing::dimensions::TECHNICAL_REQUIREMENTS_KEY;
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        let old_record = metadata
            .get(crate::drawing::GENERAL_TOLERANCE_KEY)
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
        let normalize = |line: &str| line.trim().trim_end_matches('.').trim().to_lowercase();
        if let Some(old_record) = &old_record {
            let key = normalize(old_record);
            lines.retain(|line| normalize(line) != key);
        }
        match &tolerance {
            Some(general) => {
                metadata.insert(crate::drawing::GENERAL_TOLERANCE_KEY.into(), serde_json::to_value(general).map_err(|e| e.to_string())?);
                let record = general.record_text();
                let key = normalize(&record);
                if !lines.iter().any(|line| normalize(line) == key) {
                    lines.push(record);
                }
            }
            None => {
                metadata.remove(crate::drawing::GENERAL_TOLERANCE_KEY);
            }
        }
        if lines.is_empty() {
            metadata.remove(TECHNICAL_REQUIREMENTS_KEY);
        } else {
            metadata.insert(TECHNICAL_REQUIREMENTS_KEY.into(), serde_json::to_value(lines).map_err(|e| e.to_string())?);
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn set_sheet_tolerance_table(&mut self, sheet: &str, table: Option<crate::drawing::ToleranceTableConfig>) -> Result<Value, String> {
        if let Some(table) = &table
            && !table.is_valid()
        {
            return Err("tolerance table origin must be finite".into());
        }
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        match table {
            Some(table) => {
                metadata.insert(crate::drawing::TOLERANCE_TABLE_KEY.into(), serde_json::to_value(&table).map_err(|e| e.to_string())?);
            }
            None => {
                metadata.remove(crate::drawing::TOLERANCE_TABLE_KEY);
                metadata.remove(crate::drawing::TOLERANCE_TABLE_ORIGIN_KEY);
            }
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn set_sheet_tolerance_table_origin(&mut self, sheet: &str, origin: Option<[f64; 2]>) -> Result<Value, String> {
        if let Some(origin) = origin
            && !origin.iter().all(|value| value.is_finite())
        {
            return Err("tolerance table origin must be finite".into());
        }
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        match origin {
            Some(origin) => {
                metadata.insert(crate::drawing::TOLERANCE_TABLE_ORIGIN_KEY.into(), serde_json::to_value(origin).map_err(|e| e.to_string())?);
                if !metadata.contains_key(crate::drawing::TOLERANCE_TABLE_KEY) {
                    metadata.insert(
                        crate::drawing::TOLERANCE_TABLE_KEY.into(),
                        serde_json::to_value(crate::drawing::ToleranceTableConfig::default()).map_err(|e| e.to_string())?,
                    );
                }
            }
            None => {
                metadata.remove(crate::drawing::TOLERANCE_TABLE_ORIGIN_KEY);
                if let Some(config) = metadata.get_mut(crate::drawing::TOLERANCE_TABLE_KEY).and_then(Value::as_object_mut) {
                    config.remove("origin");
                }
            }
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn set_tolerance_zone_boundaries(&mut self, sheet: &str, boundaries: Vec<crate::drawing::ToleranceZoneBoundary>) -> Result<Value, String> {
        if let Some(boundary) = boundaries.iter().find(|boundary| !boundary.is_valid()) {
            return Err(format!("invalid tolerance zone boundary at {:?}", boundary.points));
        }
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        if boundaries.is_empty() {
            metadata.remove(crate::drawing::TOLERANCE_ZONE_BOUNDARIES_KEY);
        } else {
            metadata.insert(crate::drawing::TOLERANCE_ZONE_BOUNDARIES_KEY.into(), serde_json::to_value(&boundaries).map_err(|e| e.to_string())?);
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn set_tolerance_notes(&mut self, sheet: &str, notes: Vec<crate::drawing::ToleranceNote>) -> Result<Value, String> {
        if notes.iter().any(|note| !note.is_valid()) {
            return Err("tolerance note text must not be empty".into());
        }
        use crate::drawing::dimensions::TECHNICAL_REQUIREMENTS_KEY;
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        let old_notes: Vec<crate::drawing::ToleranceNote> = metadata
            .get(crate::drawing::TOLERANCE_NOTES_KEY)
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
            metadata.remove(crate::drawing::TOLERANCE_NOTES_KEY);
        } else {
            metadata.insert(crate::drawing::TOLERANCE_NOTES_KEY.into(), serde_json::to_value(&notes).map_err(|e| e.to_string())?);
        }
        if lines.is_empty() {
            metadata.remove(TECHNICAL_REQUIREMENTS_KEY);
        } else {
            metadata.insert(TECHNICAL_REQUIREMENTS_KEY.into(), serde_json::to_value(lines).map_err(|e| e.to_string())?);
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn set_technical_requirements(&mut self, sheet: &str, lines: Vec<String>) -> Result<Value, String> {
        use crate::drawing::dimensions::TECHNICAL_REQUIREMENTS_KEY;
        let ix = self.find(sheet)?;
        if !matches!(self.graph.nodes()[ix as usize].op, mcadr_ops::Op::DrawingSheet { .. }) {
            return Err(format!("`{sheet}` is not a drawing sheet"));
        }
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        let cleaned: Vec<String> = lines.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
        if !cleaned.is_empty() && metadata.contains_key(crate::drawing::TABLE_KEY) {
            return Err("Cannot add technical requirements to a linked table sheet".into());
        }
        if cleaned.is_empty() {
            metadata.remove(TECHNICAL_REQUIREMENTS_KEY);
        } else {
            metadata.insert(TECHNICAL_REQUIREMENTS_KEY.to_owned(), serde_json::to_value(cleaned).map_err(|e| e.to_string())?);
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    /// Applies an inline title-block edit to an embedded drawing sheet (and to this model's
    /// document properties / project file when targeted).
    pub fn apply_sheet_title_block_edit(&mut self, edit: &crate::drawing::TitleBlockEdit) -> Result<Value, String> {
        if edit.has_project_changes() {
            let project = self.project().ok_or("no active project directory for project property write-back")?;
            crate::drawing::write_project_properties(&project, &edit.project_set, &edit.project_remove)?;
        }
        if edit.has_model_changes() {
            crate::drawing::properties::apply_doc_property_edits(&mut self.doc, self.active.as_deref(), &edit.model_set, &edit.model_remove)?;
        }
        let ix = self.find(&edit.sheet)?;
        let mut op = self.graph.nodes()[ix as usize].op.clone();
        let Op::DrawingSheet { properties, .. } = &mut op else {
            return Err(format!("`{}` is not a drawing sheet", edit.sheet));
        };
        for key in &edit.drawing_remove {
            properties.remove(key);
        }
        for (k, v) in &edit.drawing_set {
            properties.insert(k.clone(), v.clone());
        }
        for key in &edit.sheet_remove {
            properties.remove(key);
        }
        for (k, v) in &edit.sheet_set {
            properties.insert(k.clone(), v.clone());
        }
        let _ = self.graph.set_op(ix, op);
        let mut metadata = self.graph.nodes()[ix as usize].metadata.clone();
        let cleaned: BTreeMap<String, mcadr_drawing::sheet::TitleCellOverride> =
            edit.cell_overrides.iter().filter(|(_, ov)| !ov.is_empty()).map(|(k, v)| (k.clone(), v.clone())).collect();
        if cleaned.is_empty() {
            metadata.remove(crate::drawing::TITLE_BLOCK_OVERRIDES_KEY);
        } else {
            metadata.insert(crate::drawing::TITLE_BLOCK_OVERRIDES_KEY.into(), serde_json::to_value(&cleaned).map_err(|e| e.to_string())?);
        }
        self.graph.set_metadata(ix, metadata);
        Ok(self.rebuild())
    }

    fn accept_standard(&mut self, ix: NodeIx) -> Result<(), String> {
        let node = &self.graph.nodes()[ix as usize];
        let Op::DrawingSheet { standard, .. } = &node.op else { return Err(format!("`{}` is not a drawing sheet", node.name)) };
        let template = crate::drawing::load_standard(standard, self.project().as_deref())?;
        let mut metadata = node.metadata.clone();
        metadata.insert(crate::drawing::STANDARD_KEY.into(), json!(template));
        self.graph.set_metadata(ix, metadata);
        Ok(())
    }

    /// Projection counts of the latest drawing preview: `(computed, reused)`.
    pub fn drawing_projection_counts(&self) -> (usize, usize) {
        self.drawing_cache.borrow().counts()
    }

    /// Cut-plane contours of body feature `name` at z = `offset`, in model XY.
    ///
    /// Only the closed intersection rings in the cutting plane are returned, not a section
    /// view, hidden-line removal or hatching. The cache key is the body content hash and the
    /// offset bits; view direction, side, layout, scale and IDs are irrelevant.
    pub fn drawing_section_contours(&self, name: &str, offset: f64) -> Result<Arc<Vec<Vec<Vec2>>>, String> {
        let body = self.body(name)?;
        self.drawing_cache.borrow_mut().section_contours(body, offset)
    }

    /// Cut-plane contour cache counts: `(computed, reused)`.
    pub fn drawing_section_counts(&self) -> (usize, usize) {
        self.drawing_cache.borrow().section_counts()
    }

    /// Active bending equipment/tooling catalog and default rules.
    pub fn bending_config(&self) -> &mcadr_bends::PartBendingConfig {
        &self.bending_config
    }

    /// Replaces the active bending equipment/tooling catalog and default rules.
    pub fn set_bending_config(&mut self, config: mcadr_bends::PartBendingConfig) {
        self.bending_config = config;
    }

    /// Overrides flat-pattern bend-up and bend-down line types used for drawing previews and PDF export.
    pub fn set_flat_bend_line_types(&mut self, up: &str, down: &str) {
        self.flat_bend_line_types = Some((up.to_owned(), down.to_owned()));
    }

    /// Current drawing render settings for previews and PDF export.
    pub fn render_settings(&self) -> crate::drawing::DrawingRenderSettings {
        crate::drawing::DrawingRenderSettings { flat_bend_line_types: self.flat_bend_line_types.clone(), bending_config: self.bending_config.clone() }
    }

    /// Drawing sheets and their fonts for a preview of the current document level.
    pub fn drawing_pages(&self) -> Result<(Vec<crate::drawing::DrawingPage>, mcadr_drawing::font::FontStore), String> {
        let project = self.project();
        let (mut pages, fonts) = {
            let mut cache = self.drawing_cache.borrow_mut();
            cache.reset_counts();
            crate::drawing::document_pages_with_bending(
                &self.graph,
                &self.last,
                project.as_deref(),
                &self.render_settings(),
                Some((&self.doc, self.active.as_deref())),
                &mut cache,
            )?
        };
        if !pages.is_empty() {
            let lib = library::load("drawing", project.as_deref());
            let names: Arc<[String]> = lib.entries.iter().map(|entry| entry.name().to_owned()).collect();
            let mut available = BTreeMap::new();
            for page in &mut pages {
                page.available_standards = Arc::clone(&names);
                let latest = available.entry(page.standard_name.clone()).or_insert_with(|| {
                    lib.one(&page.standard_name).and_then(|entry| crate::drawing::resolve_standard(&entry.element)).map(|template| json!(template))
                });
                let node = &self.graph.nodes()[self.find(&page.name)? as usize];
                if let Some(accepted) = node.metadata.get(crate::drawing::STANDARD_KEY) {
                    page.standard_changes =
                        latest.as_ref().map_err(Clone::clone).and_then(|current| crate::drawing::standard_changes(accepted, current));
                }
            }
        }
        Ok((pages, fonts))
    }

    /// Every command with its description and parameter schema.
    pub fn commands() -> Value {
        let list: Vec<Value> = COMMANDS.iter().map(|c| json!({"name": c.name, "description": c.description, "params": (c.params)()})).collect();
        json!({"commands": list})
    }

    /// Runs a command. Edits return the rebuild summary. `level` in the parameters runs it in that
    /// level (null: the root), then goes back to the one worked in.
    pub fn execute(&mut self, command: &str, params: &Value) -> Result<Value, String> {
        let c = COMMANDS.iter().find(|c| c.name == command).ok_or_else(|| format!("unknown command `{command}` (see list_commands)"))?;
        let mut p = match params {
            Value::Object(m) => m.clone(),
            Value::Null => Map::new(),
            _ => return Err("params must be an object".into()),
        };
        // `level` of these is what they work on (a library's level, too), not where they run.
        if !matches!(c.name, "activate" | "choose" | "library" | "put_library" | "remove_library" | "drawing" | "extract_drawing")
            && let Some(level) = p.remove("level")
        {
            let back = self.active.clone();
            self.activate(level.as_str().map(String::from))?;
            let result = self.run(c, &p);
            self.activate(back.filter(|b| self.doc.levels.contains_key(b)))?;
            return result;
        }
        self.run(c, &p)
    }

    fn run(&mut self, c: &Command, p: &Map<String, Value>) -> Result<Value, String> {
        if matches!(c.name, "undo" | "redo" | "drawing" | "extract_drawing") {
            return (c.run)(self, p);
        }
        // A command changes the model whole or not at all: one that fails halfway leaves it as
        // it was, and each change is one step of `undo`.
        let (doc, active, graph) = (self.doc.clone(), self.active.clone(), self.graph.clone());
        let results_before = self.last.results.clone();
        let mut result = (c.run)(self, p);
        // A part grown: its mirrors go on its new end (D247). In the root: a variant shows them
        // as the root has them.
        if result.is_ok() && self.active.is_none() && self.graph != graph {
            match crate::levels::mirrors_on_ends(&self.graph) {
                Ok(None) => {}
                Ok(Some(settled)) => {
                    self.graph = settled;
                    let summary = self.rebuild();
                    if let Ok(Value::Object(reply)) = &mut result
                        && let Value::Object(summary) = summary
                    {
                        reply.extend(summary);
                    }
                }
                Err(e) => result = Err(e),
            }
        }
        // The model whole follows the level's graph: what it differs in from its parent kept.
        if result.is_ok()
            && self.graph != graph
            && self.active == active
            && let Err(e) = self.doc.store(self.active.as_deref(), &self.graph)
        {
            result = Err(e);
        }
        // Only an edit changes a shape: another level worked in, or another model, is not one.
        if let Ok(reply) = &mut result
            && self.active == active
            && !matches!(c.name, "new" | "open")
        {
            let changed = self.shape_changes(&graph, &results_before);
            if !changed.is_empty() {
                reply["shape_changed"] = json!(changed);
            }
        }
        match (&result, self.doc == doc) {
            (Err(_), _) => {
                if self.doc != doc || self.graph != graph || self.active != active {
                    (self.doc, self.active, self.graph) = (doc, active, graph);
                    self.rebuild();
                }
            }
            (Ok(_), true) => {}
            (Ok(_), false) if matches!(c.name, "new" | "open") => {
                self.undo.clear();
                self.redo.clear();
            }
            (Ok(_), false) => {
                self.undo.push((doc, active));
                if self.undo.len() > UNDO_DEPTH {
                    self.undo.remove(0);
                }
                self.redo.clear();
            }
        }
        result
    }

    /// Works in level `level` (none: the root): its graph evaluated.
    fn activate(&mut self, level: Option<String>) -> Result<Value, String> {
        let g = self.doc.graph(level.as_deref())?;
        self.active = level;
        self.graph = g;
        let mut reply = self.rebuild();
        reply["level"] = json!(self.active);
        Ok(reply)
    }

    /// The parts level `level` (none: the root; graph `g`) makes, by their final features: the
    /// root, every part; a variant, its part.
    fn output_of(&self, level: Option<&str>, g: &Graph) -> Vec<String> {
        output_of(&self.doc, level, g)
    }

    /// The K-factor feature `ix`'s body is laid flat at: its rule's (D197); without one, its saved
    /// setting (D164); with neither, the K its own features were made with (a flange's relief, a
    /// trim: their cuts lie on the blank as they were made, never apart), else the setting's
    /// default.
    fn flat_k(&self, ix: NodeIx, name: &str, lookup: &impl Fn(&str) -> Result<f64, ExprError>) -> Result<f64, String> {
        flat_k_in_graph(&self.doc, self.active.as_deref(), self.project().as_deref(), &self.graph, ix, name, lookup)
    }

    /// The blank of feature `name` of the level worked in: an `unfold` feature's, or a sheet
    /// or plate body's laid flat as its settings say (D164), with the cuts on its blank only
    /// (D226) made first, in the order of its features.
    pub fn flat_of(&mut self, name: &str) -> Result<Arc<Flat>, String> {
        let ix = self.find(name)?;
        let project = self.project();
        flat_of_in_graph(&self.doc, self.active.as_deref(), project.as_deref(), &self.graph, &self.last, ix, Some(&mut self.flat_memo))
    }

    /// The blanks of what the level worked in makes, by feature: the bodies' (settings as saved)
    /// and `unfold` features'.
    pub fn flats(&mut self) -> Vec<(String, Result<Arc<Flat>, String>)> {
        let mut names = self.output_of(self.active.as_deref(), &self.graph);
        names.extend(self.graph.nodes().iter().filter(|n| matches!(n.op, Op::Unfold { .. })).map(|n| n.name.clone()));
        names.into_iter().map(|n| (n.clone(), self.flat_of(&n))).collect()
    }

    fn flats_report(&mut self) -> Value {
        let proj_props = crate::drawing::project_properties(self.project().as_deref()).unwrap_or_default();
        let list: Vec<Value> = self
            .flats()
            .into_iter()
            .map(|(name, flat)| {
                let set = self.doc.flats.get(&name).cloned().unwrap_or_default();
                let values = parameter_values(self.graph.parameters());
                let lookup = |n: &str| values.get(n).cloned().unwrap_or_else(|| Err(ExprError::Unknown(n.into())));
                let k = self.find(&name).ok().and_then(|ix| self.flat_k(ix, &name, &lookup).ok()).map_or_else(|| json!(set.k_factor), |k| json!(k));
                let (resolved_ori, _) = set.resolved_orientation();
                let mut v = json!({
                    "feature": name,
                    "side": if resolved_ori.flip { "back" } else { "front" },
                    "k_factor": k,
                    "active_orientation": set.active_orientation,
                });
                match flat {
                    Ok(f) => {
                        let [lines, arcs, circles] = f.counts();
                        v["width"] = json!(f.size.x);
                        v["height"] = json!(f.size.y);
                        v["pieces"] = json!({"lines": lines, "arcs": arcs, "circles": circles});
                        v["bend_lines"] = json!(f.bends.len() + f.bend_curves.len());
                        v["symmetry_axes"] = json!(f.symmetry_axes().len());
                        let resolved = resolve_flat_bends(
                            Some(&self.doc),
                            self.active.as_deref(),
                            self.project().as_deref(),
                            &self.graph,
                            &self.last,
                            self.find(&name).ok(),
                            &f,
                            &set,
                            &self.bending_config,
                            &proj_props,
                        );
                        let bends: Vec<Value> = resolved
                            .bends
                            .into_iter()
                            .map(|b| {
                                let faces: Vec<String> = b.faces.iter().map(|id| format!("{id:?}")).collect();
                                json!({
                                    "order": b.order,
                                    "direction": b.direction,
                                    "angle_deg": b.angle_deg,
                                    "inner_angle_deg": b.inner_angle_deg,
                                    "inner_radius": b.inner_radius,
                                    "length": b.bend_length,
                                    "kind": b.kind,
                                    "faces": faces,
                                    "equipment": b.equipment,
                                    "die": b.die,
                                    "punch": b.punch,
                                    "tool_length_mm": b.tool_length_mm,
                                    "note": b.note,
                                    "matched_rule": b.matched_rule,
                                    "diagnostics": b.diagnostics,
                                })
                            })
                            .collect();
                        v["bends"] = json!(bends);
                        if !resolved.diagnostics.is_empty() {
                            v["bend_diagnostics"] = json!(resolved.diagnostics);
                        }
                        if let Some(ref warn) = f.orientation_warning {
                            v["orientation_warning"] = json!(warn);
                        }
                        if !f.overlaps.is_empty() {
                            let places: Vec<Value> = f.overlaps.iter().map(|[a, b]| json!([[a.x, a.y], [b.x, b.y]])).collect();
                            v["overlaps"] = json!(places);
                        }
                    }
                    Err(e) => v["error"] = json!(e),
                }
                v
            })
            .collect();
        json!({ "flats": list })
    }

    /// Each part in the variant chosen for the product, and its body (or why not).
    pub fn product(&self) -> Vec<Part> {
        self.doc
            .parts()
            .into_iter()
            .map(|part| {
                let level = self.doc.chosen(&part);
                let bodies = self.doc.graph(level.as_deref()).map(|g| {
                    let e = self.evaluator.evaluate(&self.doc.built(&g, level.as_deref(), self.project().as_deref()));
                    crate::levels::bodies(&g)
                        .into_iter()
                        .filter(|(begun, _)| *begun == part)
                        .filter_map(|(_, n)| Some((n.clone(), e.results[g.find(&n)? as usize].as_ref().ok()?.clone())))
                        .collect()
                });
                (part, level, bodies)
            })
            .collect()
    }

    /// Whether part `part` is shown in the product.
    pub fn visible(&self, part: &str) -> bool {
        !self.doc.hidden.contains(part)
    }

    /// The level worked in, if any.
    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    /// The part a level is of.
    pub fn part_of(&self, level: &str) -> Option<String> {
        self.doc.part_of(level).ok()
    }

    /// The levels as a tree, what each sets otherwise, and the one worked in.
    fn levels(&self) -> Value {
        let list: Vec<Value> = self
            .doc
            .tree()
            .into_iter()
            .map(|(name, parent, depth)| {
                let l = &self.doc.levels[&name];
                let mut v = json!({"name": name, "parent": parent, "depth": depth, "parameters": l.parameters,
                                   "features": l.features.iter().filter_map(|f| f.get("name").cloned()).collect::<Vec<_>>()});
                match self.doc.changes(&name).and_then(|c| self.doc.graph(Some(&name)).map(|g| (c, g))) {
                    Ok(([changed, own, set, new], g)) => {
                        let part = self.doc.part_of(&name).ok();
                        v["rule"] = json!(part.as_ref().and_then(|p| self.doc.rule(p, Some(&name))));
                        v["part"] = json!(part);
                        v["output"] = json!(self.output_of(Some(&name), &g));
                        v["changed"] = json!(changed);
                        v["own"] = json!(own);
                        v["parameters_set"] = json!(set);
                        v["own_parameters"] = json!(new);
                    }
                    Err(e) => v["error"] = json!(e),
                }
                v
            })
            .collect();
        let parts: Vec<Value> = self
            .doc
            .parts()
            .into_iter()
            .map(|p| {
                json!({"part": p, "name": self.doc.part_name(&p), "chosen": self.doc.chosen(&p), "visible": !self.doc.hidden.contains(&p),
                                "rule": self.doc.rule(&p, None)})
            })
            .collect();
        let environment: Vec<Value> = self
            .doc
            .environment()
            .into_iter()
            .map(|(copy, of)| {
                let title = self.graph.find(&copy).and_then(|i| self.graph.nodes()[i as usize].title.clone());
                json!({"part": copy, "name": title.unwrap_or_else(|| copy.clone()), "of": self.doc.part_name(&of), "visible": !self.doc.hidden.contains(&copy)})
            })
            .collect();
        let sets: Vec<&String> = self.doc.sets.keys().collect();
        json!({"active": self.active, "parts": parts, "environment": environment, "levels": list, "sets": sets, "set": self.doc.current_set()})
    }

    /// Bodies whose shape (pieces, through holes; [`Body::shape`]) an edit changed, by feature:
    /// a hole pushed out of its plate becomes a disc beside it, which no dimension shows.
    fn shape_changes(&self, graph_before: &Graph, before: &[Result<mcadr_graph::ValueRef, mcadr_graph::EvalError>]) -> Vec<Value> {
        let shape = |(shells, holes): (usize, usize)| json!({"pieces": shells, "through_holes": holes});
        self.graph
            .nodes()
            .iter()
            .zip(&self.last.results)
            // A mirror changes with what it mirrors, by design (D247).
            .filter(|(n, _)| !matches!(n.op, Op::Mirror { .. }))
            .filter_map(|(n, now)| {
                let old = graph_before.find(&n.name).and_then(|i| before.get(i as usize))?.as_ref().ok()?;
                let now = now.as_ref().ok()?;
                if std::sync::Arc::ptr_eq(old, now) {
                    return None;
                }
                let (a, b) = (old.body()?.shape(), now.body()?.shape());
                (a != b).then(|| json!({"feature": n.name, "before": shape(a), "after": shape(b)}))
            })
            .collect()
    }

    /// One step back (`undo`) or forward.
    fn step(&mut self, back: bool) -> Result<Value, String> {
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let (d, a) = from.pop().ok_or(if back { "nothing to undo" } else { "nothing to redo" })?;
        to.push((std::mem::replace(&mut self.doc, d), std::mem::replace(&mut self.active, a)));
        let active = self.active.take().filter(|a| self.doc.levels.contains_key(a));
        self.activate(active)
    }

    fn replace(&mut self, mut d: Doc, path: Option<PathBuf>) -> Value {
        // Legacy documents acquire their first snapshot in memory. Opening never rewrites the file.
        let project = workspace::project_of(path.as_deref(), self.project.as_deref());
        let mut snapshots = BTreeMap::new();
        let mut snapshot = |name: &str| {
            snapshots
                .entry(name.to_owned())
                .or_insert_with(|| crate::drawing::load_standard(name, project.as_deref()).ok().map(|template| json!(template)))
                .clone()
        };
        let key = crate::drawing::STANDARD_KEY;
        for ix in 0..d.root.nodes().len() {
            let node = &d.root.nodes()[ix];
            if let Op::DrawingSheet { standard, .. } = &node.op
                && !node.metadata.contains_key(key)
                && let Some(value) = snapshot(standard)
            {
                let mut metadata = node.metadata.clone();
                metadata.insert(key.into(), value);
                d.root.set_metadata(ix as NodeIx, metadata);
            }
        }
        for feature in d.levels.values_mut().flat_map(|level| &mut level.features) {
            if let Some(name) = feature.get("standard").and_then(Value::as_str)
                && feature.get("metadata").and_then(|m| m.get(key)).is_none()
                && let Some(value) = snapshot(name)
                && let Some(metadata) = feature.entry("metadata").or_insert_with(|| json!({})).as_object_mut()
            {
                metadata.insert(key.into(), value);
            }
        }
        self.saved = d.clone();
        self.graph = d.root.clone();
        self.doc = d;
        self.active = None;
        self.path = path;
        self.rebuild()
    }

    fn rebuild(&mut self) -> Value {
        self.last = self.evaluator.evaluate(&self.doc.built(&self.graph, self.active.as_deref(), self.project().as_deref()));
        let failed: Vec<Value> = self.failures().collect();
        let warnings: Vec<Value> = self.warnings().collect();
        json!({"features": self.graph.nodes().len(), "computed": self.last.computed, "reused": self.last.reused, "failed": failed, "warnings": warnings})
    }

    fn rename_in_sketch(&mut self, feature: &str, from: &str, to: &str) -> Result<Value, String> {
        let ix = self.find(feature)?;
        if to.is_empty() || to.contains('.') || from == to || to == mcadr_ops::ORIGIN {
            return Err(format!(
                "the new name must be a different name, without `.` (it would read as a projection's point), not `{}`",
                mcadr_ops::ORIGIN
            ));
        }
        let Ok(Value::Object(mut op)) = serde_json::to_value(&self.graph.nodes()[ix as usize].op) else { return Err("unreadable feature".into()) };
        let sketch = op.get_mut("sketch").and_then(Value::as_object_mut).ok_or_else(|| format!("`{feature}` is not a sketch"))?;
        // The names a sketch defines: its elements', its projections' and their points'.
        let mut defined: Vec<String> = ["points", "lines", "arcs", "circles", "beziers", "measures", "groups", "patterns"]
            .iter()
            .filter_map(|k| sketch.get(*k).and_then(Value::as_object))
            .flat_map(|m| m.keys().cloned())
            .collect();
        let projections: Vec<String> = op.get("project").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default();
        defined.extend(projections.iter().flat_map(|n| [n.clone(), format!("{n}.start"), format!("{n}.end"), format!("{n}.center")]));
        if !defined.iter().any(|n| n == from) {
            return Err(format!("`{feature}` has no `{from}`"));
        }
        if defined.iter().any(|n| n == to) {
            return Err(format!("`{feature}` already has `{to}`"));
        }
        let projection = projections.iter().any(|n| n == from);
        let renamed = |n: &str| match n.strip_prefix(from) {
            Some("") => Some(to.to_string()),
            Some(rest) if projection && rest.starts_with('.') => Some(format!("{to}{rest}")),
            _ => None,
        };
        rename_names(&mut op, &renamed);
        // The levels below change this sketch by its names: theirs follow (D152).
        let below = self.doc.below(self.active.as_deref());
        self.doc.patches_of(&below, feature, |p| rename_names(p, &renamed));
        let mut ops: Vec<(NodeIx, Op)> = vec![(ix, serde_json::from_value(Value::Object(op)).map_err(|e| e.to_string())?)];
        // What a feature of this sketch names in it: a sheet's start point and path, an
        // extrusion's profiles (D191), a revolution's axis and profiles (D206), a plane's points
        // (D204).
        for (j, n) in self.graph.nodes().iter().enumerate().skip(ix as usize + 1).filter(|(_, n)| n.inputs.contains(&ix)) {
            let mut op = n.op.clone();
            let mut follow = |name: &mut String| {
                if let Some(new) = renamed(name) {
                    *name = new;
                }
            };
            match &mut op {
                Op::Sheet { start, path, .. } => start.iter_mut().chain(path.iter_mut()).for_each(&mut follow),
                Op::Extrude { profiles, .. } | Op::Plate { profiles, .. } => profiles.iter_mut().for_each(&mut follow),
                Op::Revolve { axis, profiles, .. } => std::iter::once(axis).chain(profiles.iter_mut()).for_each(&mut follow),
                Op::Rolled { axis, path, .. } => std::iter::once(axis).chain(path.iter_mut()).for_each(&mut follow),
                // Elements of this sketch projected into another (D214).
                Op::Sketch { project, .. } => project
                    .values_mut()
                    .filter(|p| projected_from(self.graph.nodes(), n, p) == Some(ix))
                    .filter_map(|p| p.element.as_mut())
                    .for_each(&mut follow),
                // A plane through points or a line of this sketch (D204).
                Op::Plane { points, line, .. } => {
                    let k = n.inputs.iter().position(|&i| i == ix);
                    points.iter_mut().filter(|p| p.input == k).filter_map(|p| p.point.as_mut()).for_each(&mut follow);
                    line.iter_mut().filter(|l| Some(l.input) == k).for_each(|l| follow(&mut l.line));
                }
                Op::Axis { support: mcadr_ops::AxisSupport::Point(point) } if n.inputs.first() == Some(&ix) => follow(point),
                // A component placed along a line or at a point of this sketch (D260).
                Op::Component { placements, .. } => {
                    let k = n.inputs.iter().position(|&i| i == ix);
                    for placement in placements.iter_mut() {
                        match placement {
                            Placement::Line(l) if Some(l.input) == k => follow(&mut l.line),
                            Placement::Point(a) if Some(a.input) == k => a.point.as_mut().into_iter().for_each(&mut follow),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            if op != n.op {
                ops.push((j as NodeIx, op));
            }
        }
        let before = self.last.results.clone();
        for (j, op) in ops {
            self.graph.set_op(j, op).map_err(|e| e.to_string())?;
        }
        let summary = self.rebuild();
        // References by ID downstream: the same element, found by its unchanged geometry.
        let mut lost = Vec::new();
        let mut remapped = Vec::new();
        for (j, n) in self.graph.nodes().iter().enumerate().skip(ix as usize + 1) {
            let mut op = n.op.clone();
            let mut changed = false;
            // The ID `id` of an element of input `input`'s body, found again in its new body.
            let mut again = |input: Option<NodeIx>, id: &mut String, kinds: &[Kind], what: String| {
                let Some(input) = input else { return };
                let (Some(old), Some(new)) = (body_of(&before, input), body_of(&self.last.results, input)) else { return };
                match find_again(old, new, id, kinds) {
                    Some(found) if found != *id => {
                        *id = found;
                        changed = true;
                    }
                    Some(_) => {}
                    None => lost.push(what),
                }
            };
            let first = n.inputs.first().copied();
            match &mut op {
                Op::Sketch { face, project, .. } => {
                    if let Some(f) = face {
                        again(first, f, &[Kind::Face], format!("{}: face", n.name));
                    }
                    for (pn, pr) in project.iter_mut() {
                        let input = projected_from(self.graph.nodes(), n, pr);
                        if let Some(id) = &mut pr.id {
                            again(input, id, &[Kind::Vertex, Kind::Edge], format!("{}: projection `{pn}`", n.name));
                        }
                        if let Some(f) = &mut pr.face {
                            again(input, f, &[Kind::Face], format!("{}: projection `{pn}`", n.name));
                        }
                    }
                }
                Op::Unfold { face, .. } => again(first, face, &[Kind::Face], format!("{}: face", n.name)),
                _ => {}
            }
            if changed {
                remapped.push((j as NodeIx, op));
            }
        }
        let found_again = remapped.len();
        for (j, op) in remapped {
            self.graph.set_op(j, op).map_err(|e| e.to_string())?;
        }
        if found_again > 0 {
            self.rebuild();
        }
        let failed: Vec<Value> = self.failures().collect();
        Ok(json!({"renamed": {"from": from, "to": to}, "features_with_ids_found_again": found_again, "lost": lost, "failed": failed,
                  "computed": summary["computed"]}))
    }

    fn feature_group(&mut self, p: &Map<String, Value>) -> Result<Value, String> {
        let name = text(p, "name")?;
        let editing = p.get("editing").map(|v| v.as_bool().ok_or("`editing` must be a boolean")).transpose()?.unwrap_or(false);
        let nodes = self.graph.nodes();
        let group = if editing {
            let ix = self.find(name)?;
            if !matches!(nodes[ix as usize].op, Op::FeatureGroup { .. }) {
                return Err(format!("`{name}` is not a feature group"));
            }
            Some(ix)
        } else {
            None
        };
        if p.contains_key("body") || p.contains_key("edges") {
            if p.contains_key("members") {
                return Err("choose either features or edges for the group".into());
            }
            let body = text(p, "body")?;
            let input = self.find(body)?;
            if let Some(ix) = group
                && (!matches!(&nodes[ix as usize].op, Op::FeatureGroup { edges } if !edges.is_empty())
                    || nodes[ix as usize].inputs.as_slice() != [input])
            {
                return Err("an edge group must keep its input body".into());
            }
            let edges = p.get("edges").and_then(Value::as_array).filter(|edges| !edges.is_empty()).ok_or("choose at least one edge")?;
            let mut unique = BTreeSet::new();
            for edge in edges {
                let id = edge.as_str().and_then(TopoId::parse).ok_or("group edges must be topology IDs")?;
                if !unique.insert(id) {
                    return Err(format!("edge `{id:?}` is listed more than once"));
                }
            }
            let edges: Vec<_> = unique.into_iter().map(|id| format!("{id:?}")).collect();
            let op = Op::FeatureGroup { edges: edges.clone() };
            op.eval(TopoId(0), &[self.value(body)?]).map_err(|e| e.to_string())?;
            let ix = if let Some(ix) = group {
                self.graph.set_op(ix, op).map_err(|e| e.to_string())?;
                ix
            } else {
                let body = &nodes[input as usize].name;
                let fields = Map::from_iter([
                    ("name".into(), json!(name)),
                    ("op".into(), json!("feature_group")),
                    ("inputs".into(), json!([body])),
                    ("edges".into(), json!(edges)),
                ]);
                add_feature(&mut self.graph, fields)?
            };
            return Ok(self.rebuild_recording(ix));
        }
        if group.is_some_and(|ix| matches!(&nodes[ix as usize].op, Op::FeatureGroup { edges } if !edges.is_empty())) {
            return Err("an edge group needs edges".into());
        }
        let members = p.get("members").and_then(Value::as_array).filter(|members| !members.is_empty()).ok_or("choose at least one body feature")?;
        let mut chosen = BTreeSet::new();
        for member in members {
            let member = member.as_str().ok_or("group members must be feature names")?;
            let ix = self.find(member)?;
            let op = &nodes[ix as usize].op;
            if matches!(op, Op::FeatureGroup { .. }) || !crate::levels::makes_body(op) {
                return Err(format!("`{member}` must be a body feature"));
            }
            if group.is_some_and(|group| ix >= group) {
                return Err(format!("`{member}` must precede group `{name}`"));
            }
            if !chosen.insert(ix) {
                return Err(format!("`{member}` is listed more than once"));
            }
        }
        let &last = chosen.last().ok_or("select at least one feature")?;
        let history: BTreeSet<_> = crate::levels::body_chain(&self.graph, last).collect();
        if !chosen.is_subset(&history) {
            return Err("group members must belong to one body history".into());
        }
        for (ix, node) in nodes.iter().enumerate() {
            if Some(ix as NodeIx) != group
                && matches!(&node.op, Op::FeatureGroup { edges } if edges.is_empty())
                && let Some(member) = node.inputs.iter().find(|&&member| chosen.contains(&member))
            {
                return Err(format!("`{}` already belongs to group `{}`", nodes[*member as usize].name, node.name));
            }
        }
        let ix = if let Some(ix) = group {
            let inputs: Vec<_> = chosen.into_iter().collect();
            self.graph.set_inputs(ix, &inputs).map_err(|e| e.to_string())?;
            ix
        } else {
            let inputs: Vec<_> = chosen.into_iter().map(|ix| nodes[ix as usize].name.as_str()).collect();
            let fields = Map::from_iter([("name".into(), json!(name)), ("op".into(), json!("feature_group")), ("inputs".into(), json!(inputs))]);
            add_feature(&mut self.graph, fields)?
        };
        Ok(self.rebuild_recording(ix))
    }

    fn sheet_transform_edit(&self, p: &Map<String, Value>, name: &str, kinds: &[&str]) -> Result<Option<(NodeIx, NodeIx)>, String> {
        let editing = p.get("editing").map(|v| v.as_bool().ok_or("`editing` must be a boolean")).transpose()?.unwrap_or(false);
        if !editing {
            return Ok(None);
        }
        let ix = self.find(name)?;
        let nodes = self.graph.nodes();
        let feature = &nodes[ix as usize];
        if !kinds.contains(&feature.op.kind()) {
            return Err(format!("`{name}` is not a {}", kinds.join(" or ")));
        }
        let body = feature.inputs.first().copied().ok_or_else(|| format!("`{name}` has no input body"))?;
        if p.contains_key("body") && text(p, "body")? != nodes[body as usize].name {
            return Err(format!("the body of `{name}` cannot be changed"));
        }
        Ok(Some((ix, body)))
    }

    fn store_sheet_transform(
        &mut self,
        name: &str,
        editing: Option<(NodeIx, NodeIx)>,
        inputs: &[NodeIx],
        mut fields: Map<String, Value>,
    ) -> Result<Value, String> {
        let ix = if let Some((ix, _)) = editing {
            let op = serde_json::from_value(Value::Object(fields)).map_err(|e| format!("`{name}`: {e}"))?;
            self.graph.set_operation(ix, op, inputs).map_err(|e| e.to_string())?;
            ix
        } else {
            fields.insert("name".into(), json!(name));
            fields.insert("inputs".into(), json!(inputs.iter().map(|&i| self.graph.nodes()[i as usize].name.as_str()).collect::<Vec<_>>()));
            add_feature(&mut self.graph, fields)?
        };
        let summary = self.rebuild_recording(ix);
        if editing.is_some() {
            self.value(name)?;
        }
        Ok(summary)
    }

    /// Maps each effective source to its selected group, if any, in history order.
    fn sheet_transform_selection(&self, p: &Map<String, Value>) -> Result<BTreeMap<NodeIx, Option<NodeIx>>, String> {
        let sources = p.get("sources").and_then(Value::as_array).filter(|sources| !sources.is_empty()).ok_or("choose at least one sheet feature")?;
        let selected =
            sources.iter().map(|source| self.find(source.as_str().ok_or("sources must be feature names")?)).collect::<Result<BTreeSet<_>, _>>()?;
        let nodes = self.graph.nodes();
        let mut chosen = BTreeMap::new();
        for ix in selected {
            let node = &nodes[ix as usize];
            if matches!(&node.op, Op::FeatureGroup { edges } if !edges.is_empty()) {
                return Err(format!("`{}` contains edges, use a group of operations", node.name));
            }
            let group = matches!(node.op, Op::FeatureGroup { .. }).then_some(ix);
            let members = if group.is_some() { node.inputs.as_slice() } else { std::slice::from_ref(&ix) };
            for &member in members {
                if chosen.insert(member, group).is_some() {
                    return Err(format!("`{}` is selected more than once", nodes[member as usize].name));
                }
            }
        }
        Ok(chosen)
    }

    fn pattern_cuts(&mut self, p: &Map<String, Value>) -> Result<Value, String> {
        let name = text(p, "name")?;
        let editing = self.sheet_transform_edit(p, name, &["pattern_cuts"])?;
        let supplied = p
            .get("instances")
            .map(|value| serde_json::from_value::<Vec<PatternInstance>>(value.clone()).map_err(|e| format!("`instances`: {e}")))
            .transpose()?;
        let instances = supplied.as_deref().unwrap_or_else(|| match editing.map(|(ix, _)| &self.graph.nodes()[ix as usize].op) {
            Some(Op::PatternCuts { instances, .. }) => instances,
            _ => &[],
        });
        if p.contains_key("axis") {
            if supplied.is_some() || !instances.is_empty() {
                return Err("instance overrides require a grid pattern".into());
            }
            if p.contains_key("grow_x") || p.contains_key("grow_y") {
                return Err("step growth requires a grid pattern".into());
            }
        }
        mcadr_ops::validate_pattern_instances(instances).map_err(|e| format!("`instances`: {e}"))?;
        let chosen = self.sheet_transform_selection(p)?;
        let finals = self.last.finals(&self.graph);
        let contains_sources = |target| {
            let history: BTreeSet<_> = crate::levels::body_chain(&self.graph, target).collect();
            chosen.keys().all(|ix| history.contains(ix))
        };
        let target = if let Some((_, body)) = editing {
            if !contains_sources(body) {
                return Err("the source features must be in the history before the pattern".into());
            }
            body
        } else if p.contains_key("body") {
            let body = text(p, "body")?;
            let target = self.find(body)?;
            if !finals.contains(&target) || !contains_sources(target) {
                return Err(format!("`{body}` must be the current body containing all the source features"));
            }
            target
        } else {
            let mut targets = finals.into_iter().filter(|&target| contains_sources(target));
            let target = targets.next().ok_or("the source features must belong to one current body")?;
            if targets.next().is_some() {
                return Err("the source features belong to several bodies: give `body`".into());
            }
            target
        };
        let nodes = self.graph.nodes();
        let body = nodes[target as usize].name.as_str();
        self.body(body)?;
        let mut inputs = vec![target];
        let mut groups = BTreeSet::new();
        for (ix, group) in chosen {
            let node = &nodes[ix as usize];
            let before = match (&node.op, node.inputs.as_slice()) {
                (
                    Op::Extrude { mode: mcadr_ops::Mode::Cut | mcadr_ops::Mode::Join, through: true, wall: true, blank_only: false, .. },
                    [before, sketch],
                ) => {
                    if group.is_none() {
                        inputs.extend([ix, *sketch]);
                    }
                    *before
                }
                (Op::Component { part, .. }, [before, sketch]) if part.forming.is_some() => {
                    if group.is_none() {
                        inputs.extend([ix, *sketch]);
                    }
                    *before
                }
                (Op::EdgeFinish { .. }, [before]) if group.is_some() => *before,
                (Op::MirrorCuts { .. }, [before, ..]) if group.is_none() => {
                    for [_, _, sketch] in self.mirror_cut_sources(ix)? {
                        inputs.extend([ix, sketch]);
                    }
                    *before
                }
                _ if group.is_some() => {
                    return Err(format!("group member `{}` must be a through cut, addition of sheet metal or edge finish", node.name));
                }
                _ => return Err(format!("`{}` must be a through cut, cut mirror or addition of sheet metal", node.name)),
            };
            self.value(&node.name)?;
            if self.last.results[ix as usize]
                .as_ref()
                .ok()
                .zip(self.last.results[before as usize].as_ref().ok())
                .is_some_and(|(source, input)| Arc::ptr_eq(source, input))
            {
                return Err(format!("`{}` is disabled", node.name));
            }
            if let Some(group) = group
                && groups.insert(group)
            {
                inputs.push(group);
            }
        }
        let mut fields = Map::from_iter([("op".into(), json!("pattern_cuts"))]);
        let positive_count = |key| {
            p.get(key)
                .and_then(Value::as_u64)
                .and_then(|value| u32::try_from(value).ok())
                .filter(|&value| value > 0)
                .ok_or_else(|| format!("`{key}` must be an integer between 1 and {}", u32::MAX))
        };
        let number =
            |key| p.get(key).filter(|value| value.is_number() || value.is_string()).ok_or_else(|| format!("`{key}` must be a number or expression"));
        if p.contains_key("axis") {
            let axis = text(p, "axis")?;
            let support = self.find(axis)?;
            let value = self.value(axis)?;
            let mut circular = json!({"count": positive_count("count")?, "angle": number("angle")?});
            if p.contains_key("face") {
                if p.contains_key("edge") {
                    return Err("choose one axis support".into());
                }
                let face = text(p, "face")?;
                let body = value.body().ok_or("a face axis needs a body")?;
                mcadr_ops::WorkAxis::from_face(body, face).map_err(|e| e.to_string())?;
                circular["face"] = json!(face);
            } else if p.contains_key("edge") {
                let edge = text(p, "edge")?;
                let id = TopoId::parse(edge).ok_or("invalid edge ID")?;
                let body = value.body().ok_or("an edge axis needs a body")?;
                if body.edges().iter().find(|edge| edge.id == id).and_then(|edge| mcadr_ops::WorkAxis::from_edge(body, edge)).is_none() {
                    return Err("choose a straight edge for the circular pattern".into());
                }
                circular["edge"] = json!(edge);
            } else if !matches!(value, mcadr_ops::Value::Axis(_)) {
                return Err("choose a work axis for the circular pattern".into());
            }
            inputs.push(support);
            fields.insert("circular".into(), circular);
        } else {
            for key in ["count_x", "count_y"] {
                fields.insert(key.into(), json!(positive_count(key)?));
            }
            for key in ["step_x", "step_y"] {
                fields.insert(key.into(), number(key)?.clone());
            }
            for key in ["grow_x", "grow_y"] {
                if p.contains_key(key) {
                    fields.insert(key.into(), number(key)?.clone());
                }
            }
            if !instances.is_empty() {
                fields.insert("instances".into(), json!(instances));
            }
        }
        self.store_sheet_transform(name, editing, &inputs, fields)
    }

    fn mirror_cuts(&mut self, p: &Map<String, Value>) -> Result<Value, String> {
        let name = text(p, "name")?;
        let editing = self.sheet_transform_edit(p, name, &["mirror_cuts", "mirror_flange"])?;
        let target = match editing {
            Some((_, body)) => body,
            None => self.find(text(p, "body")?)?,
        };
        let body = self.graph.nodes()[target as usize].name.as_str();
        let history: Vec<_> = crate::levels::body_chain(&self.graph, target).collect();
        if editing.is_none()
            && (!self.last.finals(&self.graph).contains(&target) || self.last.results[target as usize].as_ref().ok().and_then(|v| v.body()).is_none())
        {
            return Err(format!("`{body}` must be the current body of the sheet"));
        }
        self.body(body)?;
        let nodes = self.graph.nodes();
        let chosen = self.sheet_transform_selection(p)?;
        for &ix in chosen.keys() {
            if !history.contains(&ix) {
                return Err(format!("`{}` is outside the history of `{body}`", nodes[ix as usize].name));
            }
        }
        let base = p.get("base");
        let face = p.get("face");
        let support = p.get("support").map(|_| text(p, "support")).transpose()?;
        let auto = p.get("auto").map(|v| v.as_bool().ok_or("`auto` must be a boolean")).transpose()?.unwrap_or(false);
        let has_plane = base.is_some() || support.is_some() || face.is_some();
        if (base.is_some() && (support.is_some() || face.is_some())) || auto == has_plane {
            return Err("choose one mirror plane: an origin plane, a work plane or a planar face".into());
        }
        let flange_at = history.iter().position(|ix| chosen.contains_key(ix) && matches!(self.graph.nodes()[*ix as usize].op, Op::Flange { .. }));
        if auto && flange_at.is_none() {
            return Err("automatic mirroring requires a flange".into());
        }
        let mut inputs = vec![target];
        let op = if let Some(at) = flange_at {
            let nodes = self.graph.nodes();
            let flange = &nodes[history[at] as usize];
            let before = flange.inputs[0];
            let newer = &history[..at];
            let after = newer.iter().position(|ix| chosen.contains_key(ix)).map_or(&[][..], |i| &newer[i..]);
            if after.len() + 1 != chosen.len() || after.iter().any(|ix| !chosen.contains_key(ix)) {
                return Err("select the flange and consecutive operations after it in the same body history".into());
            }
            let is_cut = |ix: NodeIx| {
                matches!(nodes[ix as usize].op, Op::Extrude { mode: mcadr_ops::Mode::Cut, through: true, wall: true, blank_only: false, .. })
            };
            for &ix in after.iter().rev() {
                let node = &nodes[ix as usize];
                let cut_pattern = if let Op::PatternCuts { circular, .. } = &node.op {
                    let expanded = self.graph.sheet_transform_inputs(node).map_err(|e| e.to_string())?;
                    let end = expanded.len() - usize::from(circular.is_some());
                    let (sources, remainder) = expanded[1..end].as_chunks::<2>();
                    remainder.is_empty()
                        && sources.iter().all(|&[source, _]| is_cut(source) || matches!(nodes[source as usize].op, Op::MirrorCuts { .. }))
                } else {
                    false
                };
                if !is_cut(ix) && !cut_pattern {
                    return Err(format!("`{}` must be a through cut or a pattern of through cuts", node.name));
                }
            }
            if chosen.values().any(Option::is_some) {
                let mut groups = BTreeSet::new();
                for (ix, group) in chosen {
                    if let Some(group) = group {
                        if groups.insert(group) {
                            inputs.push(group);
                        }
                    } else {
                        inputs.push(ix);
                    }
                }
            } else {
                inputs.extend([before, history[at]]);
                inputs.extend(after.iter().rev().copied());
            }
            "mirror_flange"
        } else {
            let mut groups = BTreeSet::new();
            for (ix, group) in chosen {
                if let Some(group) = group {
                    let node = &nodes[ix as usize];
                    if !matches!(
                        node.op,
                        Op::Extrude { mode: mcadr_ops::Mode::Cut | mcadr_ops::Mode::Join, through: true, wall: true, blank_only: false, .. }
                            | Op::EdgeFinish { .. }
                    ) && !matches!(&node.op, Op::Component { part, .. } if part.forming.is_some())
                    {
                        return Err(format!("group member `{}` must be a through cut, addition of sheet metal, stamp or edge finish", node.name));
                    }
                    if groups.insert(group) {
                        inputs.push(group);
                    }
                } else {
                    for source in self.mirror_cut_sources(ix)? {
                        inputs.extend(source);
                    }
                }
            }
            "mirror_cuts"
        };
        if let Some(support) = support {
            inputs.push(self.find(support)?);
        }
        let mut fields = Map::from_iter([("op".into(), json!(op)), ("external_plane".into(), json!(support.is_some()))]);
        for (key, value) in [("base", base), ("face", face)] {
            if let Some(value) = value {
                fields.insert(key.into(), value.clone());
            }
        }
        self.store_sheet_transform(name, editing, &inputs, fields)
    }

    fn mirror_cut_sources(&self, ix: NodeIx) -> Result<Vec<[NodeIx; 3]>, String> {
        let node = &self.graph.nodes()[ix as usize];
        match (&node.op, node.inputs.as_slice()) {
            (Op::Extrude { mode: mcadr_ops::Mode::Cut, through: true, wall: true, blank_only: false, .. }, &[before, sketch]) => {
                Ok(vec![[ix, before, sketch]])
            }
            (Op::Component { part, .. }, &[before, sketch]) if part.forming.is_some() => Ok(vec![[ix, before, sketch]]),
            (Op::MirrorCuts { external_plane, .. }, [before, ..]) => {
                let expanded = self.graph.sheet_transform_inputs(node).map_err(|e| e.to_string())?;
                let end = expanded.len() - usize::from(*external_plane);
                let (sources, remainder) = expanded[1..end].as_chunks::<3>();
                if !remainder.is_empty() || sources.is_empty() {
                    return Err(format!("`{}` has invalid mirror inputs", node.name));
                }
                // Compare the previous mirror to its own input body once per affected face.
                // Multiple original cuts on one face share that comparison.
                let mut seen = BTreeSet::new();
                let mut out = Vec::new();
                for &[_, _, sketch] in sources {
                    let face = self.last.results[sketch as usize]
                        .as_ref()
                        .ok()
                        .and_then(|value| value.sketch())
                        .and_then(|placed| placed.face)
                        .ok_or_else(|| format!("`{}` has lost the face of a source cut", node.name))?;
                    if seen.insert(face) {
                        out.push([ix, *before, sketch]);
                    }
                }
                Ok(out)
            }
            _ => Err(format!("`{}` must be a through cut of sheet metal or a previous mirror of cuts", node.name)),
        }
    }

    /// Rebuilds after feature `ix` was added or edited. A sketch projection given without `at`
    /// gets where it is now, as drawn (D87): later edits upstream that move the projected edge
    /// do not flip the sketch.
    fn rebuild_recording(&mut self, ix: NodeIx) -> Value {
        let summary = self.rebuild();
        let node = &self.graph.nodes()[ix as usize];
        let Some(Ok(Feature::Sketch(placed))) = self.last.results.get(ix as usize).map(|r| r.as_deref()) else {
            return summary;
        };
        if !projections_need_positions(&node.op) {
            return summary;
        }
        let mut op = node.op.clone();
        record_projection_positions(&mut op, placed);
        // What the edit recomputed: the second rebuild only reads the projections back.
        if self.graph.set_op(ix, op).is_ok() {
            self.rebuild();
        }
        summary
    }

    /// What feature `i` does that the engineer should know of, though it was built (D198): codes
    /// with parameters, the window says them in its language; `message` in English.
    fn warnings_of(&self, i: NodeIx) -> Vec<Value> {
        let node = &self.graph.nodes()[i as usize];
        let ok = |j: NodeIx| self.last.results[j as usize].as_ref().ok();
        let (Some(v), Some(inputs)) = (ok(i), node.inputs.iter().map(|&j| ok(j).map(|v| v.as_ref())).collect::<Option<Vec<_>>>()) else {
            return Vec::new();
        };
        // Off: it passed its target on, cut nothing.
        if inputs.first().is_some_and(|t| t.hash() == v.hash()) {
            return Vec::new();
        }
        let Ok(near) = mcadr_ops::near_bends(node.id, &inputs, &node.op) else { return Vec::new() };
        let mut out = Vec::new();
        let across = near.iter().filter(|n| n.distance.is_none()).count();
        if let Some(n) = near.iter().find(|n| n.distance.is_none()) {
            out.push(json!({"code": "sheet.cut.across_bend", "profiles": across, "clearance": n.clearance,
                "message": format!("{across} cut(s) across a bend: a hole there distorts on bending")}));
        }
        let closer = near.iter().filter_map(|n| Some((n.distance?, n.clearance))).min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((d, c)) = closer {
            let n = near.len() - across;
            out.push(json!({"code": "sheet.cut.near_bend", "profiles": n, "distance": d, "clearance": c,
                "message": format!("{n} cut(s) closer to a bend line than 2t + R = {c} mm (nearest {d:.2} mm): a hole there distorts on bending")}));
        }
        out
    }

    /// Every feature's warnings, each with the feature's name.
    fn warnings(&self) -> impl Iterator<Item = Value> + '_ {
        (0..self.graph.nodes().len() as NodeIx).flat_map(move |i| {
            self.warnings_of(i).into_iter().map(move |mut w| {
                w["feature"] = json!(self.graph.nodes()[i as usize].name);
                w
            })
        })
    }

    fn failures(&self) -> impl Iterator<Item = Value> + '_ {
        self.graph
            .nodes()
            .iter()
            .zip(&self.last.results)
            .filter_map(|(n, r)| r.as_ref().err().map(|e| json!({"feature": n.name, "error": e.to_string()})))
    }

    /// Gives part `part` rule `rule` (none: no rule), or, in a variant of it, gives the variant
    /// that rule (none: its parent's). The rule must be in the library, of the part's kind; sheet
    /// metal rules come with sheet metal parts (0.4.6).
    fn set_rule(&mut self, part: &str, rule: Option<String>) -> Result<(), String> {
        if let Some(r) = &rule {
            let rules = library::load("rule", self.project().as_deref());
            let e = rules.get(r).ok_or_else(|| format!("no rule `{r}` in the library (`library` with level `rule`)"))?;
            let (kind, of) = (e.element["kind"].as_str().unwrap_or_default(), self.doc.kind(part));
            if kind != of {
                let word = |k: &str| if k == "sheet" { "a sheet metal" } else { "an ordinary" };
                return Err(format!("rule `{r}` is for {} part; `{part}` is {} part, as its first feature made it", word(kind), word(of)));
            }
        }
        match self.active.clone() {
            None => {
                let mut entry = self.doc.parts.get(part).cloned().unwrap_or(Some(crate::levels::PartInfo::default()));
                entry.get_or_insert_default().rule = rule;
                self.doc.put_part(part, entry);
            }
            Some(level) => {
                let of = self.doc.part_of(&level)?;
                if of != part {
                    return Err(format!("level `{level}` is a variant of `{of}`, not of `{part}`"));
                }
                self.doc.levels.get_mut(&level).ok_or_else(|| format!("no level `{level}`"))?.rule = rule;
            }
        }
        Ok(())
    }

    fn find(&self, name: &str) -> Result<NodeIx, String> {
        self.graph.find(name).ok_or_else(|| match self.graph.nodes().iter().find(|n| n.title.as_deref() == Some(name)) {
            Some(n) => format!("no feature named `{name}`; it is the title of feature `{}`: commands take the key", n.name),
            None => format!("no feature named `{name}`"),
        })
    }

    /// The value of feature `name` in the last evaluation, or why there is none.
    pub fn value(&self, name: &str) -> Result<&Feature, String> {
        let ix = self.find(name)?;
        self.last.results[ix as usize].as_deref().map_err(|e| format!("`{name}` failed: {e}"))
    }

    fn body(&self, name: &str) -> Result<&Body, String> {
        self.value(name)?.body().ok_or_else(|| format!("`{name}` is not a body"))
    }

    fn inspect_transform_selection(&self, ix: NodeIx, fields: &mut Map<String, Value>) {
        let nodes = self.graph.nodes();
        let node = &nodes[ix as usize];
        let (start, stride, external_plane) = match &node.op {
            Op::PatternCuts { circular, .. } => (1, 2, circular.is_some()),
            Op::MirrorCuts { external_plane, .. } => (1, 3, *external_plane),
            Op::MirrorFlange { base, face, external_plane, .. } => {
                if base.is_none() && face.is_none() && !external_plane {
                    fields.insert("auto".into(), json!(true));
                }
                let end = node.inputs.len() - usize::from(*external_plane);
                let has_group = node.inputs[1..end].iter().any(|&i| matches!(nodes[i as usize].op, Op::FeatureGroup { .. }));
                (if has_group { 1 } else { 2 }, 1, *external_plane)
            }
            Op::Mirror { .. } => (0, 1, node.inputs.len() > 1),
            _ => return,
        };
        let name = |i: NodeIx| nodes[i as usize].name.as_str();
        let end = node.inputs.len() - usize::from(external_plane);
        fields.insert("body".into(), json!(name(node.inputs[0])));
        if external_plane {
            fields.insert("support".into(), json!(name(node.inputs[end])));
        }
        let mut seen = BTreeSet::new();
        let mut sources = Vec::new();
        let mut at = start;
        while at < end {
            let source = node.inputs[at];
            if seen.insert(source) {
                sources.push(name(source));
            }
            at += if matches!(nodes[source as usize].op, Op::FeatureGroup { .. }) { 1 } else { stride };
        }
        fields.insert("sources".into(), json!(sources));
    }

    /// What the `inspect` command replies.
    pub fn inspect(&self) -> Value {
        let levels = self.levels();
        let features: Vec<Value> = (0..self.graph.nodes().len() as NodeIx)
            .zip(&self.last.results)
            .map(|(i, r)| {
                let mut f = feature_json(&self.graph, i);
                self.inspect_transform_selection(i, &mut f);
                if matches!(&self.graph.nodes()[i as usize].op, Op::FeatureGroup { edges } if edges.is_empty()) {
                    f.insert("members".into(), f["inputs"].clone());
                }
                match r {
                    Ok(v) => {
                        let hash: String = v.hash()[..8].iter().map(|x| format!("{x:02x}")).collect();
                        let status = match v.as_ref() {
                            Feature::Body(_) | Feature::PathFlange(_) | Feature::Formed(_) => v.body().map_or(Value::Null, |b| {
                                json!({"volume": b.volume(), "faces": b.faces().len(), "edges": b.edges().len(), "vertices": b.vertices().len(), "hash": hash})
                            }),
                            Feature::Sketch(s) => {
                                let points: serde_json::Map<String, Value> = s.solved.points.iter().map(|(n, p)| (n.clone(), json!([p.x, p.y]))).collect();
                                // A free point: "plane", or the direction it slides along.
                                let free: Map<String, Value> =
                                    s.solved.free.iter().map(|(n, d)| (n.clone(), d.map_or(json!("plane"), |d| json!([d.x, d.y])))).collect();
                                let [o, x, y, z] = s.frame;
                                let frame = json!({"origin": o, "x": x, "y": y, "normal": z});
                                // A pattern's totals: copies (punches), the profiles they make, the
                                // area they open, and of a region filled its share.
                                let patterns: Map<String, Value> = s
                                    .patterns
                                    .iter()
                                    .map(|p| {
                                        let n = p.at.len() as f64;
                                        let mut t = json!({"copies": p.at.len() + p.chains.len(), "profiles": p.at.len() * p.loops, "open_area": p.area * n});
                                        if let Some(r) = p.region.filter(|r| *r > 0.0) {
                                            t["region_area"] = json!(r);
                                            t["open_share"] = json!(p.area * n / r);
                                        }
                                        (p.name.clone(), t)
                                    })
                                    .collect();
                                let mut sketch = json!({"dof": s.solved.dof, "free": free, "points": points, "measures": s.solved.measures, "frame": frame});
                                if !patterns.is_empty() {
                                    sketch["patterns"] = Value::Object(patterns);
                                }
                                json!({"sketch": sketch, "hash": hash})
                            }
                            Feature::Flat(f) => {
                                let [lines, arcs, circles] = f.counts();
                                json!({"flat": {"width": f.size.x, "height": f.size.y, "lines": lines, "arcs": arcs, "circles": circles}, "hash": hash})
                            }
                            Feature::Plane(p) => json!({"plane": {"origin": p.origin, "x_axis": p.x_axis, "normal": p.normal}, "hash": hash}),
                            Feature::Axis(a) => json!({"axis": {"origin": a.origin, "direction": a.direction}, "hash": hash}),
                            Feature::FeatureGroup | Feature::EdgeGroup(_) => json!({"hash": hash}),
                            Feature::DrawingSheet(s) => json!({"sheet": {"standard": s.standard, "format": s.format}, "hash": hash}),
                        };
                        f.insert("status".into(), status);
                        let warnings = self.warnings_of(i);
                        if !warnings.is_empty() {
                            f.insert("warnings".into(), json!(warnings));
                        }
                    }
                    Err(e) => {
                        f.insert("error".into(), Value::String(e.to_string()));
                    }
                }
                Value::Object(f)
            })
            .collect();
        let values = parameter_values(self.graph.parameters());
        let parameters: serde_json::Map<String, Value> = self
            .graph
            .parameters()
            .iter()
            .map(|(n, def)| {
                let v = match &values[n] {
                    Ok(v) => json!({"definition": def, "value": v}),
                    Err(e) => json!({"definition": def, "error": e.to_string()}),
                };
                (n.clone(), v)
            })
            .collect();
        json!({"file": self.path.as_ref().map(|p| p.display().to_string()), "modified": self.doc != self.saved, "parameters": parameters,
               "level": self.active, "levels": levels["levels"], "parts": levels["parts"], "environment": levels["environment"], "sets": levels["sets"], "set": levels["set"],
               "flats": self.doc.flats,
               "features": features, "step_inexact": crate::inexact_features(&self.graph, &self.last)})
    }
}

/// Renames, in a sketch feature's JSON, every name `renamed` maps: keys of the element maps and
/// of `project`, and every string naming an element. Expressions (`value`, `degrees`,
/// `diameter`), constraint kinds and IDs are left alone.
fn rename_names(op: &mut Map<String, Value>, renamed: &impl Fn(&str) -> Option<String>) {
    let rekey = |m: &mut Value| {
        if let Some(m) = m.as_object_mut() {
            *m = std::mem::take(m).into_iter().map(|(k, v)| (renamed(&k).unwrap_or(k), v)).collect();
        }
    };
    if let Some(p) = op.get_mut("project") {
        rekey(p);
    }
    if let Some(sketch) = op.get_mut("sketch") {
        if let Some(sk) = sketch.as_object_mut() {
            for key in ["points", "lines", "arcs", "circles", "beziers", "measures", "groups", "patterns", "metadata"] {
                if let Some(m) = sk.get_mut(key) {
                    rekey(m);
                }
            }
        }
        visit_names(sketch, &mut |s| {
            if let Some(n) = renamed(s) {
                *s = n;
            }
        });
    }
}

/// Calls `f` on every string in a part of a sketch's JSON that names an element: all of them but
/// expressions (`value`, `degrees`, `diameter`), constraint kinds and IDs.
pub fn visit_names(v: &mut Value, f: &mut impl FnMut(&mut String)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter_mut().for_each(|v| visit_names(v, f)),
        Value::Object(m) => {
            for (k, v) in m.iter_mut() {
                // Numbers (or parameters' names), and a pattern's: not elements. Metadata's
                // values are properties, not names: its keys follow a rename on their own (D276).
                if ![
                    "type",
                    "value",
                    "degrees",
                    "diameter",
                    "id",
                    "step",
                    "count",
                    "grow",
                    "angle",
                    "clearance",
                    "skip",
                    "shift",
                    "metadata",
                    "layer",
                ]
                .contains(&k.as_str())
                {
                    visit_names(v, f);
                }
            }
        }
        _ => {}
    }
}

/// The input of sketch feature `node` that projection `p` takes its geometry from: the one named
/// `from`, else the first (D214).
fn projected_from(nodes: &[mcadr_graph::Node], node: &mcadr_graph::Node, p: &mcadr_ops::Projection) -> Option<NodeIx> {
    match &p.from {
        Some(name) => node.inputs.iter().copied().find(|&i| nodes[i as usize].name == *name),
        None => node.inputs.first().copied(),
    }
}

/// The body feature `ix` evaluated to in `results`, if it did.
fn body_of(results: &[Result<mcadr_graph::ValueRef, mcadr_graph::EvalError>], ix: NodeIx) -> Option<&Body> {
    results.get(ix as usize)?.as_ref().ok()?.body()
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Vertex,
    Edge,
    Face,
}

/// The ID in `new` of the element with ID `id` (hex) in `old`, found by its geometry: a vertex by
/// its point, an edge by its ends and curve, a face by its surface and the points of its loops,
/// all compared exactly. None if `old` has no such element or `new` has not exactly one.
fn find_again(old: &Body, new: &Body, id: &str, kinds: &[Kind]) -> Option<String> {
    let id = u128::from_str_radix(id, 16).ok()?;
    let bits = |p: Vec3| p.to_array().map(f64::to_bits);
    let vertex = |b: &Body, v: usize| format!("{:?}", bits(b.vertices()[v].point));
    let edge = |b: &Body, e: usize| {
        let ed = &b.edges()[e];
        let mut ends = [b.half_edges()[ed.half as usize].origin, b.half_edges()[b.next(ed.half) as usize].origin].map(|v| bits(b.point(v)));
        ends.sort_unstable();
        format!("{ends:?} {:?}", b.edge_curve(ed))
    };
    let face = |b: &Body, f: usize| {
        let mut pts: Vec<[u64; 3]> =
            b.face_loops(f as Ix).flat_map(|l| b.loop_half_edges(l)).map(|h| bits(b.point(b.half_edges()[h as usize].origin))).collect();
        pts.sort_unstable();
        format!("{:?} {pts:?}", b.faces()[f].surface)
    };
    for &kind in kinds {
        let found: Vec<_> = match kind {
            Kind::Vertex => {
                let Ok(v) = old.vertices().binary_search_by_key(&id, |v| v.id.0) else { continue };
                let key = vertex(old, v);
                (0..new.vertices().len()).filter(|&w| vertex(new, w) == key).map(|w| new.vertices()[w].id).collect()
            }
            Kind::Edge => {
                let Ok(e) = old.edges().binary_search_by_key(&id, |e| e.id.0) else { continue };
                let key = edge(old, e);
                (0..new.edges().len()).filter(|&w| edge(new, w) == key).map(|w| new.edges()[w].id).collect()
            }
            Kind::Face => {
                let Ok(f) = old.faces().binary_search_by_key(&id, |f| f.id.0) else { continue };
                let key = face(old, f);
                (0..new.faces().len()).filter(|&w| face(new, w) == key).map(|w| new.faces()[w].id).collect()
            }
        };
        return match found[..] {
            [one] => Some(format!("{one:?}")),
            _ => None,
        };
    }
    None
}

/// The inputs sketch feature `op` needs, by name, its inputs now `inputs` (the first a work plane
/// if `on_plane`): what it lies on first (a work plane; a body, with `face` or `flat`), then what its
/// projections take geometry from (D214): those it had, in their order, then new ones by name.
/// A projection without `from` keeps the first input. One place for the session and the window.
pub fn sketch_inputs(op: &Op, inputs: &[String], on_plane: bool) -> Vec<String> {
    let Op::Sketch { face, flat, project, .. } = op else { return inputs.to_vec() };
    let first = inputs.first().filter(|_| on_plane || face.is_some() || flat.is_some() || project.values().any(|p| p.from.is_none()));
    let from: BTreeSet<&str> = project.values().filter_map(|p| p.from.as_deref()).collect();
    let mut out: Vec<String> = first.into_iter().cloned().collect();
    let kept = inputs.iter().filter(|n| from.contains(n.as_str())).cloned();
    for n in kept.chain(from.iter().map(|n| n.to_string())) {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// Whether the sketch JSON defines the named primitive.
fn sketch_metadata_element(sketch: &Map<String, Value>, n: &str) -> bool {
    mcadr_sketch::Sketch::PRIMITIVE_FIELDS.into_iter().any(|k| sketch.get(k).and_then(Value::as_object).is_some_and(|m| m.contains_key(n)))
}

/// `names` in their order, each once.
fn unique(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    for n in names {
        if !out.contains(n) {
            out.push(n.clone());
        }
    }
    out
}

/// A curve's properties as written (D275, D276): an object, no empty property name. Any key and
/// any JSON value is kept as it is; what a property means is for whoever reads it (a preset
/// names `stamp.role`, the stamping reads it later).
pub(crate) fn metadata_properties(what: &str, v: &Value) -> Result<Map<String, Value>, String> {
    let props = v.as_object().ok_or_else(|| format!("{what}: an object of properties"))?;
    if props.keys().any(String::is_empty) {
        return Err(format!("{what}: an empty property name"));
    }
    Ok(props.clone())
}

/// The parts level `level` (none: the root; graph `g`) makes, by their final features: the
/// root, every part; a variant, its part.
pub(crate) fn output_of(doc: &crate::levels::Doc, level: Option<&str>, g: &Graph) -> Vec<String> {
    let parts = match level {
        None => doc.parts(),
        Some(l) => doc.part_of(l).into_iter().collect(),
    };
    crate::levels::bodies(g).into_iter().filter(|(begun, _)| parts.contains(begun)).map(|(_, last)| last).collect()
}

/// The K-factor the sheet rule of the part of feature `ix` gives, if it does (D197): the
/// rule's is the only one then, as for thickness (D193).
fn rule_k(doc: &crate::levels::Doc, active: Option<&str>, project: Option<&Path>, graph: &Graph, ix: NodeIx) -> Option<f64> {
    let begun = *crate::levels::body_history(graph, ix).last()?;
    let rule = doc.rule(&graph.nodes()[begun as usize].name, active)?;
    crate::library::load("rule", project).get(&rule)?.element["k_factor"].as_f64()
}

/// The K-factor feature `ix`'s body is laid flat at: its rule's (D197); without one, its saved
/// setting (D164); with neither, the K its own features were made with (a flange's relief, a
/// trim: their cuts lie on the blank as they were made, never apart), else the setting's
/// default.
pub(crate) fn flat_k_in_graph(
    doc: &crate::levels::Doc,
    active: Option<&str>,
    project: Option<&Path>,
    graph: &Graph,
    ix: NodeIx,
    name: &str,
    lookup: &impl Fn(&str) -> Result<f64, ExprError>,
) -> Result<f64, String> {
    if let Some(k) = rule_k(doc, active, project, graph, ix) {
        return Ok(k);
    }
    let made = || {
        crate::levels::body_chain(graph, ix).find_map(|n| match &graph.nodes()[n as usize].op {
            Op::Flange { k_factor: Some(k), .. }
            | Op::Bend { k_factor: Some(k), .. }
            | Op::Trim { k_factor: Some(k), .. }
            | Op::Saddle { k_factor: Some(k) }
            | Op::Component { k_factor: Some(k), .. }
            | Op::BranchHole { k_factor: Some(k) } => k.resolve(lookup).ok(),
            _ => None,
        })
    };
    let setting = doc.flats.get(name).or_else(|| {
        crate::levels::body_chain(graph, ix).find_map(|n| {
            let node = &graph.nodes()[n as usize];
            if matches!(node.op, Op::Flange { path: true, .. }) { doc.flats.get(&node.name) } else { None }
        })
    });
    match (setting, made()) {
        (None, Some(k)) => Ok(k),
        (set, _) => set.cloned().unwrap_or_default().k_factor.resolve(lookup).map_err(|e| format!("k_factor: {e}")),
    }
}

/// The cuts along lines (D235) of the body feature `ix` is on, first to last: ends and width.
fn line_cuts_of(
    doc: &crate::levels::Doc,
    active: Option<&str>,
    project: Option<&Path>,
    graph: &Graph,
    evaluation: &mcadr_graph::Evaluation,
    ix: NodeIx,
) -> Result<Vec<mcadr_ops::LineCut>, String> {
    // Building reads the library: not for a body with no cut of sheet metal, at every model.
    if !crate::levels::body_chain(graph, ix).any(|n| matches!(graph.nodes()[n as usize].op, Op::Extrude { wall: true, .. })) {
        return Ok(Vec::new());
    }
    let values = parameter_values(graph.parameters());
    let lookup = |n: &str| values.get(n).cloned().unwrap_or_else(|| Err(ExprError::Unknown(n.into())));
    // As it was evaluated: the rule's width in it.
    let built = doc.built(graph, active, project);
    let mut out = Vec::new();
    for n in crate::levels::body_chain(&built, ix).collect::<Vec<_>>().into_iter().rev() {
        let node = &built.nodes()[n as usize];
        let (Op::Extrude { kerf: Some(kerf), .. }, Some(&s)) = (&node.op, node.inputs.get(1)) else { continue };
        let Ok(sketch) = evaluation.results[s as usize].as_ref() else { continue };
        let kerf = kerf.resolve(&lookup).map_err(|e| e.to_string())?;
        out.extend(mcadr_ops::line_cuts(&node.op, sketch, kerf));
    }
    Ok(out)
}

pub(crate) type FlatMemo = BTreeMap<[u8; 32], Arc<Result<Flat, String>>>;

/// Result of resolving a flat pattern's bend groups with metadata overrides and rules.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedFlatBends {
    pub bends: Vec<mcadr_bends::ResolvedBend>,
    pub step_sequences: Vec<mcadr_bends::StepBendSequence>,
    pub diagnostics: Vec<String>,
}

/// Collects sheet context (`material`, `thickness_mm`) for a body or unfold feature in `graph`.
pub fn sheet_context_for_feature(
    doc: Option<&crate::levels::Doc>,
    active: Option<&str>,
    project: Option<&Path>,
    graph: &Graph,
    ix: Option<NodeIx>,
    doc_props: &BTreeMap<String, String>,
) -> mcadr_bends::SheetContext {
    let values = parameter_values(graph.parameters());
    let lookup = |name: &str| values.get(name).cloned().unwrap_or_else(|| Err(ExprError::Unknown(name.into())));
    let mut thickness_mm: Option<f64> = None;
    let mut material: Option<String> = None;
    let mut root_name: Option<&str> = None;

    if let Some(start_ix) = ix {
        let body_ix = match &graph.nodes()[start_ix as usize].op {
            Op::Unfold { .. } => graph.nodes()[start_ix as usize].inputs.first().copied().unwrap_or(start_ix),
            _ => start_ix,
        };
        let chain: Vec<NodeIx> = crate::levels::body_chain(graph, body_ix).collect();
        if let Some(&last) = chain.last() {
            root_name = Some(graph.nodes()[last as usize].name.as_str());
        }
        for n_ix in chain {
            let node = &graph.nodes()[n_ix as usize];
            if material.is_none()
                && let Some(mat) = node.metadata.get("material").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            {
                material = Some(mat.to_string());
            }
            if thickness_mm.is_none() {
                let thk_expr = match &node.op {
                    Op::Sheet { thickness, .. } | Op::Plate { thickness, .. } | Op::Loft { thickness, .. } | Op::Rolled { thickness, .. } => {
                        thickness.as_ref()
                    }
                    _ => None,
                };
                if let Some(expr) = thk_expr
                    && let Ok(t) = expr.resolve(&lookup)
                    && t.is_finite()
                    && t > 0.0
                {
                    thickness_mm = Some(t);
                }
            }
        }
    }

    if let (Some(doc), Some(name)) = (doc, root_name)
        && let Some(rule_name) = doc.rule(name, active)
    {
        let rules = library::load("rule", project);
        if let Some(rule) = rules.get(&rule_name) {
            if material.is_none()
                && let Some(mat) = rule.element["material"].as_str().map(str::trim).filter(|s| !s.is_empty())
            {
                material = Some(mat.to_string());
            }
            if thickness_mm.is_none()
                && let Some(t) = rule.element["thickness"].as_f64()
                && t.is_finite()
                && t > 0.0
            {
                thickness_mm = Some(t);
            }
        }
    }

    if material.is_none()
        && let Some(mat) = doc_props.get("material").map(String::as_str).map(str::trim).filter(|s| !s.is_empty())
    {
        material = Some(mat.to_string());
    }

    mcadr_bends::SheetContext { material, thickness_mm }
}

/// Collects feature-level `bend.*` metadata overrides from `graph` and merges per-bend overrides
/// from `settings` on top (per-bend wins field-by-field).
fn collect_bend_overrides(
    graph: &Graph,
    evaluation: &Evaluation,
    ix: Option<NodeIx>,
    groups: &[mcadr_ops::BendGroup],
    settings: &crate::levels::FlatSettings,
) -> (BTreeMap<String, mcadr_bends::BendMetadataOverride>, Vec<String>) {
    let mut diagnostics = Vec::new();
    let mut combined: BTreeMap<String, mcadr_bends::BendMetadataOverride> = BTreeMap::new();

    let group_faces: BTreeSet<TopoId> = groups.iter().flat_map(|g| g.faces.iter().copied()).collect();
    if let Some(start_ix) = ix {
        let body_ix = match &graph.nodes()[start_ix as usize].op {
            Op::Unfold { .. } => graph.nodes()[start_ix as usize].inputs.first().copied().unwrap_or(start_ix),
            _ => start_ix,
        };
        let mut chain: Vec<NodeIx> = crate::levels::body_chain(graph, body_ix).collect();
        chain.reverse(); // Earliest to latest so later features override earlier ones if needed.
        for n_ix in chain {
            let node = &graph.nodes()[n_ix as usize];
            let is_bend_feature = matches!(node.op, Op::Bend { .. } | Op::Flange { .. } | Op::Rolled { .. });
            let has_bend_meta = node.metadata.keys().any(|k| k.starts_with("bend."));
            if !is_bend_feature && !has_bend_meta {
                continue;
            }
            let (meta_ov, meta_diags) = mcadr_bends::BendMetadataOverride::from_node_metadata(&node.metadata);
            for d in meta_diags {
                diagnostics.push(format!("feature `{}`: {d}", node.name));
            }
            if meta_ov.is_empty() {
                continue;
            }
            let Some(after_body) = evaluation.results.get(n_ix as usize).and_then(|r| r.as_ref().ok()).and_then(|v| v.body()) else {
                continue;
            };
            let before_faces: BTreeSet<TopoId> = node
                .inputs
                .first()
                .and_then(|&prev| evaluation.results.get(prev as usize))
                .and_then(|r| r.as_ref().ok())
                .and_then(|v| v.body())
                .map(|b| b.faces().iter().map(|f| f.id).collect())
                .unwrap_or_default();
            for face in after_body.faces() {
                if !before_faces.contains(&face.id) && group_faces.contains(&face.id) {
                    let key = format!("{:?}", face.id);
                    let merged = match combined.get(&key) {
                        Some(existing) => meta_ov.merge_over(existing),
                        None => meta_ov.clone(),
                    };
                    combined.insert(key, merged);
                }
            }
        }
    }

    // `settings.bend_orders` beats feature-level `bend.order`, and `settings.bend_overrides` beats both.
    for (key, &order) in &settings.bend_orders {
        if order >= 1 {
            let entry = combined.entry(key.clone()).or_default();
            entry.order = Some(order);
        }
    }
    for (key, ov) in &settings.bend_overrides {
        let merged = match combined.get(key) {
            Some(base) => ov.merge_over(base),
            None => ov.clone(),
        };
        combined.insert(key.clone(), merged);
    }

    (combined, diagnostics)
}

/// Resolves a flat pattern's bend groups using graph metadata overrides, per-bend `FlatSettings`,
/// sheet context (`material`, `thickness_mm`), and the active [`mcadr_bends::PartBendingConfig`].
#[allow(clippy::too_many_arguments)]
pub fn resolve_flat_bends(
    doc: Option<&crate::levels::Doc>,
    active: Option<&str>,
    project: Option<&Path>,
    graph: &Graph,
    evaluation: &Evaluation,
    ix: Option<NodeIx>,
    flat: &Flat,
    settings: &crate::levels::FlatSettings,
    config: &mcadr_bends::PartBendingConfig,
    doc_props: &BTreeMap<String, String>,
) -> ResolvedFlatBends {
    let groups = flat.bend_groups();
    let sheet = sheet_context_for_feature(doc, active, project, graph, ix, doc_props);
    let (overrides, diagnostics) = collect_bend_overrides(graph, evaluation, ix, &groups, settings);
    let mut bends = mcadr_bends::resolve_bend_groups(&groups, config, &sheet, &overrides, &settings.rules);
    let bend_dims = mcadr_bends::compute_flat_bend_dimensions(flat, &groups);
    mcadr_bends::apply_backgauge_distances(&mut bends, &bend_dims);
    let step_sequences = mcadr_bends::detect_step_bend_sequences(&groups);
    ResolvedFlatBends { bends, step_sequences, diagnostics }
}

/// The blank of feature `ix` of `graph`: an `unfold` feature's, or a sheet or plate body's laid
/// flat as its settings say (D164), with the cuts on its blank only (D226) made first, in the
/// order of its features.
pub(crate) fn flat_of_in_graph(
    doc: &crate::levels::Doc,
    active: Option<&str>,
    project: Option<&Path>,
    graph: &Graph,
    evaluation: &mcadr_graph::Evaluation,
    ix: NodeIx,
    memo: Option<&mut FlatMemo>,
) -> Result<Arc<Flat>, String> {
    let name = &graph.nodes()[ix as usize].name;
    let value = evaluation.results[ix as usize].as_ref().map_err(|e| format!("`{name}` failed: {e}"))?.clone();
    // A mirror reflects the body; its cuts on the blank are in the sketches of what it mirrors.
    for &m in crate::levels::body_history(graph, ix).iter().filter(|&&n| matches!(graph.nodes()[n as usize].op, Op::Mirror { .. })) {
        let source = graph.nodes()[m as usize].inputs[0];
        let on_blank = crate::levels::body_chain(graph, source).any(|n| matches!(graph.nodes()[n as usize].op, Op::Extrude { blank_only: true, .. }));
        if on_blank || !line_cuts_of(doc, active, project, graph, evaluation, source)?.is_empty() {
            return Err(format!("`{name}` mirrors sheet metal with cuts on its blank only or along lines: its blank cannot be made yet"));
        }
    }
    let closed = line_cuts_of(doc, active, project, graph, evaluation, ix)?;
    if let Some(f) = value.flat() {
        let base = f.with_lines_closed(&closed);
        if let Some(settings) = doc.flats.get(name) {
            let (orientation, missing_warn) = settings.resolved_orientation();
            let mut oriented = base.apply_orientation(&orientation);
            oriented.apply_bend_orders(&settings.bend_orders);
            if let Some(w) = missing_warn {
                oriented.orientation_warning = Some(match oriented.orientation_warning {
                    Some(prev) => format!("{w}; {prev}"),
                    None => w,
                });
            }
            return Ok(Arc::new(oriented));
        }
        return Ok(Arc::new(base));
    }
    let body = value.blank().ok_or_else(|| format!("`{name}` is no body"))?;
    let settings = doc.flats.get(name).cloned().unwrap_or_default();
    let (orientation, missing_warn) = settings.resolved_orientation();
    let values = parameter_values(graph.parameters());
    let lookup = |n: &str| values.get(n).cloned().unwrap_or_else(|| Err(ExprError::Unknown(n.into())));
    let k = flat_k_in_graph(doc, active, project, graph, ix, name, &lookup)?;
    // The cuts on the blank only of the body, first to last: each its feature, ID, op and sketch.
    let mut blank_only: Vec<(&str, mcadr_brep::TopoId, &Op, &mcadr_graph::Value)> = Vec::new();
    for n in crate::levels::body_chain(graph, ix).collect::<Vec<_>>().into_iter().rev() {
        let node = &graph.nodes()[n as usize];
        if let (Op::Extrude { blank_only: true, .. }, Some(&s)) = (&node.op, node.inputs.get(1)) {
            let sketch = evaluation.results[s as usize].as_ref().map_err(|e| format!("`{}`: its sketch failed: {e}", node.name))?;
            blank_only.push((&node.name, node.id, &node.op, sketch));
        }
    }
    if value.has_stamp() && !blank_only.is_empty() {
        return Err(format!("`{name}` has a tongue and cuts on its blank only: their combined blank cannot be made yet"));
    }
    if matches!(value.as_ref(), Feature::PathFlange(_)) && !blank_only.is_empty() {
        return Err(format!("`{name}` has blank-only cuts on a path flange: its blank cannot be made yet"));
    }
    let compute = || {
        let mut cut = std::borrow::Cow::Borrowed(body);
        for (cut_name, id, op, sketch) in &blank_only {
            match mcadr_ops::blank_cut(*id, &cut, sketch, op) {
                Ok(b) => cut = std::borrow::Cow::Owned(b),
                Err(e) => return Arc::new(Err(format!("`{cut_name}` on the blank: {e}"))),
            }
        }
        let flat = if blank_only.is_empty() {
            value.unfold_sheet_base(orientation.base_face.as_deref(), orientation.flip, k)
        } else {
            mcadr_ops::unfold_base(&cut, orientation.base_face.as_deref(), orientation.flip, k)
        };
        let result = flat.and_then(|(f, base_warn)| {
            let full = value.with_stamp_cuts(f.with_lines_closed(&closed))?;
            let mut oriented = full.apply_orientation(&orientation);
            oriented.apply_bend_orders(&settings.bend_orders);
            for w in [missing_warn.as_ref(), base_warn.as_ref()].into_iter().flatten() {
                oriented.orientation_warning = Some(match oriented.orientation_warning {
                    Some(prev) => format!("{w}; {prev}"),
                    None => w.clone(),
                });
            }
            Ok(oriented)
        });
        Arc::new(result.map_err(|e| e.to_string()))
    };
    let made = if let Some(flat_memo) = memo {
        let mut h = blake3::Hasher::new();
        h.update(&value.hash());
        orientation.hash_into(&mut h);
        h.update(&(settings.bend_orders.len() as u64).to_le_bytes());
        for (face_id, &ord) in &settings.bend_orders {
            h.update(&(face_id.len() as u64).to_le_bytes());
            h.update(face_id.as_bytes());
            h.update(&ord.to_le_bytes());
        }
        h.update(&k.to_bits().to_le_bytes());
        for l in &closed {
            for x in l.ends[0].to_array().into_iter().chain(l.ends[1].to_array()).chain(l.normal.to_array()).chain([l.kerf]) {
                h.update(&x.to_bits().to_le_bytes());
            }
        }
        for (_, id, op, sketch) in &blank_only {
            h.update(&id.0.to_le_bytes());
            h.update(&serde_json::to_vec(op).unwrap_or_default());
            h.update(&sketch.hash());
        }
        let key = *h.finalize().as_bytes();
        if flat_memo.len() > 64 {
            flat_memo.clear();
        }
        flat_memo.entry(key).or_insert_with(compute).clone()
    } else {
        compute()
    };
    match made.as_ref() {
        Ok(f) => Ok(Arc::new(f.clone())),
        Err(e) => Err(e.clone()),
    }
}

/// Applies an `edit_sketch` patch to a sketch feature's JSON (`op` and its fields): element maps
/// and `project` merged by name (null removes, and with it whatever refers to it), constraints
/// added and removed. Returns what went with the removed. One place for the session and the
/// window, which applies its own edits at once rather than wait for the rebuild.
pub fn patch_sketch(op: &mut Map<String, Value>, p: &Map<String, Value>) -> Result<Vec<String>, String> {
    let merge = |target: &mut Map<String, Value>, key: &str, patch: Option<&Value>| -> Result<(), String> {
        let Some(patch) = patch else { return Ok(()) };
        let patch = patch.as_object().ok_or_else(|| format!("`{key}` must be an object"))?;
        let entries = target.entry(key).or_insert_with(|| json!({}));
        let entries = entries.as_object_mut().ok_or_else(|| format!("`{key}` is not an object"))?;
        for (n, v) in patch {
            match v {
                Value::Null => entries.remove(n).map(|_| ()).ok_or_else(|| format!("`{key}` has no `{n}`"))?,
                v => {
                    entries.insert(n.clone(), v.clone());
                }
            }
        }
        Ok(())
    };
    // Names removed, and the projections among them (their points go too).
    let removed_in = |key: &str| -> Vec<String> {
        p.get(key).and_then(Value::as_object).map(|m| m.iter().filter(|(_, v)| v.is_null()).map(|(n, _)| n.clone()).collect()).unwrap_or_default()
    };
    let mut gone: Vec<String> =
        ["points", "lines", "arcs", "circles", "beziers", "texts", "measures", "groups", "patterns"].iter().flat_map(|k| removed_in(k)).collect();
    // A projection's points and curves are `<name>` and `<name>.…` (a face's: `<name>.<id>.start`).
    let projections = removed_in("project");
    let projected = |n: &str| projections.iter().any(|p| n.strip_prefix(p.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('.')));
    merge(op, "project", p.get("project"))?;
    let sketch = op.get_mut("sketch").and_then(Value::as_object_mut).ok_or("the sketch is missing")?;
    // Constraints removed by name first: those of an element removed with them go with it below,
    // and are not looked for again.
    // Constraints compare as parsed: field order and number spelling do not matter.
    let parse = |v: &Value| serde_json::from_value::<mcadr_sketch::Constraint>(v.clone()).map_err(|e| format!("constraint {v}: {e}"));
    let constraints = sketch.entry("constraints").or_insert_with(|| json!([])).as_array_mut().ok_or("`constraints` is not a list")?;
    for gone in p.get("remove_constraints").and_then(Value::as_array).into_iter().flatten() {
        let gone = parse(gone)?;
        let k = constraints.iter().position(|c| parse(c).is_ok_and(|c| c == gone)).ok_or_else(|| format!("no constraint {gone:?}"))?;
        constraints.remove(k);
    }
    for key in ["points", "lines", "arcs", "circles", "beziers", "texts", "measures", "groups", "patterns"] {
        merge(sketch, key, p.get(key))?;
    }
    // Sketch layers: merge entries, forbid deleting default layer `"0"`, and move primitives from
    // any deleted layer back to `"0"`.
    if let Some(layers_patch) = p.get("layers") {
        let layers_patch = layers_patch.as_object().ok_or("`layers` must be an object")?;
        let mut removed_layers: Vec<String> = Vec::new();
        for (n, v) in layers_patch {
            if n.trim().is_empty() {
                return Err("layer name cannot be empty".into());
            }
            if v.is_null() {
                if n == mcadr_sketch::DEFAULT_LAYER {
                    return Err(format!("default layer `{}` cannot be removed", mcadr_sketch::DEFAULT_LAYER));
                }
                removed_layers.push(n.clone());
            }
        }
        merge(sketch, "layers", Some(&Value::Object(layers_patch.clone())))?;
        if !removed_layers.is_empty() {
            for key in ["lines", "arcs", "circles", "beziers", "texts"] {
                if let Some(entries) = sketch.get_mut(key).and_then(Value::as_object_mut) {
                    for entry in entries.values_mut() {
                        if let Some(obj) = entry.as_object_mut()
                            && obj.get("layer").and_then(Value::as_str).is_some_and(|l| removed_layers.iter().any(|r| r == l))
                        {
                            obj.remove("layer");
                        }
                    }
                }
            }
        }
    }
    if let Some(rename) = p.get("rename_layer") {
        let rename = rename.as_object().ok_or("`rename_layer` must be an object")?;
        let from = rename.get("from").and_then(Value::as_str).ok_or("`rename_layer.from` must be a string")?;
        let to = rename.get("to").and_then(Value::as_str).map(str::trim).ok_or("`rename_layer.to` must be a string")?;
        if from == mcadr_sketch::DEFAULT_LAYER {
            return Err(format!("default layer `{}` cannot be renamed", mcadr_sketch::DEFAULT_LAYER));
        }
        if to.is_empty() || to == mcadr_sketch::DEFAULT_LAYER {
            return Err(format!("invalid target layer name `{to}`"));
        }
        if from != to {
            let layers = sketch.entry("layers").or_insert_with(|| json!({})).as_object_mut().ok_or("`layers` is not an object")?;
            if layers.contains_key(to) {
                return Err(format!("layer `{to}` already exists"));
            }
            let def = layers.remove(from).ok_or_else(|| format!("`layers` has no `{from}`"))?;
            layers.insert(to.to_string(), def);
            for key in ["lines", "arcs", "circles", "beziers", "texts"] {
                if let Some(entries) = sketch.get_mut(key).and_then(Value::as_object_mut) {
                    for entry in entries.values_mut() {
                        if let Some(obj) = entry.as_object_mut()
                            && obj.get("layer").and_then(Value::as_str) == Some(from)
                        {
                            obj.insert("layer".into(), json!(to));
                        }
                    }
                }
            }
        }
    }
    if let Some(set_layer) = p.get("set_layer") {
        let set_layer = set_layer.as_object().ok_or("`set_layer` must be an object")?;
        let target = set_layer.get("layer").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty() && *s != mcadr_sketch::DEFAULT_LAYER);
        let elements: Vec<&str> = set_layer
            .get("elements")
            .and_then(Value::as_array)
            .ok_or("`set_layer.elements` must be a list")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        if let Some(l) = target {
            let layers = sketch.entry("layers").or_insert_with(|| json!({})).as_object_mut().ok_or("`layers` is not an object")?;
            layers.entry(l.to_string()).or_insert_with(|| json!({}));
        }
        for key in ["lines", "arcs", "circles", "beziers", "texts"] {
            if let Some(entries) = sketch.get_mut(key).and_then(Value::as_object_mut) {
                for name in &elements {
                    if let Some(obj) = entries.get_mut(*name).and_then(Value::as_object_mut) {
                        match target {
                            Some(l) => {
                                obj.insert("layer".into(), json!(l));
                            }
                            None => {
                                obj.remove("layer");
                            }
                        }
                    }
                }
            }
        }
    }
    // A curve's properties (D276): a whole map replaces the curve's, null takes the curve's away;
    // property values are not merged, so a JSON null in one is a value, not a removal.
    if let Some(patch) = p.get("metadata") {
        let patch = patch.as_object().ok_or("`metadata` must be an object")?;
        for (n, v) in patch {
            if v.is_null() {
                continue;
            }
            let props = metadata_properties(&format!("metadata of `{n}`"), v)?;
            if !props.is_empty() && !sketch_metadata_element(sketch, n) && !gone.contains(n) {
                return Err(format!("`metadata`: `{n}` is no sketch primitive"));
            }
        }
        let entries = sketch.entry("metadata").or_insert_with(|| json!({})).as_object_mut().ok_or("`metadata` is not an object")?;
        for (n, v) in patch {
            if v.is_null() {
                entries.remove(n).ok_or_else(|| format!("`metadata` has no `{n}`"))?;
            } else {
                let props = metadata_properties(&format!("metadata of `{n}`"), v)?;
                if props.is_empty() {
                    entries.remove(n);
                } else {
                    entries.insert(n.clone(), v.clone());
                }
            }
        }
    }
    let mut also = Vec::new();
    let refers = |v: &Value, gone: &[String]| {
        let mut v = v.clone();
        let mut found = false;
        visit_names(&mut v, &mut |n| found |= gone.contains(n) || projected(n));
        found
    };
    // Curves on removed points, then dimensions on anything removed.
    for key in ["lines", "arcs", "circles", "beziers", "texts", "measures"] {
        if let Some(m) = sketch.get_mut(key).and_then(Value::as_object_mut) {
            let doomed: Vec<String> = m.iter().filter(|(_, v)| refers(v, &gone)).map(|(n, _)| n.clone()).collect();
            for n in doomed {
                m.remove(&n);
                also.push(format!("{key}: {n}"));
                gone.push(n);
            }
        }
    }
    // A primitive loses its properties when removed, including when its defining point is removed.
    let mut metadata = match sketch.remove("metadata") {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    metadata.retain(|n, props| !gone.contains(n) && !props.as_object().is_some_and(Map::is_empty) && sketch_metadata_element(sketch, n));
    if !metadata.is_empty() {
        sketch.insert("metadata".into(), Value::Object(metadata));
    }
    // Groups lose what was removed; one left empty goes.
    if let Some(groups) = sketch.get_mut("groups").and_then(Value::as_object_mut) {
        for members in groups.values_mut().filter_map(Value::as_array_mut) {
            members.retain(|n| !n.as_str().is_some_and(|n| gone.iter().any(|g| g == n) || projected(n)));
        }
        let empty: Vec<String> = groups.iter().filter(|(_, m)| m.as_array().is_some_and(Vec::is_empty)).map(|(n, _)| n.clone()).collect();
        for n in empty {
            groups.remove(&n);
            also.push(format!("groups: {n}"));
            gone.push(n);
        }
        if groups.is_empty() {
            sketch.remove("groups");
        }
    }
    // Patterns of what is gone: their cell or their region.
    if let Some(m) = sketch.get_mut("patterns").and_then(Value::as_object_mut) {
        let doomed: Vec<String> = m.iter().filter(|(_, v)| refers(v, &gone)).map(|(n, _)| n.clone()).collect();
        for n in doomed {
            m.remove(&n);
            also.push(format!("patterns: {n}"));
        }
        if m.is_empty() {
            sketch.remove("patterns");
        }
    }
    if let Some(c) = sketch.get_mut("constraints").and_then(Value::as_array_mut) {
        let before = c.len();
        c.retain(|c| !refers(c, &gone));
        if c.len() < before {
            also.push(format!("constraints: {}", before - c.len()));
        }
    }
    let constraints = sketch.entry("constraints").or_insert_with(|| json!([]));
    let constraints = constraints.as_array_mut().ok_or("`constraints` is not a list")?;
    for added in p.get("add_constraints").and_then(Value::as_array).into_iter().flatten() {
        parse(added)?;
        constraints.push(added.clone());
    }
    Ok(also)
}
