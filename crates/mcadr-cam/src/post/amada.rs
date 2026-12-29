//! Amada AMNC / Fanuc-like ISO G-code postprocessor (`.NC`, CRLF).
//!
//! Matches the production format of `Amada LCG3015AJ-2KWT`:
//! - Header comments `(PR/...)`, `(MC/...)`, `(MA/...)`, `(PZ/...)`, `(WK/...)`, `(CL/...)`, `(BP/...)`
//! - `M102(<table>)`, `G90G92X..Y..(X..Y..)`, `M100`
//! - Per-part checkpoint blocks `N0001`, `N0002`, ...
//! - `E002` + `G112 X.. Y.. I<R> Q<lead> K<angle>` for circular holes
//! - `E003` + `G00 G42` + `M103` + `G01`/`G02`/`G03 R..` + `M104` + `G00 G40`
//! - Micro-joints via contour split with beam off/on and re-lead-in
//! - Footer `M101`, `G50`

use std::f64::consts::{PI, TAU};
use std::fmt::Write as _;

use mcadr_math::Vec2;

use crate::error::CamError;
use crate::ir::{CamSheet, CutGeometry, CutOp, CutSegment, KerfSide, MicroJoint, arc_sweep};
use crate::profile::{ArcFormat, MachineProfile, MicroJointMode};
use crate::validate::ValidatedProgram;

const CRLF: &str = "\r\n";

/// Emits an Amada `.NC` program for one sheet of a `ValidatedProgram`.
pub fn emit_sheet(validated: &ValidatedProgram, sheet_index: usize, profile: &MachineProfile) -> Result<String, CamError> {
    let program = validated.program();
    let sheet = program.sheets.get(sheet_index).ok_or_else(|| CamError::InvalidInput(format!("sheet index {sheet_index} out of range")))?;
    let tech = profile.find_material(&program.material, program.thickness)?;

    let mut out = String::with_capacity(sheet.blocks.len() * 256);

    // 1. Header comments.
    let prog_name = if program.sheets.len() > 1 { format!("{}-{}", program.program_name, sheet_index + 1) } else { program.program_name.clone() };
    let ma_code = tech.material_code.clone().unwrap_or_else(|| format!("{}-{}", program.material, fmt_num(program.thickness, 2)));
    let used_w = sheet.used_bbox.width();
    let used_h = sheet.used_bbox.height();

    let _ = write!(out, "(PR/{prog_name}){CRLF}");
    let _ = write!(out, "(MC/{}){CRLF}", profile.machine_code);
    let _ = write!(out, "(MA/{ma_code}){CRLF}");
    let _ = write!(out, "(PZ/ {:7.2}X {:7.2}){CRLF}", used_w, used_h);
    let _ = write!(out, "(WK/ {:7.2}T {:7.2}X {:7.2}){CRLF}", sheet.thickness, sheet.width, sheet.height);

    let clamp_xs: Vec<f64> = profile.clamp_zones.iter().filter_map(|c| c.header_x).collect();
    if !clamp_xs.is_empty() {
        out.push_str("(CL/");
        for x in clamp_xs {
            let _ = write!(out, " {:7.2}", x);
        }
        out.push(')');
        out.push_str(CRLF);
    }
    let _ = write!(out, "(BP/    0.00X    0.00){CRLF}");
    out.push_str(CRLF);

    // 2. Machine setup.
    let _ = write!(out, "M102({}){CRLF}", tech.controller_table);
    let g92_x = profile.work_area.g92_x.unwrap_or(profile.work_area.max_x);
    let g92_y = profile.work_area.g92_y.unwrap_or(profile.work_area.max_y);
    let _ = write!(out, "G90G92X{}Y{}(X{}Y{}){CRLF}", fmt_coord(g92_x), fmt_coord(g92_y), fmt_coord(used_w), fmt_coord(used_h));
    let _ = write!(out, "M100{CRLF}");

    // 3. Per-part checkpoint blocks.
    emit_blocks(&mut out, sheet, profile, tech.outer_lead_in.length)?;

    // 4. Footer.
    let _ = write!(out, "M101{CRLF}");
    let _ = write!(out, "G50{CRLF}");

    Ok(out)
}

fn emit_blocks(out: &mut String, sheet: &CamSheet, profile: &MachineProfile, re_lead_len: f64) -> Result<(), CamError> {
    let mut rapid_iter = sheet.rapids.iter().peekable();
    for block in &sheet.blocks {
        if let Some(cid) = block.common_cut_cluster_id {
            let _ = write!(out, "(PART {} CLUSTER {cid}){CRLF}", block.part_id);
        }
        let _ = write!(out, "N{:04}{CRLF}", block.seq_no);
        let mut active_cond: Option<&str> = None;

        for op in &block.ops {
            if let Some(rapid) = rapid_iter.peek()
                && rapid.to_seq_no == block.seq_no
            {
                if rapid.crosses_cut_contour {
                    let _ = write!(out, "(FROG-LEAP){CRLF}");
                }
                rapid_iter.next();
            }
            if active_cond != Some(op.condition_id.as_str()) {
                let _ = write!(out, "{}{CRLF}", op.condition_id);
                active_cond = Some(op.condition_id.as_str());
            }
            emit_op(out, op, profile, re_lead_len)?;
        }
    }
    Ok(())
}

fn emit_op(out: &mut String, op: &CutOp, profile: &MachineProfile, re_lead_len: f64) -> Result<(), CamError> {
    match &op.geometry {
        CutGeometry::Circle { center, radius, .. } if profile.capabilities.use_circle_macro_g112 => {
            let q = op.lead_in.as_ref().map_or(1.0, |l| l.length);
            let k = op.start_angle_deg;
            let _ =
                write!(out, "G112X{}Y{}I{}Q{}K{}{CRLF}", fmt_coord(center.x), fmt_coord(center.y), fmt_coord(*radius), fmt_coord(q), fmt_coord(k));
            Ok(())
        }
        CutGeometry::Circle { center, radius, ccw } => {
            // Fallback when G112 macro is disabled: two 180° arcs.
            let p_right = Vec2::new(center.x + radius, center.y);
            let p_left = Vec2::new(center.x - radius, center.y);
            let segs = vec![
                CutSegment::Arc { from: p_right, to: p_left, center: *center, radius: *radius, ccw: *ccw },
                CutSegment::Arc { from: p_left, to: p_right, center: *center, radius: *radius, ccw: *ccw },
            ];
            let pierce = op.lead_in.as_ref().map_or(p_right, |l| l.point);
            emit_chain(out, &segs, pierce, op.kerf_side, profile.capabilities.arc_format);
            Ok(())
        }
        CutGeometry::Path { segments, .. } => {
            if segments.is_empty() {
                return Ok(());
            }
            let chains = if profile.capabilities.micro_joint_mode == MicroJointMode::ContourSplit && !op.micro_joints.is_empty() {
                split_path_by_micro_joints(segments, &op.micro_joints)
            } else {
                vec![segments.clone()]
            };

            for (chain_idx, chain) in chains.iter().enumerate() {
                if chain.is_empty() {
                    continue;
                }
                let pierce = if chain_idx == 0 {
                    op.lead_in.as_ref().map_or(chain[0].from(), |l| l.point)
                } else {
                    compute_re_lead_point(&chain[0], re_lead_len)
                };
                emit_chain(out, chain, pierce, op.kerf_side, profile.capabilities.arc_format);
            }
            Ok(())
        }
    }
}

fn emit_chain(out: &mut String, segments: &[CutSegment], pierce: Vec2, kerf: KerfSide, arc_format: ArcFormat) {
    let g_kerf = match kerf {
        KerfSide::Left => "G41",
        KerfSide::Right => "G42",
        KerfSide::Center => "G40",
    };
    let start = segments[0].from();
    let _ = write!(out, "G00{g_kerf}X{}Y{}{CRLF}", fmt_coord(pierce.x), fmt_coord(pierce.y));
    let _ = write!(out, "M103{CRLF}");

    let mut cur = pierce;
    if libm::hypot(start.x - cur.x, start.y - cur.y) > 1e-4 {
        emit_linear(out, cur, start);
        cur = start;
    }

    for seg in segments {
        match *seg {
            CutSegment::Line { to, .. } => {
                emit_linear(out, cur, to);
                cur = to;
            }
            CutSegment::Arc { from, to, center, radius, ccw } => {
                emit_arc(out, from, to, center, radius, ccw, arc_format);
                cur = to;
            }
        }
    }

    let _ = write!(out, "M104{CRLF}");
    let _ = write!(out, "G00G40{CRLF}");
}

fn emit_linear(out: &mut String, cur: Vec2, to: Vec2) {
    let dx = (to.x - cur.x).abs();
    let dy = (to.y - cur.y).abs();
    if dx <= 1e-4 && dy <= 1e-4 {
        return;
    }
    if dx > 1e-4 && dy > 1e-4 {
        let _ = write!(out, "G01X{}Y{}{CRLF}", fmt_coord(to.x), fmt_coord(to.y));
    } else if dx > 1e-4 {
        let _ = write!(out, "G01X{}{CRLF}", fmt_coord(to.x));
    } else {
        let _ = write!(out, "G01Y{}{CRLF}", fmt_coord(to.y));
    }
}

fn emit_arc(out: &mut String, from: Vec2, to: Vec2, center: Vec2, radius: f64, ccw: bool, arc_format: ArcFormat) {
    let g_code = if ccw { "G03" } else { "G02" };
    let a0 = libm::atan2(from.y - center.y, from.x - center.x);
    let a1 = libm::atan2(to.y - center.y, to.x - center.x);
    let sweep = arc_sweep(a0, a1, ccw);

    match arc_format {
        ArcFormat::Radius => {
            // Split arcs > 180° into two positive-radius arcs to avoid R-sign ambiguity.
            if sweep > PI + 1e-6 {
                let half = 0.5 * sweep;
                let mid_angle = if ccw { (a0 + half).rem_euclid(TAU) } else { (a0 - half).rem_euclid(TAU) };
                let (sm, cm) = libm::sincos(mid_angle);
                let mid = Vec2::new(center.x + radius * cm, center.y + radius * sm);
                let _ = write!(out, "{g_code}X{}Y{}R{}{CRLF}", fmt_coord(mid.x), fmt_coord(mid.y), fmt_coord(radius));
                let _ = write!(out, "{g_code}X{}Y{}R{}{CRLF}", fmt_coord(to.x), fmt_coord(to.y), fmt_coord(radius));
            } else {
                let _ = write!(out, "{g_code}X{}Y{}R{}{CRLF}", fmt_coord(to.x), fmt_coord(to.y), fmt_coord(radius));
            }
        }
        ArcFormat::Ij => {
            let i = center.x - from.x;
            let j = center.y - from.y;
            let _ = write!(out, "{g_code}X{}Y{}I{}J{}{CRLF}", fmt_coord(to.x), fmt_coord(to.y), fmt_coord(i), fmt_coord(j));
        }
    }
}

/// Splits a path into separate chains at micro-joint gaps (beam off at `gap_start`, resume at `gap_end`).
fn split_path_by_micro_joints(segments: &[CutSegment], joints: &[MicroJoint]) -> Vec<Vec<CutSegment>> {
    let mut chains: Vec<Vec<CutSegment>> = Vec::new();
    let mut current: Vec<CutSegment> = Vec::new();

    for (seg_idx, seg) in segments.iter().enumerate() {
        let mut seg_joints: Vec<&MicroJoint> = joints.iter().filter(|j| j.segment_index == seg_idx).collect();
        if seg_joints.is_empty() {
            current.push(seg.clone());
            continue;
        }
        seg_joints.sort_by(|a, b| a.offset_along_segment.total_cmp(&b.offset_along_segment));

        if let CutSegment::Line { from, to } = *seg {
            let mut cursor = from;
            for mj in seg_joints {
                if libm::hypot(mj.gap_start.x - cursor.x, mj.gap_start.y - cursor.y) > 1e-4 {
                    current.push(CutSegment::Line { from: cursor, to: mj.gap_start });
                }
                if !current.is_empty() {
                    chains.push(std::mem::take(&mut current));
                }
                cursor = mj.gap_end;
            }
            if libm::hypot(to.x - cursor.x, to.y - cursor.y) > 1e-4 {
                current.push(CutSegment::Line { from: cursor, to });
            }
        } else {
            current.push(seg.clone());
        }
    }

    if !current.is_empty() {
        chains.push(current);
    }
    chains
}

fn compute_re_lead_point(first_seg: &CutSegment, length: f64) -> Vec2 {
    let start = first_seg.from();
    let tangent = match *first_seg {
        CutSegment::Line { from, to } => {
            let dx = to.x - from.x;
            let dy = to.y - from.y;
            let l = libm::hypot(dx, dy).max(1e-12);
            Vec2::new(dx / l, dy / l)
        }
        CutSegment::Arc { from, center, ccw, .. } => {
            let rx = from.x - center.x;
            let ry = from.y - center.y;
            let l = libm::hypot(rx, ry).max(1e-12);
            if ccw { Vec2::new(-ry / l, rx / l) } else { Vec2::new(ry / l, -rx / l) }
        }
    };
    Vec2::new(start.x + tangent.y * length, start.y - tangent.x * length)
}

/// Formats a coordinate with up to 3 decimals, trimming trailing zeros (Amada style: `12.5`, `3070.`).
fn fmt_coord(v: f64) -> String {
    let v = if v.abs() < 5e-4 { 0.0 } else { v };
    let s = format!("{v:.3}");
    let trimmed = s.trim_end_matches('0');
    trimmed.to_string()
}

fn fmt_num(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_string()
}
