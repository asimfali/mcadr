//! Final sheet cut layout and DXF export of a nesting result: layers, marker texts and both
//! multi-sheet output modes.

use std::collections::BTreeSet;
use std::path::PathBuf;

use mcadr_math::{Vec2, within_rounding};
use mcadr_ops::{DxfText, FlatPiece, dxf_from_layers_with_texts};

use crate::{Bridge, CutLayout, MultiSheet, NestProfile, NestResult, PartBlank, PlacedBlank, SharedCut, SheetNest, apply_bridges, common_cuts};

/// Final cut curves of a sheet: individual outer (with shared segments and shared bridges cut
/// out), inner curves, shared cut lines (with cassette bridge gaps cut out) and all bridges.
pub(crate) fn sheet_cut_layout(sheet: &SheetNest, parts: &[PartBlank], profile: &NestProfile) -> Result<CutLayout, String> {
    let placed: Vec<PlacedBlank<'_>> = sheet
        .parts
        .iter()
        .map(|placed| {
            parts
                .get(placed.part)
                .map(|blank| PlacedBlank { blank, pose: placed.pose })
                .ok_or_else(|| format!("placed part index {} is out of range", placed.part))
        })
        .collect::<Result<_, _>>()?;
    let layout = common_cuts(&placed, profile.kerf)?;

    let seam_pairs: BTreeSet<(usize, usize)> = sheet
        .bridges
        .iter()
        .filter_map(|bridge| match bridge.parts.as_slice() {
            [a, b] => Some(((*a).min(*b), (*a).max(*b))),
            _ => None,
        })
        .collect();

    let mut cassette_shared = Vec::new();
    let mut other_shared = Vec::new();
    for cut in layout.shared {
        let pair = (cut.parts[0].min(cut.parts[1]), cut.parts[0].max(cut.parts[1]));
        if seam_pairs.contains(&pair) {
            split_cassette_shared(&cut, &sheet.bridges, pair, &mut cassette_shared);
        } else {
            other_shared.push(cut);
        }
    }

    let temp = CutLayout { shared: other_shared, parts: layout.parts, bridges: Vec::new() };
    let after = apply_bridges(&temp, &placed, &profile.bridges)?;
    let mut shared = cassette_shared;
    shared.extend(after.shared);
    shared.sort_by(|a, b| {
        a.from
            .x
            .total_cmp(&b.from.x)
            .then_with(|| a.from.y.total_cmp(&b.from.y))
            .then_with(|| a.to.x.total_cmp(&b.to.x))
            .then_with(|| a.to.y.total_cmp(&b.to.y))
    });
    let mut bridges = sheet.bridges.clone();
    bridges.extend(after.bridges);
    Ok(CutLayout { shared, parts: after.parts, bridges })
}

fn bridge_pair(bridge: &Bridge) -> Option<(usize, usize)> {
    match bridge.parts.as_slice() {
        [a, b] => Some(((*a).min(*b), (*a).max(*b))),
        _ => None,
    }
}

fn split_cassette_shared(cut: &SharedCut, bridges: &[Bridge], pair: (usize, usize), out: &mut Vec<SharedCut>) {
    let (dx, dy) = (cut.to.x - cut.from.x, cut.to.y - cut.from.y);
    let len = libm::hypot(dx, dy);
    if len <= 0.0 || !len.is_finite() {
        out.push(cut.clone());
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let scale = 1.0f64.max(cut.from.x.abs()).max(cut.from.y.abs()).max(cut.to.x.abs()).max(cut.to.y.abs()).max(len);
    let mut intervals = Vec::new();
    for bridge in bridges {
        if bridge_pair(bridge) != Some(pair) {
            continue;
        }
        let t0 = (bridge.from.x - cut.from.x) * ux + (bridge.from.y - cut.from.y) * uy;
        let t1 = (bridge.to.x - cut.from.x) * ux + (bridge.to.y - cut.from.y) * uy;
        let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
        let (lo, hi) = (lo.max(0.0), hi.min(len));
        if hi > lo {
            intervals.push((lo, hi));
        }
    }
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(intervals.len());
    for (lo, hi) in intervals {
        if let Some(last) = merged.last_mut()
            && (lo <= last.1 || within_rounding(lo - last.1, scale))
        {
            if hi > last.1 {
                last.1 = hi;
            }
            continue;
        }
        merged.push((lo, hi));
    }
    let mut gaps = Vec::new();
    let mut cursor = 0.0;
    for (lo, hi) in merged {
        if lo > cursor && !within_rounding(lo - cursor, scale) {
            gaps.push((cursor, lo));
        }
        if hi > cursor {
            cursor = hi;
        }
    }
    if len > cursor && !within_rounding(len - cursor, scale) {
        gaps.push((cursor, len));
    }
    for (t0, t1) in gaps {
        let from = if t0 == 0.0 { cut.from } else { Vec2::new(cut.from.x + ux * t0, cut.from.y + uy * t0) };
        let to = if t1 == len { cut.to } else { Vec2::new(cut.from.x + ux * t1, cut.from.y + uy * t1) };
        out.push(SharedCut { from, to, parts: cut.parts });
    }
}

struct LayerData {
    name: String,
    color: u16,
    pieces: Vec<FlatPiece>,
    texts: Vec<DxfText>,
}

fn layer_entry<'a>(layers: &'a mut Vec<LayerData>, name: &str, color: u16) -> &'a mut LayerData {
    if let Some(index) = layers.iter().position(|layer| layer.name == name) {
        return &mut layers[index];
    }
    layers.push(LayerData { name: name.to_string(), color, pieces: Vec::new(), texts: Vec::new() });
    let index = layers.len() - 1;
    &mut layers[index]
}

fn push_pieces(layers: &mut Vec<LayerData>, name: &str, color: u16, pieces: Vec<FlatPiece>) {
    layer_entry(layers, name, color).pieces.extend(pieces);
}

fn push_texts(layers: &mut Vec<LayerData>, name: &str, color: u16, texts: Vec<DxfText>) {
    layer_entry(layers, name, color).texts.extend(texts);
}

fn sheet_layers(sheet: &SheetNest, parts: &[PartBlank], profile: &NestProfile) -> Result<Vec<LayerData>, String> {
    let placed: Vec<PlacedBlank<'_>> = sheet
        .parts
        .iter()
        .map(|placed| {
            parts
                .get(placed.part)
                .map(|blank| PlacedBlank { blank, pose: placed.pose })
                .ok_or_else(|| format!("placed part index {} is out of range", placed.part))
        })
        .collect::<Result<_, _>>()?;
    let layout = sheet_cut_layout(sheet, parts, profile)?;
    let names = &profile.dxf.layers;
    let mut layers = Vec::new();

    let mut cut = Vec::new();
    let mut inner = Vec::new();
    for part in &layout.parts {
        cut.extend(part.outer.iter().cloned());
        inner.extend(part.inner.iter().cloned());
    }
    push_pieces(&mut layers, &names.cut, 7, cut);
    let common: Vec<FlatPiece> = layout.shared.iter().map(|cut| FlatPiece::Line(cut.from, cut.to)).collect();
    push_pieces(&mut layers, &names.common_cut, 1, common);
    push_pieces(&mut layers, &names.inner, 3, inner);
    let mut bends = Vec::new();
    for blank in &placed {
        for guide in blank.bends() {
            bends.push(guide.curve);
        }
    }
    push_pieces(&mut layers, &names.bend, 5, bends);
    let (w, h) = (profile.sheet.width, profile.sheet.height);
    let sheet_outline = vec![
        FlatPiece::Line(Vec2::new(0.0, 0.0), Vec2::new(w, 0.0)),
        FlatPiece::Line(Vec2::new(w, 0.0), Vec2::new(w, h)),
        FlatPiece::Line(Vec2::new(w, h), Vec2::new(0.0, h)),
        FlatPiece::Line(Vec2::new(0.0, h), Vec2::new(0.0, 0.0)),
    ];
    push_pieces(&mut layers, &names.sheet, 8, sheet_outline);
    let mut texts = Vec::new();
    for blank in &placed {
        let [lo, hi] = blank.bounds()?;
        texts.push(DxfText {
            text: blank.blank.id.clone(),
            at: Vec2::new(0.5 * (lo.x + hi.x), 0.5 * (lo.y + hi.y)),
            height: profile.dxf.marker_height,
        });
    }
    push_texts(&mut layers, &names.marker, 2, texts);
    Ok(layers)
}

fn layers_to_dxf(layers: &[LayerData]) -> String {
    let cuts: &[FlatPiece] = layers.iter().find(|layer| layer.name == "0").map_or(&[], |layer| layer.pieces.as_slice());
    let mut extra_layers: Vec<(&str, u16, &[FlatPiece])> = Vec::new();
    for layer in layers {
        if layer.name != "0" && !layer.pieces.is_empty() {
            extra_layers.push((layer.name.as_str(), layer.color, layer.pieces.as_slice()));
        }
    }
    let mut text_layers: Vec<(&str, u16, &[DxfText])> = Vec::new();
    for layer in layers {
        if !layer.texts.is_empty() {
            text_layers.push((layer.name.as_str(), layer.color, layer.texts.as_slice()));
        }
    }
    dxf_from_layers_with_texts(cuts, &extra_layers, &text_layers)
}

fn shift_piece(piece: &FlatPiece, dx: f64, dy: f64) -> FlatPiece {
    let shift = |p: Vec2| Vec2::new(p.x + dx, p.y + dy);
    match piece {
        FlatPiece::Line(a, b) => FlatPiece::Line(shift(*a), shift(*b)),
        FlatPiece::Arc { center, radius, start, end } => FlatPiece::Arc { center: shift(*center), radius: *radius, start: *start, end: *end },
        FlatPiece::Circle { center, radius } => FlatPiece::Circle { center: shift(*center), radius: *radius },
        FlatPiece::Spline { degree, control_points, knots } => {
            FlatPiece::Spline { degree: *degree, control_points: control_points.iter().map(|&p| shift(p)).collect(), knots: knots.clone() }
        }
        FlatPiece::Polyline(points) => FlatPiece::Polyline(points.iter().map(|&p| shift(p)).collect()),
    }
}

fn offset_of(index: usize, multi_sheet: MultiSheet) -> Result<(f64, f64), String> {
    match multi_sheet {
        MultiSheet::Separate => Ok((0.0, 0.0)),
        MultiSheet::Single { step_x, step_y, columns } => match columns {
            None => Ok((index as f64 * step_x, 0.0)),
            Some(0) => Err("`dxf.multi_sheet.columns` must be greater than 0".into()),
            Some(columns) => {
                let columns = columns as usize;
                let col = index % columns;
                let row = index / columns;
                Ok((col as f64 * step_x, row as f64 * step_y))
            }
        },
    }
}

/// One DXF for `sheet_index` (0-based) in sheet-local coordinates (0..width, 0..height).
pub fn sheet_dxf(result: &NestResult, sheet_index: usize, parts: &[PartBlank], profile: &NestProfile) -> Result<String, String> {
    if result.sheets.is_empty() {
        return Err("no sheets to export".into());
    }
    let Some(sheet) = result.sheets.get(sheet_index) else {
        return Err(format!("sheet index {sheet_index} is out of range ({} sheets)", result.sheets.len()));
    };
    let layers = sheet_layers(sheet, parts, profile)?;
    Ok(layers_to_dxf(&layers))
}

/// DXF strings according to `profile.dxf.multi_sheet`: `Separate` gives one string per sheet;
/// `Single` gives one string with the sheets shifted by the step or grid.
pub fn nest_dxf(result: &NestResult, parts: &[PartBlank], profile: &NestProfile) -> Result<Vec<String>, String> {
    if result.sheets.is_empty() {
        return Err("no sheets to export".into());
    }
    match profile.dxf.multi_sheet {
        MultiSheet::Separate => (0..result.sheets.len()).map(|index| sheet_dxf(result, index, parts, profile)).collect(),
        multi_sheet @ MultiSheet::Single { .. } => {
            let mut combined: Vec<LayerData> = Vec::new();
            for (index, sheet) in result.sheets.iter().enumerate() {
                let (dx, dy) = offset_of(index, multi_sheet)?;
                for layer in sheet_layers(sheet, parts, profile)? {
                    let target = layer_entry(&mut combined, &layer.name, layer.color);
                    target.pieces.extend(layer.pieces.iter().map(|piece| shift_piece(piece, dx, dy)));
                    target.texts.extend(layer.texts.into_iter().map(|mut text| {
                        text.at = Vec2::new(text.at.x + dx, text.at.y + dy);
                        text
                    }));
                }
            }
            Ok(vec![layers_to_dxf(&combined)])
        }
    }
}

/// Writes the nesting DXF output: `Separate` treats `out` as a directory (created if needed) and
/// writes `sheet-1.dxf`, `sheet-2.dxf`, ...; `Single` treats `out` as a file path. Returns the
/// written paths.
pub fn write_nest_dxf(result: &NestResult, parts: &[PartBlank], profile: &NestProfile, out: &std::path::Path) -> Result<Vec<PathBuf>, String> {
    let dxfs = nest_dxf(result, parts, profile)?;
    match profile.dxf.multi_sheet {
        MultiSheet::Separate => {
            std::fs::create_dir_all(out).map_err(|error| format!("cannot create `{}`: {error}", out.display()))?;
            let mut paths = Vec::with_capacity(dxfs.len());
            for (index, dxf) in dxfs.iter().enumerate() {
                let path = out.join(format!("sheet-{}.dxf", index + 1));
                std::fs::write(&path, dxf).map_err(|error| format!("cannot write `{}`: {error}", path.display()))?;
                paths.push(path);
            }
            Ok(paths)
        }
        MultiSheet::Single { .. } => {
            if let Some(parent) = out.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|error| format!("cannot create `{}`: {error}", parent.display()))?;
            }
            let Some(dxf) = dxfs.first() else {
                return Err("no DXF was generated".into());
            };
            std::fs::write(out, dxf).map_err(|error| format!("cannot write `{}`: {error}", out.display()))?;
            Ok(vec![out.to_path_buf()])
        }
    }
}
