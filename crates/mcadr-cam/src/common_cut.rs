//! Incremental safe common-line cutting ("in 1 cut", tile-by-tile from free edge).
//!
//! Uses `mcadr_nest::common_cuts` to detect shared edges at `kerf` spacing, splits large
//! components into thermally bounded clusters (`max_cluster_size`), orders parts in each cluster
//! from the free edge inward (BFS frontier), and assigns each shared cut to the earlier part in
//! the frontier order so every `PartBlock` remains a self-contained restart checkpoint.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use mcadr_math::Vec2;
use mcadr_nest::{CutLayout, PartBlank, PlacedBlank, SheetNest, common_cuts};
use mcadr_ops::FlatPiece;

use crate::error::CamError;
use crate::ir::CutSegment;
use crate::profile::CommonCutRules;

/// Planned incremental common-cut assignment for one sheet.
#[derive(Clone, Debug, Default)]
pub(crate) struct CommonCutPlan {
    /// Cluster ID assigned to each placed part index that participates in common cutting.
    pub cluster_of_part: BTreeMap<usize, u32>,
    /// Frontier execution rank within the sheet for clustered parts (lower = cut earlier).
    pub cluster_order: Vec<Vec<usize>>,
    /// For each placed part index participating in common cutting: its remaining individual outer
    /// pieces (not shared with active cluster neighbors).
    pub individual_outer: BTreeMap<usize, Vec<FlatPiece>>,
    /// For each placed part index participating in common cutting: the shared cuts it owns
    /// (shared with active cluster neighbors that come AFTER it in frontier order).
    pub owned_shared: BTreeMap<usize, Vec<CutSegment>>,
}

/// Builds an incremental common-cut plan for `sheet`, or returns an empty plan if disabled or no
/// shared cuts exist.
pub(crate) fn build_common_cut_plan(sheet: &SheetNest, parts: &[PartBlank], kerf: f64, rules: &CommonCutRules) -> Result<CommonCutPlan, CamError> {
    if !rules.enabled || rules.max_cluster_size < 2 || sheet.parts.len() < 2 {
        return Ok(CommonCutPlan::default());
    }

    let mut placed_blanks = Vec::with_capacity(sheet.parts.len());
    let mut part_centroids = Vec::with_capacity(sheet.parts.len());
    for placed in &sheet.parts {
        let blank = parts.get(placed.part).ok_or_else(|| CamError::InvalidInput(format!("placed part index {} out of range", placed.part)))?;
        let pb = PlacedBlank { blank, pose: placed.pose };
        let c = estimate_blank_centroid(&pb);
        part_centroids.push(c);
        placed_blanks.push(pb);
    }

    let layout: CutLayout = common_cuts(&placed_blanks, kerf).map_err(CamError::Degenerate)?;
    if layout.shared.is_empty() {
        return Ok(CommonCutPlan::default());
    }

    // Build deterministic adjacency graph of parts sharing a cut.
    let mut adj: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for sc in &layout.shared {
        adj.entry(sc.parts[0]).or_default().insert(sc.parts[1]);
        adj.entry(sc.parts[1]).or_default().insert(sc.parts[0]);
    }

    // Partition connected components into clusters of size <= max_cluster_size in deterministic
    // free-edge BFS frontier order.
    let mut visited: BTreeSet<usize> = BTreeSet::new();
    let mut plan = CommonCutPlan::default();
    let mut next_cluster_id: u32 = 1;

    let all_nodes: Vec<usize> = adj.keys().copied().collect();
    while visited.len() < all_nodes.len() {
        // Pick unvisited free-edge seed: minimum remaining degree, then bottom-left centroid, then index.
        let seed = all_nodes.iter().copied().filter(|n| !visited.contains(n)).min_by(|&a, &b| {
            let da = adj.get(&a).map_or(0, |s| s.iter().filter(|x| !visited.contains(x)).count());
            let db = adj.get(&b).map_or(0, |s| s.iter().filter(|x| !visited.contains(x)).count());
            da.cmp(&db)
                .then_with(|| part_centroids[a].x.total_cmp(&part_centroids[b].x))
                .then_with(|| part_centroids[a].y.total_cmp(&part_centroids[b].y))
                .then_with(|| a.cmp(&b))
        });
        let Some(seed) = seed else {
            break;
        };

        let mut cluster = Vec::new();
        let mut queue = VecDeque::new();
        visited.insert(seed);
        queue.push_back(seed);

        while let Some(u) = queue.pop_front() {
            cluster.push(u);
            if cluster.len() >= rules.max_cluster_size {
                break;
            }
            if let Some(neighbors) = adj.get(&u) {
                // Sort unvisited neighbors deterministically by centroid (x, y) then index.
                let mut nexts: Vec<usize> = neighbors.iter().copied().filter(|n| !visited.contains(n)).collect();
                nexts.sort_by(|&a, &b| {
                    part_centroids[a]
                        .x
                        .total_cmp(&part_centroids[b].x)
                        .then_with(|| part_centroids[a].y.total_cmp(&part_centroids[b].y))
                        .then_with(|| a.cmp(&b))
                });
                for v in nexts {
                    if cluster.len() + queue.len() >= rules.max_cluster_size {
                        break;
                    }
                    if visited.insert(v) {
                        queue.push_back(v);
                    }
                }
            }
        }

        // A single isolated node (left over after splitting a large component) stays a normal part.
        if cluster.len() < 2 {
            continue;
        }

        let cid = next_cluster_id;
        next_cluster_id += 1;
        for &p in &cluster {
            plan.cluster_of_part.insert(p, cid);
        }
        plan.cluster_order.push(cluster);
    }

    if plan.cluster_of_part.is_empty() {
        return Ok(plan);
    }

    // Build rank map within each cluster.
    let mut rank_of_part: BTreeMap<usize, usize> = BTreeMap::new();
    for cluster in &plan.cluster_order {
        for (rank, &part_idx) in cluster.iter().enumerate() {
            rank_of_part.insert(part_idx, rank);
        }
    }

    // Seed individual outer pieces from CutLayout for clustered parts.
    for &part_idx in plan.cluster_of_part.keys() {
        let mut outer = layout.parts[part_idx].outer.clone();
        // If a shared cut crossed a cluster boundary (dropped by max_cluster_size split), restore
        // that edge as an individual outer line so the part stays closed.
        for sc in &layout.shared {
            if sc.parts[0] == part_idx || sc.parts[1] == part_idx {
                let other = if sc.parts[0] == part_idx { sc.parts[1] } else { sc.parts[0] };
                if plan.cluster_of_part.get(&other) != plan.cluster_of_part.get(&part_idx) {
                    outer.push(FlatPiece::Line(sc.from, sc.to));
                }
            }
        }
        plan.individual_outer.insert(part_idx, outer);
        plan.owned_shared.insert(part_idx, Vec::new());
    }

    // Assign each intra-cluster shared cut to the EARLIER part in the frontier order.
    for sc in &layout.shared {
        let a = sc.parts[0];
        let b = sc.parts[1];
        if plan.cluster_of_part.contains_key(&a) && plan.cluster_of_part.get(&a) == plan.cluster_of_part.get(&b) {
            let ra = rank_of_part.get(&a).copied().unwrap_or(usize::MAX);
            let rb = rank_of_part.get(&b).copied().unwrap_or(usize::MAX);
            let owner = if ra <= rb { a } else { b };
            plan.owned_shared.entry(owner).or_default().push(CutSegment::Line { from: sc.from, to: sc.to });
        }
    }

    Ok(plan)
}

fn estimate_blank_centroid(pb: &PlacedBlank) -> Vec2 {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for piece in pb.outer() {
        match piece {
            FlatPiece::Line(a, b) => {
                min_x = min_x.min(a.x).min(b.x);
                max_x = max_x.max(a.x).max(b.x);
                min_y = min_y.min(a.y).min(b.y);
                max_y = max_y.max(a.y).max(b.y);
            }
            FlatPiece::Circle { center, radius } | FlatPiece::Arc { center, radius, .. } => {
                min_x = min_x.min(center.x - radius);
                max_x = max_x.max(center.x + radius);
                min_y = min_y.min(center.y - radius);
                max_y = max_y.max(center.y + radius);
            }
            FlatPiece::Polyline(pts) | FlatPiece::Spline { control_points: pts, .. } => {
                for p in pts {
                    min_x = min_x.min(p.x);
                    max_x = max_x.max(p.x);
                    min_y = min_y.min(p.y);
                    max_y = max_y.max(p.y);
                }
            }
        }
    }
    if min_x.is_finite() { Vec2::new(0.5 * (min_x + max_x), 0.5 * (min_y + max_y)) } else { Vec2::new(0.0, 0.0) }
}
