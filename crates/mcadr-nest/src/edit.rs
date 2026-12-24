//! Interactive editing helpers for a nested sheet: hit-testing, overlap detection, drag
//! snapping, in-place rotation/mirroring, part removal with bridge remapping, manual bridge
//! placement/suppression, and sheet layout/report recomputation.

use std::collections::BTreeSet;

use mcadr_math::{Vec2, within_rounding};
use mcadr_ops::FlatPiece;

use crate::bridges::{LineParams, bend_intervals, bridge_matches, bridge_midpoint};
use crate::geom::{PlacedBlank, Pose, loop_extent, outline_loop, straight_edges};
use crate::pack::{LocalWindow, inner_windows, loop_to_polygon, poly_inside_window, polygons_overlap};
use crate::{Bridge, CutLayout, NestProfile, NestReport, NestResult, PartBlank, PlacedPart, SheetNest, common_cuts, nest_report, sheet_cut_layout};

const BRIDGE_MATCH_TOL: f64 = 0.5;

fn point_to_segment_dist(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0.0 || !len_sq.is_finite() {
        return libm::hypot(p.x - a.x, p.y - a.y);
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0);
    let qx = a.x + t * dx;
    let qy = a.y + t * dy;
    libm::hypot(p.x - qx, p.y - qy)
}

fn tight_bounds(blank: &PartBlank, pose: &Pose) -> Result<[Vec2; 2], String> {
    let loop_ = outline_loop(blank, pose)?;
    let [min_x, max_x] = loop_extent(&loop_, Vec2::new(1.0, 0.0));
    let [min_y, max_y] = loop_extent(&loop_, Vec2::new(0.0, 1.0));
    Ok([Vec2::new(min_x, min_y), Vec2::new(max_x, max_y)])
}

/// Exact hit-test of `point` against placed parts on `sheet` using `outline_loop`
/// (`winding(point) != 0`). When nested (e.g. a part inside a window), returns the index of the
/// part with the smallest tight bounding-box area.
pub fn hit_test_part(sheet: &SheetNest, parts: &[PartBlank], point: Vec2) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (idx, placed) in sheet.parts.iter().enumerate() {
        let Some(blank) = parts.get(placed.part) else {
            continue;
        };
        let Ok(loop_) = outline_loop(blank, &placed.pose) else {
            continue;
        };
        if loop_.winding(point) == 0 {
            continue;
        }
        let [min_x, max_x] = loop_extent(&loop_, Vec2::new(1.0, 0.0));
        let [min_y, max_y] = loop_extent(&loop_, Vec2::new(0.0, 1.0));
        let area = (max_x - min_x) * (max_y - min_y);
        if best.is_none_or(|(_, best_area)| area < best_area) {
            best = Some((idx, area));
        }
    }
    best.map(|(idx, _)| idx)
}

/// Returns sorted, deduplicated indices into `sheet.parts` for any placed part that extends
/// outside the usable sheet margin or overlaps another placed part (respecting inner cutout
/// windows).
pub fn sheet_overlaps(sheet: &SheetNest, parts: &[PartBlank], profile: &NestProfile) -> Vec<usize> {
    struct Entry {
        idx: usize,
        lo: Vec2,
        hi: Vec2,
        poly: Vec<Vec2>,
        windows: Vec<LocalWindow>,
    }

    let min_x = profile.sheet.margin;
    let max_x = profile.sheet.width - profile.sheet.margin;
    let min_y = profile.sheet.margin;
    let max_y = profile.sheet.height - profile.sheet.margin;
    let scale = 1.0f64.max(profile.sheet.width.abs()).max(profile.sheet.height.abs());

    let mut flagged = BTreeSet::new();
    let mut entries = Vec::with_capacity(sheet.parts.len());

    for (idx, placed) in sheet.parts.iter().enumerate() {
        let Some(blank) = parts.get(placed.part) else {
            continue;
        };
        let Ok(loop_) = outline_loop(blank, &placed.pose) else {
            continue;
        };
        let [x0, x1] = loop_extent(&loop_, Vec2::new(1.0, 0.0));
        let [y0, y1] = loop_extent(&loop_, Vec2::new(0.0, 1.0));
        let lo = Vec2::new(x0, y0);
        let hi = Vec2::new(x1, y1);
        let outside = (lo.x < min_x && !within_rounding(min_x - lo.x, scale))
            || (hi.x > max_x && !within_rounding(hi.x - max_x, scale))
            || (lo.y < min_y && !within_rounding(min_y - lo.y, scale))
            || (hi.y > max_y && !within_rounding(hi.y - max_y, scale));
        if outside {
            flagged.insert(idx);
        }
        let poly = loop_to_polygon(&loop_, true);
        let windows = inner_windows(&blank.inner, &placed.pose, 0.0);
        entries.push(Entry { idx, lo, hi, poly, windows });
    }

    for i in 0..entries.len() {
        let a = &entries[i];
        for b in &entries[i + 1..] {
            let separated = a.hi.x <= b.lo.x
                || within_rounding(a.hi.x - b.lo.x, scale)
                || b.hi.x <= a.lo.x
                || within_rounding(b.hi.x - a.lo.x, scale)
                || a.hi.y <= b.lo.y
                || within_rounding(a.hi.y - b.lo.y, scale)
                || b.hi.y <= a.lo.y
                || within_rounding(b.hi.y - a.lo.y, scale);
            if separated {
                continue;
            }
            if b.windows.iter().any(|w| poly_inside_window(&a.poly, w, scale)) || a.windows.iter().any(|w| poly_inside_window(&b.poly, w, scale)) {
                continue;
            }
            if polygons_overlap(&a.poly, 0.0, 0.0, &b.poly, 0.0, 0.0) {
                flagged.insert(a.idx);
                flagged.insert(b.idx);
            }
        }
    }

    flagged.into_iter().collect()
}

/// Snaps `desired_offset` independently on X and Y (within `snap_radius`) to the sheet inner
/// margin edges, neighboring parts' tight bounds at `profile.gap`, and neighboring parts'
/// aligned straight outer edges at `profile.kerf` (with overlapping span).
pub fn snap_drag_offset(
    sheet: &SheetNest,
    parts: &[PartBlank],
    profile: &NestProfile,
    moving_index: usize,
    desired_offset: Vec2,
    snap_radius: f64,
) -> Vec2 {
    if snap_radius <= 0.0 || !snap_radius.is_finite() {
        return desired_offset;
    }
    let Some(moving) = sheet.parts.get(moving_index) else {
        return desired_offset;
    };
    let Some(moving_blank) = parts.get(moving.part) else {
        return desired_offset;
    };
    let moving_pose = Pose { offset: desired_offset, ..moving.pose };
    let Ok([m_lo, m_hi]) = tight_bounds(moving_blank, &moving_pose) else {
        return desired_offset;
    };

    let mut best_x: Option<(f64, f64)> = None;
    let mut best_y: Option<(f64, f64)> = None;
    let mut consider_x = |target_offset_x: f64| {
        let delta = (target_offset_x - desired_offset.x).abs();
        if delta <= snap_radius && best_x.is_none_or(|(best, _)| delta < best) {
            best_x = Some((delta, target_offset_x));
        }
    };
    let mut consider_y = |target_offset_y: f64| {
        let delta = (target_offset_y - desired_offset.y).abs();
        if delta <= snap_radius && best_y.is_none_or(|(best, _)| delta < best) {
            best_y = Some((delta, target_offset_y));
        }
    };

    let margin = profile.sheet.margin;
    let max_x = profile.sheet.width - margin;
    let max_y = profile.sheet.height - margin;
    consider_x(desired_offset.x + (margin - m_lo.x));
    consider_x(desired_offset.x + (max_x - m_hi.x));
    consider_y(desired_offset.y + (margin - m_lo.y));
    consider_y(desired_offset.y + (max_y - m_hi.y));

    let gap = profile.gap;
    let kerf = profile.kerf;
    let moving_placed = [PlacedBlank { blank: moving_blank, pose: moving_pose }];
    let moving_edges = straight_edges(&moving_placed).unwrap_or_default();
    let scale = 1.0f64.max(profile.sheet.width.abs()).max(profile.sheet.height.abs());

    for (idx, neighbor) in sheet.parts.iter().enumerate() {
        if idx == moving_index {
            continue;
        }
        let Some(neighbor_blank) = parts.get(neighbor.part) else {
            continue;
        };
        if let Ok([n_lo, n_hi]) = tight_bounds(neighbor_blank, &neighbor.pose) {
            // Tight-bound snapping at `profile.gap`.
            consider_x(desired_offset.x + ((n_hi.x + gap) - m_lo.x));
            consider_x(desired_offset.x + ((n_lo.x - gap) - m_hi.x));
            consider_y(desired_offset.y + ((n_hi.y + gap) - m_lo.y));
            consider_y(desired_offset.y + ((n_lo.y - gap) - m_hi.y));
        }
        if moving_edges.is_empty() {
            continue;
        }
        let neighbor_placed = [PlacedBlank { blank: neighbor_blank, pose: neighbor.pose }];
        let Ok(neighbor_edges) = straight_edges(&neighbor_placed) else {
            continue;
        };
        for me in &moving_edges {
            let mdx = me.to.x - me.from.x;
            let mdy = me.to.y - me.from.y;
            let m_vert = within_rounding(mdx, scale);
            let m_horiz = within_rounding(mdy, scale);
            if !m_vert && !m_horiz {
                continue;
            }
            for ne in &neighbor_edges {
                let ndx = ne.to.x - ne.from.x;
                let ndy = ne.to.y - ne.from.y;
                if m_vert && within_rounding(ndx, scale) {
                    // `straight_edges` keeps material on the left: dy < 0 has outward normal -X,
                    // dy > 0 has outward normal +X.
                    let (my0, my1) = (me.from.y.min(me.to.y), me.from.y.max(me.to.y));
                    let (ny0, ny1) = (ne.from.y.min(ne.to.y), ne.from.y.max(ne.to.y));
                    let overlap = my1.min(ny1) - my0.max(ny0);
                    if overlap <= 0.0 || within_rounding(overlap, scale) {
                        continue;
                    }
                    let mx = 0.5 * (me.from.x + me.to.x);
                    let nx = 0.5 * (ne.from.x + ne.to.x);
                    if mdy < 0.0 && ndy > 0.0 {
                        consider_x(desired_offset.x + ((nx + kerf) - mx));
                    } else if mdy > 0.0 && ndy < 0.0 {
                        consider_x(desired_offset.x + ((nx - kerf) - mx));
                    }
                } else if m_horiz && within_rounding(ndy, scale) {
                    // dx > 0 has outward normal -Y, dx < 0 has outward normal +Y.
                    let (mx0, mx1) = (me.from.x.min(me.to.x), me.from.x.max(me.to.x));
                    let (nx0, nx1) = (ne.from.x.min(ne.to.x), ne.from.x.max(ne.to.x));
                    let overlap = mx1.min(nx1) - mx0.max(nx0);
                    if overlap <= 0.0 || within_rounding(overlap, scale) {
                        continue;
                    }
                    let my = 0.5 * (me.from.y + me.to.y);
                    let ny = 0.5 * (ne.from.y + ne.to.y);
                    if mdx > 0.0 && ndx < 0.0 {
                        consider_y(desired_offset.y + ((ny + kerf) - my));
                    } else if mdx < 0.0 && ndx > 0.0 {
                        consider_y(desired_offset.y + ((ny - kerf) - my));
                    }
                }
            }
        }
    }

    Vec2::new(best_x.map_or(desired_offset.x, |(_, x)| x), best_y.map_or(desired_offset.y, |(_, y)| y))
}

fn transform_in_place(blank: &PartBlank, old_pose: Pose, new_pose: Pose) -> Result<Pose, String> {
    let [lo0, hi0] = tight_bounds(blank, &old_pose)?;
    let [lo1, hi1] = tight_bounds(blank, &new_pose)?;
    let c0x = 0.5 * (lo0.x + hi0.x);
    let c0y = 0.5 * (lo0.y + hi0.y);
    let c1x = 0.5 * (lo1.x + hi1.x);
    let c1y = 0.5 * (lo1.y + hi1.y);
    Ok(Pose { offset: Vec2::new(new_pose.offset.x + (c0x - c1x), new_pose.offset.y + (c0y - c1y)), ..new_pose })
}

/// Rotates `pose` by `delta_deg` (normalized to `[0, 360)`) while keeping the tight bounding-box
/// center of `blank` fixed.
pub fn rotate_part_in_place(blank: &PartBlank, pose: Pose, delta_deg: f64) -> Result<Pose, String> {
    if !delta_deg.is_finite() {
        return Err("rotation angle must be finite".into());
    }
    let angle_deg = (pose.angle_deg + delta_deg).rem_euclid(360.0);
    let rotated = Pose { offset: pose.offset, angle_deg, mirror: pose.mirror };
    transform_in_place(blank, pose, rotated)
}

/// Toggles `pose.mirror` while keeping the tight bounding-box center of `blank` fixed.
pub fn mirror_part_in_place(blank: &PartBlank, pose: Pose) -> Result<Pose, String> {
    let mirrored = Pose { offset: pose.offset, angle_deg: pose.angle_deg, mirror: !pose.mirror };
    transform_in_place(blank, pose, mirrored)
}

fn remap_bridges_after_remove(bridges: &mut Vec<Bridge>, index: usize) {
    bridges.retain_mut(|b| {
        if b.parts.contains(&index) {
            return false;
        }
        for p in &mut b.parts {
            if *p > index {
                *p -= 1;
            }
        }
        true
    });
}

/// Removes `sheet.parts[index]`, drops any `bridges` or `suppressed_bridges` referencing `index`,
/// and decrements higher part indices in the remaining bridges.
pub fn remove_part_from_sheet(sheet: &mut SheetNest, index: usize) -> Option<PlacedPart> {
    if index >= sheet.parts.len() {
        return None;
    }
    let removed = sheet.parts.remove(index);
    remap_bridges_after_remove(&mut sheet.bridges, index);
    remap_bridges_after_remove(&mut sheet.suppressed_bridges, index);
    Some(removed)
}

/// Drops all `bridges` and `suppressed_bridges` referencing `index`.
pub fn clear_part_bridges(sheet: &mut SheetNest, index: usize) {
    sheet.bridges.retain(|b| !b.parts.contains(&index));
    sheet.suppressed_bridges.retain(|b| !b.parts.contains(&index));
}

/// Returns the index into `layout.bridges` of the closest bridge within `max_dist` of `point`.
pub fn find_bridge_at(layout: &CutLayout, point: Vec2, max_dist: f64) -> Option<usize> {
    if !max_dist.is_finite() || max_dist < 0.0 {
        return None;
    }
    let mut best: Option<(usize, f64)> = None;
    for (idx, bridge) in layout.bridges.iter().enumerate() {
        let dist = point_to_segment_dist(point, bridge.from, bridge.to);
        if dist <= max_dist && best.is_none_or(|(_, best_dist)| dist < best_dist) {
            best = Some((idx, dist));
        }
    }
    best.map(|(idx, _)| idx)
}

fn contains_segment(full: &LineParams, a: Vec2, b: Vec2) -> bool {
    if !within_rounding(full.perp_distance(a), full.scale) || !within_rounding(full.perp_distance(b), full.scale) {
        return false;
    }
    let ta = full.projection(a);
    let tb = full.projection(b);
    let lo = ta.min(tb);
    let hi = ta.max(tb);
    (lo >= 0.0 || within_rounding(lo, full.scale)) && (hi <= full.len || within_rounding(hi - full.len, full.scale))
}

/// Attempts to place a manual bridge at the closest straight cut segment (shared or outer contour)
/// within `max_dist` of `click`. Validates minimum segment length, `corner_clearance` against the
/// underlying full straight edge, and `bend_clearance` against bends of all involved parts.
pub fn try_add_manual_bridge(
    sheet: &SheetNest,
    parts: &[PartBlank],
    profile: &NestProfile,
    layout: &CutLayout,
    click: Vec2,
    max_dist: f64,
) -> Result<Bridge, String> {
    if !max_dist.is_finite() || max_dist < 0.0 {
        return Err("`max_dist` must be a finite non-negative number".into());
    }
    enum Source {
        Shared([usize; 2]),
        Outer(usize),
    }
    let mut best: Option<(f64, Vec2, Vec2, Source)> = None;
    for cut in &layout.shared {
        let dist = point_to_segment_dist(click, cut.from, cut.to);
        if dist <= max_dist && best.as_ref().is_none_or(|(best_dist, ..)| dist < *best_dist) {
            best = Some((dist, cut.from, cut.to, Source::Shared(cut.parts)));
        }
    }
    for (p, part) in layout.parts.iter().enumerate() {
        for piece in &part.outer {
            let FlatPiece::Line(a, b) = *piece else {
                continue;
            };
            let dist = point_to_segment_dist(click, a, b);
            if dist <= max_dist && best.as_ref().is_none_or(|(best_dist, ..)| dist < *best_dist) {
                best = Some((dist, a, b, Source::Outer(p)));
            }
        }
    }
    let Some((_, seg_a, seg_b, source)) = best else {
        return Err("no straight cut segment within snap distance".into());
    };
    let Some(seg_line) = LineParams::new(seg_a, seg_b) else {
        return Err("cannot place a bridge on a zero-length cut segment".into());
    };
    let width = if profile.bridges.width > 0.0 { profile.bridges.width } else { 1.0 };
    if seg_line.len < width && !within_rounding(seg_line.len - width, seg_line.scale) {
        return Err(format!("cut segment length ({:.2} mm) is shorter than bridge width ({:.2} mm)", seg_line.len, width));
    }
    let half = 0.5 * width;
    let t_center = seg_line.projection(click);
    let min_c = half.min(0.5 * seg_line.len);
    let max_c = (seg_line.len - half).max(0.5 * seg_line.len);
    let t_center = t_center.clamp(min_c, max_c);
    let from = seg_line.point((t_center - half).max(0.0));
    let to = seg_line.point((t_center + half).min(seg_line.len));

    let placed: Vec<PlacedBlank<'_>> = sheet
        .parts
        .iter()
        .map(|pl| {
            parts
                .get(pl.part)
                .map(|blank| PlacedBlank { blank, pose: pl.pose })
                .ok_or_else(|| format!("placed part index {} is out of range", pl.part))
        })
        .collect::<Result<_, _>>()?;

    let (bridge_parts, full_line) = match source {
        Source::Outer(p) => {
            if p >= placed.len() {
                return Err(format!("part index {p} is out of range"));
            }
            let found = placed[p].outer().into_iter().find_map(|piece| {
                let FlatPiece::Line(ea, eb) = piece else {
                    return None;
                };
                let line = LineParams::new(ea, eb)?;
                contains_segment(&line, from, to).then_some(line)
            });
            (vec![p], found.unwrap_or(seg_line))
        }
        Source::Shared(pair) => {
            if pair[0] >= placed.len() || pair[1] >= placed.len() {
                return Err("shared cut references a part outside the sheet".into());
            }
            let base = common_cuts(&placed, profile.kerf)?;
            let sorted_pair = [pair[0].min(pair[1]), pair[0].max(pair[1])];
            let found = base.shared.iter().find_map(|cut| {
                if cut.parts != sorted_pair {
                    return None;
                }
                let line = LineParams::new(cut.from, cut.to)?;
                contains_segment(&line, from, to).then_some(line)
            });
            (sorted_pair.to_vec(), found.unwrap_or(seg_line))
        }
    };

    let u0 = full_line.projection(from);
    let u1 = full_line.projection(to);
    let (u_lo, u_hi) = if u0 <= u1 { (u0, u1) } else { (u1, u0) };
    let cc = profile.bridges.corner_clearance;
    if cc > 0.0
        && ((u_lo < cc && !within_rounding(cc - u_lo, full_line.scale))
            || (full_line.len - u_hi < cc && !within_rounding(cc - (full_line.len - u_hi), full_line.scale)))
    {
        return Err(format!("bridge violates corner clearance ({cc:.2} mm)"));
    }

    let bc = profile.bridges.bend_clearance;
    for &p in &bridge_parts {
        for guide in placed[p].bends() {
            for (ba, bb) in bend_intervals(&full_line, &guide.curve)? {
                let dist = if u_hi < ba {
                    ba - u_hi
                } else if u_lo > bb {
                    u_lo - bb
                } else {
                    0.0
                };
                if bc > 0.0 && dist < bc && !within_rounding(bc - dist, full_line.scale) {
                    return Err(format!("bridge violates bend clearance ({bc:.2} mm)"));
                }
            }
        }
    }

    Ok(Bridge { from, to, parts: bridge_parts })
}

/// Removes a manual/cassette bridge from `sheet.bridges` if one matches (same sorted `parts` and
/// midpoint within 0.5 mm); otherwise records `bridge` in `sheet.suppressed_bridges` so the
/// corresponding auto-generated bridge is omitted.
pub fn remove_bridge_from_sheet(sheet: &mut SheetNest, bridge: &Bridge) {
    let target_mid = bridge_midpoint(bridge);
    let mut best: Option<(usize, f64)> = None;
    for (idx, existing) in sheet.bridges.iter().enumerate() {
        if bridge_matches(existing, bridge, BRIDGE_MATCH_TOL) {
            let mid = bridge_midpoint(existing);
            let dist = libm::hypot(mid.x - target_mid.x, mid.y - target_mid.y);
            if best.is_none_or(|(_, best_dist)| dist < best_dist) {
                best = Some((idx, dist));
            }
        }
    }
    if let Some((idx, _)) = best {
        sheet.bridges.remove(idx);
        return;
    }
    if !sheet.suppressed_bridges.iter().any(|existing| bridge_matches(existing, bridge, BRIDGE_MATCH_TOL)) {
        sheet.suppressed_bridges.push(bridge.clone());
    }
}

/// Recomputes the final [`CutLayout`] for `sheet_index` and the overall [`NestReport`] for
/// `result`.
pub fn recompute_sheet_edit(
    result: &NestResult,
    parts: &[PartBlank],
    profile: &NestProfile,
    sheet_index: usize,
) -> Result<(CutLayout, NestReport), String> {
    let Some(sheet) = result.sheets.get(sheet_index) else {
        return Err(format!("sheet index {sheet_index} is out of range ({} sheets)", result.sheets.len()));
    };
    let layout = sheet_cut_layout(sheet, parts, profile)?;
    let report = nest_report(result, parts, profile)?;
    Ok((layout, report))
}
