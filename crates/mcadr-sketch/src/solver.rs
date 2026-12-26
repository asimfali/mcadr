//! Damped minimum-norm Gauss–Newton and rank by QR (D54).
//!
//! After `cadcraft-constraints` (`lm.rs`; MIT OR Apache-2.0, © ArtCraft Team and the CADCraft
//! contributors), rewritten for exact sparse gradients. Each step solves
//! `min ‖Δx‖` subject to `J Δx = −r`, damped: `Δx = −Jᵀ (J Jᵀ + μ I)⁻¹ r`. An under-constrained
//! system therefore moves as little as possible from where it starts. Everything runs in a fixed
//! order: the same input gives the same result bit for bit.

/// Residual function: fills the residuals and, when asked, their gradients as sparse rows
/// `(coordinate, derivative)`; a coordinate may repeat in a row, its entries add.
pub(crate) type Residuals<'a> = dyn Fn(&[f64], Option<&mut Vec<Vec<(usize, f64)>>>, &mut Vec<f64>) + 'a;

pub(crate) enum Fit {
    Converged(Vec<f64>),
    Failed,
}

/// Iterations before giving up.
pub(crate) const MAX_ITER: usize = 200;
/// Iterations before giving up on a quick solve (D241): a drag's frame starts next to the last
/// one's solution and converges in a few, or its placement cannot be had.
pub(crate) const QUICK_ITER: usize = 50;
/// Steps after reaching the tolerance.
const POLISH: usize = 3;

fn max_abs(v: &[f64]) -> f64 {
    v.iter().fold(0.0f64, |m, a| if a.is_finite() { m.max(a.abs()) } else { f64::INFINITY })
}

fn norm2(v: &[f64]) -> f64 {
    v.iter().map(|a| a * a).sum()
}

/// Compact sparse representation of `J` over the `free` coordinates: each row `i` is a sorted
/// slice of `(free_col, derivative)` in `entries[row_ranges[i].0..row_ranges[i].1]`.
struct SparseJac {
    row_ranges: Vec<(usize, usize)>,
    entries: Vec<(usize, f64)>,
    /// For each free column `c`, the list of `(row, derivative)` pairs with nonzero entries.
    col_rows: Vec<Vec<(usize, f64)>>,
}

impl SparseJac {
    fn new(rows: usize, nf: usize) -> Self {
        Self {
            row_ranges: Vec::with_capacity(rows),
            entries: Vec::with_capacity(rows * 4),
            col_rows: (0..nf).map(|_| Vec::with_capacity(4)).collect(),
        }
    }

    fn load(&mut self, grads: &[Vec<(usize, f64)>], column: &[Option<usize>]) {
        self.row_ranges.clear();
        self.entries.clear();
        for col in &mut self.col_rows {
            col.clear();
        }
        for (i, row) in grads.iter().enumerate() {
            let start = self.entries.len();
            for &(c, d) in row {
                if d != 0.0
                    && let Some(Some(k)) = column.get(c)
                {
                    if let Some(existing) = self.entries[start..].iter_mut().find(|e| e.0 == *k) {
                        existing.1 += d;
                    } else {
                        self.entries.push((*k, d));
                    }
                }
            }
            self.entries[start..].sort_unstable_by_key(|e| e.0);
            let mut write = start;
            for read in start..self.entries.len() {
                let (k, d) = self.entries[read];
                if d != 0.0 {
                    self.entries[write] = (k, d);
                    write += 1;
                    self.col_rows[k].push((i, d));
                }
            }
            self.entries.truncate(write);
            self.row_ranges.push((start, write));
        }
    }

    /// Computes symmetric `A = J Jᵀ` (`rows × rows`, row-major) from the sparse column lists.
    fn gram(&self, rows: usize, a: &mut [f64]) {
        a.fill(0.0);
        for list in &self.col_rows {
            for (p, &(i, vi)) in list.iter().enumerate() {
                a[i * rows + i] += vi * vi;
                for &(k, vk) in &list[p + 1..] {
                    let prod = vi * vk;
                    a[i * rows + k] += prod;
                    a[k * rows + i] += prod;
                }
            }
        }
    }

    /// Computes `xn = x − Jᵀ y` over the `free` coordinates.
    fn apply_step(&self, x: &[f64], free: &[usize], y: &[f64], xn: &mut [f64]) {
        xn.copy_from_slice(x);
        for (i, &(start, end)) in self.row_ranges.iter().enumerate() {
            let yi = y[i];
            if yi != 0.0 {
                for &(c, d) in &self.entries[start..end] {
                    xn[free[c]] -= d * yi;
                }
            }
        }
    }
}

fn columns(free: &[usize], n: usize) -> Vec<Option<usize>> {
    let mut column = vec![None; n];
    for (k, &c) in free.iter().enumerate() {
        column[c] = Some(k);
    }
    column
}

/// Moves the `free` coordinates of `x0` until every residual is at most `tol`.
pub(crate) fn solve(f: &Residuals, x0: &[f64], free: &[usize], tol: f64, iterations: usize) -> Fit {
    let mut x = x0.to_vec();
    let mut r = Vec::new();
    f(&x, None, &mut r);
    let rows = r.len();
    if max_abs(&r) <= tol {
        return Fit::Converged(x);
    }
    if free.is_empty() {
        return Fit::Failed;
    }
    let (nf, column) = (free.len(), columns(free, x.len()));
    let mut mu = 1e-10;
    let mut cost = norm2(&r);
    let mut grads = Vec::with_capacity(rows);
    let mut rn = Vec::with_capacity(rows);
    let mut jac = SparseJac::new(rows, nf);
    let mut a = vec![0.0; rows * rows];
    let mut ld = vec![0.0; rows * rows];
    let mut diag = vec![0.0; rows];
    let mut first_nz = vec![0usize; rows];
    let mut y = vec![0.0; rows];
    let mut xn = vec![0.0; x.len()];
    // Once within tolerance, a few more steps polish while they still help: convergence is
    // quadratic, so the result ends near rounding, not near the tolerance.
    let mut polish = POLISH;
    for _ in 0..iterations {
        f(&x, Some(&mut grads), &mut r);
        jac.load(&grads, &column);
        jac.gram(rows, &mut a);
        for (i, slot) in first_nz.iter_mut().enumerate().take(rows) {
            let row_i = i * rows;
            let mut first = i;
            for j in 0..i {
                if a[row_i + j] != 0.0 {
                    first = j;
                    break;
                }
            }
            *slot = first;
        }
        let diag_max = (0..rows).map(|i| a[i * rows + i]).fold(0.0f64, f64::max).max(1e-300);
        let mut improved = false;
        for _ in 0..12 {
            ld.copy_from_slice(&a);
            for i in 0..rows {
                ld[i * rows + i] += mu * diag_max;
            }
            if !solve_spd_ldl(&mut ld, &mut diag, &first_nz, &r, &mut y, rows) {
                mu *= 10.0;
                continue;
            }
            jac.apply_step(&x, free, &y, &mut xn);
            f(&xn, None, &mut rn);
            let cn = norm2(&rn);
            if cn.is_finite() && cn < cost {
                std::mem::swap(&mut x, &mut xn);
                std::mem::swap(&mut r, &mut rn);
                cost = cn;
                mu = (mu * 0.1).max(1e-15);
                improved = true;
                break;
            }
            mu *= 10.0;
        }
        if max_abs(&r) <= tol {
            if !improved || polish == 0 {
                return Fit::Converged(x);
            }
            polish -= 1;
        } else if !improved {
            break;
        }
    }
    if max_abs(&r) <= tol { Fit::Converged(x) } else { Fit::Failed }
}

/// Solves symmetric positive-definite `a y = b` (`n × n`, row-major) in place via skyline
/// `L D Lᵀ` factorization; returns `false` when singular or non-SPD.
///
/// `first_nz[i]` is the first nonzero column `<= i` in row `i` of `a`; by the Cholesky envelope
/// theorem, `L[i, j] == 0` for all `j < first_nz[i]`.
fn solve_spd_ldl(a: &mut [f64], d: &mut [f64], first_nz: &[usize], b: &[f64], y: &mut [f64], n: usize) -> bool {
    let scale = (0..n).map(|i| a[i * n + i].abs()).fold(0.0f64, f64::max).max(1e-300);
    // Keep strictly below LM's minimum damping floor (`mu >= 1e-15`) so rank-deficient systems do
    // not waste an extra factorization step when `dj == mu * diag_max` and `scale == (1 + mu) * diag_max`.
    let pivot_min = scale * 0.5e-15;
    for i in 0..n {
        let row_i = i * n;
        let fi = first_nz[i];
        let mut dj = a[row_i + i];
        for j in fi..i {
            let row_j = j * n;
            let k0 = fi.max(first_nz[j]);
            let mut s = a[row_i + j];
            for k in k0..j {
                s -= a[row_i + k] * a[row_j + k] * d[k];
            }
            let lij = s / d[j];
            a[row_i + j] = lij;
            dj -= lij * s;
        }
        if !dj.is_finite() || dj <= pivot_min {
            return false;
        }
        d[i] = dj;
    }
    // Forward substitution: L z = b
    for i in 0..n {
        let row_i = i * n;
        let mut s = b[i];
        for j in first_nz[i]..i {
            s -= a[row_i + j] * y[j];
        }
        y[i] = s;
    }
    // Diagonal scaling: y = D⁻¹ z
    for i in 0..n {
        y[i] /= d[i];
    }
    // Back substitution: Lᵀ x = y (row-major scatter over the skyline)
    for i in (0..n).rev() {
        let yi = y[i];
        if yi != 0.0 {
            let row_i = i * n;
            for j in first_nz[i]..i {
                y[j] -= a[row_i + j] * yi;
            }
        }
    }
    y.iter().all(|v| v.is_finite())
}

/// Rank of the Jacobian over the `free` coordinates, and an orthonormal basis of its null space
/// (vectors over `free`, in its order): the motions the constraints still allow. Rows are scaled
/// to unit length first; a pivot below `rel` times the first one counts as zero.
pub(crate) fn null_space(rows: &[Vec<(usize, f64)>], free: &[usize], rel: f64) -> (usize, Vec<Vec<f64>>) {
    let nf = free.len();
    let nrows = rows.len();
    let n = rows.iter().flatten().map(|e| e.0 + 1).chain(free.iter().map(|c| c + 1)).max().unwrap_or(0);
    let col_map = columns(free, n);
    // Flat column-major storage for QR of Jᵀ: column `i` is `cols[i * nf..(i + 1) * nf]`.
    let mut cols = vec![0.0; nrows * nf];
    for (i, row) in rows.iter().enumerate() {
        let dst = &mut cols[i * nf..(i + 1) * nf];
        for &(c, d) in row {
            if let Some(Some(k)) = col_map.get(c) {
                dst[*k] += d;
            }
        }
        let len = norm2(dst).sqrt();
        if len > 0.0 {
            for v in dst.iter_mut() {
                *v /= len;
            }
        }
    }
    let max_rank = nf.min(nrows);
    let mut reflectors = Vec::with_capacity(max_rank * nf);
    let mut reflector_vv = Vec::with_capacity(max_rank);
    let mut first = None;
    for k in 0..max_rank {
        // Pivot: the column with the largest remaining norm, the lowest index on ties.
        let Some((best, norm)) =
            (k..nrows).map(|j| (j, norm2(&cols[j * nf + k..(j + 1) * nf]).sqrt())).max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
        else {
            break;
        };
        if norm <= first.unwrap_or(0.0) * rel || norm == 0.0 {
            break;
        }
        first.get_or_insert(norm);
        if best != k {
            for r in 0..nf {
                cols.swap(k * nf + r, best * nf + r);
            }
        }
        let v_start = reflectors.len();
        reflectors.resize(v_start + nf, 0.0);
        reflectors[v_start + k..v_start + nf].copy_from_slice(&cols[k * nf + k..(k + 1) * nf]);
        reflectors[v_start + k] -= if reflectors[v_start + k] >= 0.0 { -norm } else { norm };
        let vv = norm2(&reflectors[v_start + k..v_start + nf]);
        if vv == 0.0 {
            reflectors.truncate(v_start);
            break;
        }
        let v = &reflectors[v_start..v_start + nf];
        for j in k..nrows {
            reflect_from(v, vv, &mut cols[j * nf..(j + 1) * nf], k);
        }
        reflector_vv.push(vv);
    }
    let rank = reflector_vv.len();
    // The last `nf − rank` columns of Q = H₀ H₁ … span the null space.
    let basis = (rank..nf)
        .map(|j| {
            let mut e = vec![0.0; nf];
            e[j] = 1.0;
            for r in (0..rank).rev() {
                let v = &reflectors[r * nf..(r + 1) * nf];
                reflect_from(v, reflector_vv[r], &mut e, r);
            }
            e
        })
        .collect();
    (rank, basis)
}

fn reflect_from(v: &[f64], vv: f64, c: &mut [f64], k: usize) {
    let f = 2.0 * v[k..].iter().zip(&c[k..]).map(|(a, b)| a * b).sum::<f64>() / vv;
    if f != 0.0 {
        for (ci, vi) in c[k..].iter_mut().zip(&v[k..]) {
            *ci -= f * vi;
        }
    }
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn minimum_norm_step() {
        // x + y = 2 from (0, 0): the least motion is to (1, 1).
        let f = |x: &[f64], j: Option<&mut Vec<Vec<(usize, f64)>>>, r: &mut Vec<f64>| {
            r.clear();
            r.push(x[0] + x[1] - 2.0);
            if let Some(j) = j {
                j.clear();
                j.push(vec![(0, 1.0), (1, 1.0)]);
            }
        };
        let Fit::Converged(x) = solve(&f, &[0.0, 0.0], &[0, 1], 1e-12, MAX_ITER) else { panic!("did not converge") };
        assert!((x[0] - 1.0).abs() < 1e-12 && (x[1] - 1.0).abs() < 1e-12);
        let Fit::Converged(x) = solve(&f, &[0.0, 0.0], &[1], 1e-12, MAX_ITER) else { panic!("did not converge") };
        assert_eq!(x[0], 0.0);
    }

    #[test]
    fn rank_and_null_space() {
        // x0 + x1 fixed, x2 free.
        let (rank, null) = null_space(&[vec![(0, 1.0), (1, 1.0)]], &[0, 1, 2], 1e-10);
        assert_eq!((rank, null.len()), (1, 2));
        assert!(null.iter().all(|v| (v[0] + v[1]).abs() < 1e-12));
        let (rank, _) = null_space(&[vec![(0, 1.0)], vec![(0, 2.0)]], &[0], 1e-10);
        assert_eq!(rank, 1);
    }
}
