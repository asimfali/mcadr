//! Nesting report: sheet utilization, cut lengths before and after common cuts and bridges,
//! insertions, bridges and per-sheet part composition.

use std::f64::consts::TAU;

use mcadr_math::{Vec2, within_rounding};
use mcadr_ops::FlatPiece;
use serde::{Deserialize, Serialize};

use crate::cut::CutLayout;
use crate::dxf::sheet_cut_layout;
use crate::geom::blank_net_area;
use crate::{NestProfile, NestResult, PartBlank, PlacedBlank};

/// The count of one part on a sheet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartCount {
    pub id: String,
    pub count: usize,
}

/// The report of one sheet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SheetReport {
    /// The 1-based sheet number.
    pub sheet: usize,
    pub utilization_percent: f64,
    pub cut_length_before_m: f64,
    pub cut_length_after_m: f64,
    pub insertions: usize,
    pub bridges: usize,
    pub parts: Vec<PartCount>,
}

/// The report of a nesting result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NestReport {
    pub sheets: usize,
    /// The sheet utilization in percent: the sum of the net material areas (outer contour minus
    /// inner cutouts) of all placed copies divided by the total sheet area.
    pub utilization_percent: f64,
    pub cut_length_before_m: f64,
    pub cut_length_after_m: f64,
    pub cut_saved_m: f64,
    pub cut_saved_percent: f64,
    pub insertions: usize,
    pub bridges: usize,
    pub sheet_reports: Vec<SheetReport>,
}

fn polyline_length(points: &[Vec2]) -> f64 {
    points.windows(2).map(|pair| libm::hypot(pair[1].x - pair[0].x, pair[1].y - pair[0].y)).sum()
}

fn curve_length(piece: &FlatPiece) -> f64 {
    match piece {
        FlatPiece::Line(a, b) => libm::hypot(b.x - a.x, b.y - a.y),
        FlatPiece::Arc { radius, start, end, .. } => {
            let sweep = (end - start).rem_euclid(TAU);
            let sweep = if sweep == 0.0 && within_rounding((end - start).abs() - TAU, TAU) { TAU } else { sweep };
            radius * sweep
        }
        FlatPiece::Circle { radius, .. } => TAU * radius,
        FlatPiece::Polyline(points) => polyline_length(points),
        FlatPiece::Spline { degree, control_points, .. } => polyline_length(&FlatPiece::sample_spline(*degree, control_points, 64)),
    }
}

fn arc_point(center: Vec2, radius: f64, angle: f64) -> Vec2 {
    let (sin, cos) = libm::sincos(angle);
    Vec2::new(center.x + radius * cos, center.y + radius * sin)
}

fn endpoints(piece: &FlatPiece) -> Option<(Vec2, Vec2)> {
    match piece {
        FlatPiece::Line(a, b) => Some((*a, *b)),
        FlatPiece::Arc { center, radius, start, end } => Some((arc_point(*center, *radius, *start), arc_point(*center, *radius, *end))),
        FlatPiece::Circle { .. } => None,
        FlatPiece::Polyline(points) => match points.as_slice() {
            [first, .., last] => Some((*first, *last)),
            _ => None,
        },
        FlatPiece::Spline { control_points, .. } => match control_points.as_slice() {
            [first, .., last] => Some((*first, *last)),
            _ => None,
        },
    }
}

fn find(parent: &mut [usize], mut index: usize) -> usize {
    while parent[index] != index {
        parent[index] = parent[parent[index]];
        index = parent[index];
    }
    index
}

fn insertions(curves: &[FlatPiece], scale: f64) -> usize {
    let count = curves.len();
    if count == 0 {
        return 0;
    }
    let mut pts: Vec<(f64, f64, usize)> = Vec::with_capacity(count * 2);
    for (index, curve) in curves.iter().enumerate() {
        if let Some((a, b)) = endpoints(curve) {
            pts.push((a.x, a.y, index));
            pts.push((b.x, b.y, index));
        }
    }
    pts.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    let mut parent: Vec<usize> = (0..count).collect();
    for i in 0..pts.len() {
        let (ax, ay, ci) = pts[i];
        for &(bx, by, cj) in &pts[i + 1..] {
            if !within_rounding(bx - ax, scale) {
                break;
            }
            if ci != cj && within_rounding(by - ay, scale) {
                let (ri, rj) = (find(&mut parent, ci), find(&mut parent, cj));
                if ri != rj {
                    parent[ri] = rj;
                }
            }
        }
    }
    (0..count).filter(|&index| find(&mut parent, index) == index).count()
}

pub(crate) fn layout_insertions(layout: &CutLayout, scale: f64) -> usize {
    let mut curves = Vec::new();
    for part in &layout.parts {
        curves.extend(part.outer.iter().cloned());
        curves.extend(part.inner.iter().cloned());
    }
    for cut in &layout.shared {
        curves.push(FlatPiece::Line(cut.from, cut.to));
    }
    insertions(&curves, scale)
}

/// Builds the nesting report for `result`.
pub fn nest_report(result: &NestResult, parts: &[PartBlank], profile: &NestProfile) -> Result<NestReport, String> {
    let sheet_area = profile.sheet.width * profile.sheet.height;
    let scale = 1.0f64.max(profile.sheet.width.abs()).max(profile.sheet.height.abs());
    let mut total_used_area = 0.0;
    let mut total_before = 0.0;
    let mut total_after = 0.0;
    let mut total_insertions = 0;
    let mut total_bridges = 0;
    let mut sheet_reports = Vec::with_capacity(result.sheets.len());

    for (index, sheet) in result.sheets.iter().enumerate() {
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

        let mut used_area = 0.0;
        let mut before = 0.0;
        for blank in &placed {
            used_area += blank_net_area(blank.blank)?;
            for piece in blank.outer() {
                before += curve_length(&piece);
            }
            for piece in blank.inner() {
                before += curve_length(&piece);
            }
        }

        let mut after = 0.0;
        for part in &layout.parts {
            for piece in &part.outer {
                after += curve_length(piece);
            }
            for piece in &part.inner {
                after += curve_length(piece);
            }
        }
        for cut in &layout.shared {
            after += curve_length(&FlatPiece::Line(cut.from, cut.to));
        }
        let sheet_insertions = layout_insertions(&layout, scale);
        let utilization_percent = if sheet_area > 0.0 { 100.0 * used_area / sheet_area } else { 0.0 };
        let mut counts = vec![0usize; parts.len()];
        for placed in &sheet.parts {
            if let Some(count) = counts.get_mut(placed.part) {
                *count += 1;
            }
        }
        let sheet_parts: Vec<PartCount> = counts
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 0)
            .map(|(part_index, &count)| PartCount { id: parts[part_index].id.clone(), count })
            .collect();
        let bridges = layout.bridges.len();
        let sheet_report = SheetReport {
            sheet: index + 1,
            utilization_percent,
            cut_length_before_m: before / 1000.0,
            cut_length_after_m: after / 1000.0,
            insertions: sheet_insertions,
            bridges,
            parts: sheet_parts,
        };
        total_used_area += used_area;
        total_before += before;
        total_after += after;
        total_insertions += sheet_insertions;
        total_bridges += bridges;
        sheet_reports.push(sheet_report);
    }

    let sheets = result.sheets.len();
    let utilization_percent = if sheets > 0 && sheet_area > 0.0 { 100.0 * total_used_area / (sheets as f64 * sheet_area) } else { 0.0 };
    let cut_length_before_m = total_before / 1000.0;
    let cut_length_after_m = total_after / 1000.0;
    let cut_saved_m = cut_length_before_m - cut_length_after_m;
    let cut_saved_percent = if cut_length_before_m > 0.0 { cut_saved_m / cut_length_before_m * 100.0 } else { 0.0 };
    Ok(NestReport {
        sheets,
        utilization_percent,
        cut_length_before_m,
        cut_length_after_m,
        cut_saved_m,
        cut_saved_percent,
        insertions: total_insertions,
        bridges: total_bridges,
        sheet_reports,
    })
}

/// Serializes the report as pretty JSON ending with a newline.
pub fn report_json(report: &NestReport) -> Result<String, String> {
    let mut text = serde_json::to_string_pretty(report).map_err(|error| error.to_string())?;
    text.push('\n');
    Ok(text)
}
