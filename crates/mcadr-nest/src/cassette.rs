//! Cassettes of identical blanks bent together: stitching edges perpendicular to the bend lines,
//! aligned bend lines and bridges on chosen panels.

use mcadr_math::{Vec2, parallel2d, within_rounding};
use mcadr_ops::FlatPiece;

use crate::bridges::{BridgeBreak, bridge_spans};
use crate::cut::Bridge;
use crate::geom::{Pose, loop_extent, outline_loop};
use crate::{NestProfile, PartBlank};

/// The stitching geometry of a blank for cassettes: its bend direction and the straight outer
/// edges at both ends that touch the next copy.
#[derive(Clone, Debug, PartialEq)]
pub struct StitchEdges {
    /// The unit vector along the bend lines, in the direction of the first line guide as stored.
    pub bend_axis: Vec2,
    /// The left normal of `bend_axis` (`(-u.y, u.x)`).
    pub across: Vec2,
    /// The straight outer edges at the minimum coordinate along `bend_axis`, sorted across.
    pub leading: Vec<FlatPiece>,
    /// The straight outer edges at the maximum coordinate along `bend_axis`, sorted across.
    pub trailing: Vec<FlatPiece>,
    /// The minimum and maximum coordinates of the contour along `bend_axis`.
    pub along: [f64; 2],
    /// The minimum and maximum coordinates of the contour along `across`.
    pub span: [f64; 2],
    /// The transverse coordinates of the bend lines, ascending.
    pub bends: Vec<f64>,
}

/// A row of identical blanks bent together.
#[derive(Clone, Debug, PartialEq)]
pub struct Cassette {
    /// The poses of the copies in the local coordinates of the cassette: copy 0 is
    /// `Pose::identity()`, copy `k` is shifted by `bend_axis * (k * pitch)`.
    pub poses: Vec<Pose>,
    /// The bridges on the seams between neighbouring copies, in local cassette coordinates,
    /// with `parts: [k, k + 1]`.
    pub bridges: Vec<Bridge>,
}

fn dot(a: Vec2, b: Vec2) -> f64 {
    a.x * b.x + a.y * b.y
}

fn cross(a: Vec2, b: Vec2) -> f64 {
    a.x * b.y - a.y * b.x
}

fn sub(a: Vec2, b: Vec2) -> Vec2 {
    Vec2::new(a.x - b.x, a.y - b.y)
}

/// Finds the straight outer edges of `blank` perpendicular to its bend lines and checks that the
/// bend lines run across the full stitching width and that both ends share one continuous edge
/// interval equal to the contour span.
pub fn stitch_edges(blank: &PartBlank) -> Result<StitchEdges, String> {
    if blank.bends.is_empty() {
        return Err(format!("part `{}`: no bend guides for a cassette", blank.id));
    }
    let mut lines = Vec::with_capacity(blank.bends.len());
    for guide in &blank.bends {
        let FlatPiece::Line(a, b) = guide.curve else {
            return Err("bend guides must be straight for a cassette".into());
        };
        let len = libm::hypot(b.x - a.x, b.y - a.y);
        if len <= 0.0 || !len.is_finite() {
            return Err(format!("part `{}`: bend guide has zero length", blank.id));
        }
        lines.push((a, b));
    }
    let (first_a, first_b) = lines[0];
    let first = sub(first_b, first_a);
    let first_len = libm::hypot(first.x, first.y);
    let bend_axis = Vec2::new(first.x / first_len, first.y / first_len);
    let across = Vec2::new(-bend_axis.y, bend_axis.x);

    let contour = outline_loop(blank, &Pose::identity())?;
    let along = loop_extent(&contour, bend_axis);
    let span = loop_extent(&contour, across);
    let scale = along[0].abs().max(along[1].abs()).max(span[0].abs()).max(span[1].abs()).max(1.0);
    let near = |value: f64, target: f64| within_rounding(value - target, scale);

    let mut bend_positions = Vec::with_capacity(lines.len());
    for &(a, b) in &lines {
        let d = sub(b, a);
        let len = libm::hypot(d.x, d.y);
        let parallel = parallel2d(a, b, Vec2::new(0.0, 0.0), bend_axis) || within_rounding(cross(d, bend_axis), len + scale);
        if !parallel {
            return Err(format!("part `{}`: bend guides are not parallel", blank.id));
        }
        let ua = dot(a, bend_axis);
        let ub = dot(b, bend_axis);
        let spans = (near(ua, along[0]) && near(ub, along[1])) || (near(ua, along[1]) && near(ub, along[0]));
        if !spans {
            return Err("bend guide does not span the stitching width".into());
        }
        bend_positions.push(0.5 * (dot(a, across) + dot(b, across)));
    }
    bend_positions.sort_by(f64::total_cmp);

    let mut bounds = Vec::with_capacity(bend_positions.len() + 2);
    bounds.push(span[0]);
    bounds.extend(bend_positions.iter().copied());
    bounds.push(span[1]);
    for pair in bounds.windows(2) {
        if pair[0] >= pair[1] || within_rounding(pair[1] - pair[0], scale) {
            return Err(format!("part `{}`: bend lines leave an empty panel", blank.id));
        }
    }

    let mut leading = Vec::new();
    let mut trailing = Vec::new();
    for piece in &blank.outer {
        let FlatPiece::Line(a, b) = piece else {
            continue;
        };
        let d = sub(*b, *a);
        let len = libm::hypot(d.x, d.y);
        if len <= 0.0 || !len.is_finite() {
            continue;
        }
        let perpendicular = within_rounding(dot(d, bend_axis), len + scale) || parallel2d(*a, *b, Vec2::new(0.0, 0.0), across);
        if !perpendicular {
            continue;
        }
        let (ua, ub) = (dot(*a, bend_axis), dot(*b, bend_axis));
        let side = if near(ua, along[0]) && near(ub, along[0]) {
            &mut leading
        } else if near(ua, along[1]) && near(ub, along[1]) {
            &mut trailing
        } else {
            continue;
        };
        let (va, vb) = (dot(*a, across), dot(*b, across));
        let (lo, hi) = if va <= vb { (va, vb) } else { (vb, va) };
        side.push((lo, hi, piece.clone()));
    }

    let (leading_pieces, leading_interval) = side_edges(&blank.id, "leading", leading, scale)?;
    let (trailing_pieces, trailing_interval) = side_edges(&blank.id, "trailing", trailing, scale)?;
    if !near(leading_interval.0, trailing_interval.0) || !near(leading_interval.1, trailing_interval.1) {
        return Err(format!("part `{}`: leading and trailing stitch edges have different intervals", blank.id));
    }
    if !near(leading_interval.0, span[0]) || !near(leading_interval.1, span[1]) {
        return Err(format!("part `{}`: stitch edges do not match the contour span", blank.id));
    }

    Ok(StitchEdges { bend_axis, across, leading: leading_pieces, trailing: trailing_pieces, along, span, bends: bend_positions })
}

fn side_edges(id: &str, side: &str, mut edges: Vec<(f64, f64, FlatPiece)>, scale: f64) -> Result<(Vec<FlatPiece>, (f64, f64)), String> {
    if edges.is_empty() {
        return Err(format!("part `{id}`: no straight {side} stitch edges perpendicular to the bend lines"));
    }
    edges.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for &(lo, hi, _) in &edges {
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
    if merged.len() != 1 {
        return Err(format!("part `{id}`: {side} stitch edges do not form one continuous interval"));
    }
    Ok((edges.into_iter().map(|(_, _, piece)| piece).collect(), merged[0]))
}

struct CassettePlan {
    edges: StitchEdges,
    pitch: f64,
    max_n: u32,
    bounds: Vec<f64>,
    selected_panels: Vec<usize>,
    break_opts: BridgeBreak,
}

fn prepare_cassette(blank: &PartBlank, cap: u32, profile: &NestProfile) -> Result<CassettePlan, String> {
    profile.validate()?;
    if !profile.cassette.enabled {
        return Err("cassettes are disabled in profile.cassette".into());
    }
    if cap == 0 {
        return Err("cassette count must be greater than 0".into());
    }
    if profile.bridges.width <= 0.0 {
        return Err("`bridges.width` must be greater than 0 for a cassette".into());
    }
    let edges = stitch_edges(blank)?;
    let extent_u = edges.along[1] - edges.along[0];
    let extent_v = edges.span[1] - edges.span[0];
    if extent_u <= 0.0 || !extent_u.is_finite() || extent_v <= 0.0 || !extent_v.is_finite() {
        return Err(format!("part `{}`: degenerate stitching extent", blank.id));
    }
    let pitch = extent_u + profile.kerf;
    let scale = edges.along[0].abs().max(edges.along[1].abs()).max(edges.span[0].abs()).max(edges.span[1].abs()).max(1.0);
    let le_within = |a: f64, b: f64| a <= b || within_rounding(a - b, scale);
    let bend_len = |n: u32| {
        let n = f64::from(n);
        n * extent_u + (n - 1.0) * profile.kerf
    };

    let mut max_n = cap;
    if let Some(limit) = profile.cassette.max_count {
        max_n = max_n.min(limit);
    }
    if let Some(limit) = profile.cassette.max_bend_length {
        if !le_within(bend_len(1), limit) {
            return Err("`cassette.max_bend_length` is smaller than one part".into());
        }
        let mut lo = 1u32;
        let mut hi = max_n;
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            if le_within(bend_len(mid), limit) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        max_n = lo;
    }

    let inner_w = profile.sheet.width - 2.0 * profile.sheet.margin;
    let inner_h = profile.sheet.height - 2.0 * profile.sheet.margin;
    let fits_sheet = |n: u32| -> bool {
        let row = bend_len(n);
        (le_within(row, inner_w) && le_within(extent_v, inner_h)) || (le_within(row, inner_h) && le_within(extent_v, inner_w))
    };
    if !fits_sheet(1) {
        return Err("a cassette of one part does not fit the sheet".into());
    }
    let mut lo = 1u32;
    let mut hi = max_n;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if fits_sheet(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    max_n = lo;

    let mut bounds = Vec::with_capacity(edges.bends.len() + 2);
    bounds.push(edges.span[0]);
    bounds.extend(edges.bends.iter().copied());
    bounds.push(edges.span[1]);
    let selected_panels: Vec<usize> = if profile.cassette.break_all_panels {
        if edges.bends.len() < 2 {
            return Err("no panels between bend lines for bridges".into());
        }
        (1..edges.bends.len()).collect()
    } else {
        let panel = profile.cassette.break_panel.unwrap_or(edges.bends.len() / 2);
        if panel > edges.bends.len() {
            return Err(format!("`cassette.break_panel` must be less than {}", edges.bends.len() + 1));
        }
        vec![panel]
    };

    let break_opts = BridgeBreak::from_profile(&profile.bridges);
    Ok(CassettePlan { edges, pitch, max_n, bounds, selected_panels, break_opts })
}

fn build_single_cassette(plan: &CassettePlan, n: u32, profile: &NestProfile) -> Result<Cassette, String> {
    let edges = &plan.edges;
    let mut poses = Vec::with_capacity(n as usize);
    for k in 0..n {
        let offset = Vec2::new(edges.bend_axis.x * f64::from(k) * plan.pitch, edges.bend_axis.y * f64::from(k) * plan.pitch);
        poses.push(Pose { offset, angle_deg: 0.0, mirror: false });
    }
    let mut bridges = Vec::new();
    for k in 0..n.saturating_sub(1) {
        let seam = 0.5 * ((edges.along[1] + f64::from(k) * plan.pitch) + (edges.along[0] + f64::from(k + 1) * plan.pitch));
        for &panel in &plan.selected_panels {
            let lo_v = plan.bounds[panel];
            let hi_v = plan.bounds[panel + 1];
            let panel_len = hi_v - lo_v;
            let start_clearance = if panel == 0 { profile.bridges.corner_clearance } else { profile.bridges.bend_clearance };
            let end_clearance = if panel == edges.bends.len() { profile.bridges.corner_clearance } else { profile.bridges.bend_clearance };
            let a = Vec2::new(edges.bend_axis.x * seam + edges.across.x * lo_v, edges.bend_axis.y * seam + edges.across.y * lo_v);
            let b = Vec2::new(edges.bend_axis.x * seam + edges.across.x * hi_v, edges.bend_axis.y * seam + edges.across.y * hi_v);
            let seam_scale = a.x.abs().max(a.y.abs()).max(b.x.abs()).max(b.y.abs()).max(profile.kerf);
            let (_, gaps) = bridge_spans(panel_len, seam_scale, &plan.break_opts, start_clearance, end_clearance, &[], true)?;
            if gaps.is_empty() {
                return Err(format!("no room for bridges on panel {panel}"));
            }
            for (t0, t1) in gaps {
                let from = Vec2::new(a.x + edges.across.x * t0, a.y + edges.across.y * t0);
                let to = Vec2::new(a.x + edges.across.x * t1, a.y + edges.across.y * t1);
                bridges.push(Bridge { from, to, parts: vec![k as usize, k as usize + 1] });
            }
        }
    }
    Ok(Cassette { poses, bridges })
}

/// Builds cassettes of `count` identical copies of `blank`, splitting them into as many
/// cassettes as the profile limits and the sheet require.
pub fn build_cassettes(blank: &PartBlank, count: u32, profile: &NestProfile) -> Result<Vec<Cassette>, String> {
    let plan = prepare_cassette(blank, count, profile)?;
    let mut cassettes = Vec::new();
    let mut made = 0u32;
    while made < count {
        let n = (count - made).min(plan.max_n);
        cassettes.push(build_single_cassette(&plan, n, profile)?);
        made += n;
    }
    Ok(cassettes)
}

/// Builds a single cassette with the largest number of copies of `blank` that fit the sheet,
/// `cassette.max_count` and `cassette.max_bend_length`.
pub(crate) fn max_cassette(blank: &PartBlank, profile: &NestProfile) -> Result<Cassette, String> {
    let plan = prepare_cassette(blank, u32::MAX, profile)?;
    build_single_cassette(&plan, plan.max_n, profile)
}
