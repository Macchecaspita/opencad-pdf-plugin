// SPDX-License-Identifier: GPL-3.0-only
//! Constrained nonlinear least-squares metric geometric rectifier & scale
//! calibrator (port of `raster2dxf/backend/solver.py`):
//! - 1D RANSAC consensus scale voting in log-space
//! - Independent X/Y anisotropic calibration for stretched scans
//! - Double-wall-safe Union-Find endpoint welding
//! - Sparse Levenberg-Marquardt solver with Jacobi-Preconditioned Conjugate
//!   Gradient (PCG) enforcing ink fidelity, shape preservation, orthogonality,
//!   quoted segment lengths, and wall-to-wall dimension chains
//! - Exact MURI wall corner (`spigolo`) anchoring for HAWKE linear dimensions

use std::collections::{HashMap, HashSet};

use crate::raster2dxf::ocr_text::{infer_drawing_unit, mixed_units, to_meters, ParsedDimension};
use crate::raster2dxf::{
    angle_diff_deg, DimensionConstraint, DimensionReport, ResolvedUnit, SolveConfig, SolveResult,
    SolvedCircle, SolvedDimension, SolvedSegment, UnitMode, VectorCircle, VectorSegment,
};

fn median_f64(mut vals: Vec<f64>) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(f64::total_cmp);
    let m = vals.len() / 2;
    if vals.len() % 2 == 1 {
        vals[m]
    } else {
        (vals[m - 1] + vals[m]) * 0.5
    }
}

fn point_to_segment_projection(px: f64, py: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> (f64, f64, f64) {
    let (dx, dy) = (x2 - x1, y2 - y1);
    let len = dx.hypot(dy);
    if len < 1e-6 {
        return ((px - x1).hypot(py - y1), 0.5, 0.0);
    }
    let (ux, uy) = (dx / len, dy / len);
    let proj = (px - x1) * ux + (py - y1) * uy;
    let t_norm = proj / len;
    let perp = ((px - x1) * (-uy) + (py - y1) * ux).abs();
    (perp, t_norm, len)
}

/// Automatically associate OCR/PDF dimension texts with matching vector
/// segments using geometric proximity, orientation alignment, and RANSAC-style
/// scale consensus.
pub fn link_dimensions_to_segments(
    dimensions: &[DimensionConstraint],
    segments: &[VectorSegment],
    preserve_manual: bool,
    prior_scale_m_per_px: Option<f64>,
) -> Vec<DimensionConstraint> {
    let enabled_segs: Vec<&VectorSegment> = segments
        .iter()
        .filter(|s| s.enabled && s.length_px >= 6.0)
        .collect();
    if dimensions.is_empty() || enabled_segs.is_empty() {
        return dimensions.to_vec();
    }

    let mut candidates_per_dim: HashMap<String, Vec<(&VectorSegment, f64, f64)>> = HashMap::new();
    let mut all_candidate_scales: Vec<(f64, f64)> = Vec::new();
    if let Some(ps) = prior_scale_m_per_px {
        if ps > 0.0 {
            all_candidate_scales.push((ps, 8.0));
        }
    }

    for d in dimensions {
        if !d.enabled || d.value_meters <= 0.0 {
            continue;
        }
        if d.is_chain_dim {
            if let (Some(p1), Some(p2)) = (d.p1, d.p2) {
                let dist = (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
                if dist > 6.0 {
                    let w = if d.unit_explicit { 6.0 } else { 3.5 };
                    all_candidate_scales.push((d.value_meters / dist, w));
                }
            }
            continue;
        }
        if preserve_manual && (d.segment_id.is_some() || (d.p1.is_some() && d.p2.is_some())) {
            if let Some(ref sid) = d.segment_id {
                if let Some(s) = enabled_segs.iter().find(|s| &s.id == sid) {
                    all_candidate_scales.push((d.value_meters / s.length_px, 4.0));
                }
            } else if let (Some(p1), Some(p2)) = (d.p1, d.p2) {
                let dist = (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
                if dist > 2.0 {
                    all_candidate_scales.push((d.value_meters / dist, 4.0));
                }
            }
            continue;
        }

        let mut cands: Vec<(&VectorSegment, f64, f64)> = Vec::new();
        for &s in &enabled_segs {
            let ang_diff = angle_diff_deg(d.orientation_deg, s.angle_deg);
            if ang_diff > 20.0 {
                continue;
            }
            let (perp, t_norm, seg_len) = point_to_segment_projection(d.cx, d.cy, s.x1, s.y1, s.x2, s.y2);
            if !(-0.20..=1.20).contains(&t_norm) {
                continue;
            }
            let max_perp = (seg_len * 0.55).min(280.0).max(95.0);
            if perp > max_perp {
                continue;
            }
            let center_pen = (t_norm - 0.5).abs() * 1.4;
            let perp_pen = perp / seg_len.max(40.0);
            let ang_pen = ang_diff / 45.0;
            let geom_cost = perp_pen * 2.2 + center_pen + ang_pen;
            let scale_est = d.value_meters / seg_len;
            cands.push((s, geom_cost, scale_est));
        }
        cands.sort_by(|a, b| a.1.total_cmp(&b.1));
        cands.truncate(6);
        let explicit_boost = if d.unit_explicit { 3.0 } else { 1.0 };
        for (rank_idx, &(_, cost, sc)) in cands.iter().take(3).enumerate() {
            let w = explicit_boost / (1.0 + rank_idx as f64 * 0.6 + cost);
            all_candidate_scales.push((sc, w));
        }
        candidates_per_dim.insert(d.id.clone(), cands);
    }

    // 1D RANSAC consensus scale
    let mut consensus_scale: Option<f64> = None;
    if !all_candidate_scales.is_empty() {
        let mut best_score = -1.0f64;
        let mut best_inliers: Vec<f64> = Vec::new();
        for &(cand_sc, _) in &all_candidate_scales {
            if cand_sc <= 0.0 {
                continue;
            }
            let mut score = 0.0;
            let mut inliers = Vec::new();
            for &(sc, w) in &all_candidate_scales {
                let ratio = sc / cand_sc;
                if (0.86..=1.16).contains(&ratio) {
                    score += w;
                    inliers.push(sc);
                }
            }
            if score > best_score {
                best_score = score;
                best_inliers = inliers;
            }
        }
        if !best_inliers.is_empty() {
            consensus_scale = Some(median_f64(best_inliers));
        }
    }

    let mut used_seg_ids: HashSet<String> = dimensions
        .iter()
        .filter_map(|d| d.segment_id.clone())
        .collect();
    let mut updated = Vec::with_capacity(dimensions.len());

    for d in dimensions {
        let mut dc = d.clone();
        if !dc.enabled {
            updated.push(dc);
            continue;
        }
        if dc.is_chain_dim {
            if let (Some(p1), Some(p2)) = (dc.p1, dc.p2) {
                let dist = (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
                if dist > 6.0 {
                    let sc = dc.value_meters / dist;
                    dc.inferred_scale_m_per_px = Some((sc * 1e8).round() / 1e8);
                    dc.is_outlier = consensus_scale
                        .is_some_and(|cs| cs > 0.0 && !(0.74..=1.35).contains(&(sc / cs)));
                }
            }
            updated.push(dc);
            continue;
        }
        if preserve_manual && (dc.segment_id.is_some() || (dc.p1.is_some() && dc.p2.is_some())) {
            if let Some(ref sid) = dc.segment_id {
                if let Some(s) = enabled_segs.iter().find(|s| &s.id == sid) {
                    dc.inferred_scale_m_per_px = Some(((dc.value_meters / s.length_px) * 1e8).round() / 1e8);
                }
            }
            updated.push(dc);
            continue;
        }

        let Some(cands) = candidates_per_dim.get(&dc.id) else {
            dc.segment_id = None;
            dc.is_outlier = false;
            updated.push(dc);
            continue;
        };
        if cands.is_empty() {
            dc.segment_id = None;
            dc.is_outlier = false;
            updated.push(dc);
            continue;
        }

        let mut best_choice: Option<(&VectorSegment, f64)> = None;
        let mut best_total = f64::INFINITY;
        for &(seg, geom_cost, sc) in cands {
            let scale_pen = consensus_scale
                .filter(|&cs| cs > 0.0)
                .map_or(0.0, |cs| (sc.max(1e-9) / cs).ln().abs() * 8.0);
            let dup_pen = if used_seg_ids.contains(&seg.id) { 0.6 } else { 0.0 };
            let total = geom_cost + scale_pen + dup_pen;
            if total < best_total {
                best_total = total;
                best_choice = Some((seg, sc));
            }
        }
        if let Some((seg, sc)) = best_choice {
            dc.segment_id = Some(seg.id.clone());
            dc.inferred_scale_m_per_px = Some((sc * 1e8).round() / 1e8);
            dc.is_outlier = consensus_scale
                .is_some_and(|cs| cs > 0.0 && !(0.72..=1.38).contains(&(sc / cs)));
            if !dc.is_outlier {
                used_seg_ids.insert(seg.id.clone());
            }
        }
        updated.push(dc);
    }

    updated
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self { parent: (0..n).collect() }
    }
    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }
    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

fn segments_are_parallel_offset(s1: &VectorSegment, s2: &VectorSegment, min_offset_px: f64) -> bool {
    if angle_diff_deg(s1.angle_deg, s2.angle_deg) > 14.0 {
        return false;
    }
    let (dx, dy) = (s1.x2 - s1.x1, s1.y2 - s1.y1);
    let len = dx.hypot(dy);
    if len < 1e-6 {
        return false;
    }
    let (nx, ny) = (-dy / len, dx / len);
    let d1 = ((s2.x1 - s1.x1) * nx + (s2.y1 - s1.y1) * ny).abs();
    let d2 = ((s2.x2 - s1.x1) * nx + (s2.y2 - s1.y1) * ny).abs();
    d1.max(d2) >= min_offset_px
}

/// Double-wall-safe endpoint welding into topological vertices.
fn weld_endpoints(segments: &[&VectorSegment], snap_px: f64) -> (Vec<[f64; 2]>, Vec<(usize, usize)>) {
    let n = segments.len() * 2;
    if n == 0 {
        return (Vec::new(), Vec::new());
    }
    let mut raw_pts = Vec::with_capacity(n);
    let mut root_segs: HashMap<usize, HashSet<usize>> = HashMap::with_capacity(n);
    for (sidx, s) in segments.iter().enumerate() {
        raw_pts.push([s.x1, s.y1]);
        root_segs.insert(2 * sidx, HashSet::from([sidx]));
        raw_pts.push([s.x2, s.y2]);
        root_segs.insert(2 * sidx + 1, HashSet::from([sidx]));
    }

    let mut uf = UnionFind::new(n);

    if snap_px > 0.0 && n > 1 {
        let cell = snap_px.max(1.0);
        let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        let mut candidate_pairs: Vec<(f64, usize, usize)> = Vec::new();

        for (idx, &[x, y]) in raw_pts.iter().enumerate() {
            let gx = (x / cell).floor() as i64;
            let gy = (y / cell).floor() as i64;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if let Some(bucket) = grid.get(&(gx + dx, gy + dy)) {
                        for &other in bucket {
                            let dist = (x - raw_pts[other][0]).hypot(y - raw_pts[other][1]);
                            if dist <= snap_px {
                                candidate_pairs.push((dist, idx, other));
                            }
                        }
                    }
                }
            }
            grid.entry((gx, gy)).or_default().push(idx);
        }

        candidate_pairs.sort_by(|a, b| a.0.total_cmp(&b.0));

        for (_, a, b) in candidate_pairs {
            let ra = uf.find(a);
            let rb = uf.find(b);
            if ra == rb {
                continue;
            }
            let can = {
                let sa = &root_segs[&ra];
                let sb = &root_segs[&rb];
                let disjoint = sa.is_disjoint(sb);
                let mut ok = disjoint;
                if ok {
                    'chk: for &i in sa {
                        for &j in sb {
                            // A thin line of the sheet does not bend a wall traced by its weight.
                            let (a, b) = (segments[i], segments[j]);
                            let stray = |s: &VectorSegment, o: &VectorSegment| s.layer == crate::raster2dxf::sheet::LAYER && o.source == "weight";
                            if stray(a, b) || stray(b, a) || segments_are_parallel_offset(a, b, 2.2) {
                                ok = false;
                                break 'chk;
                            }
                        }
                    }
                }
                ok
            };
            if can {
                uf.union(ra, rb);
                let nr = uf.find(ra);
                let mut merged = root_segs.get(&ra).cloned().unwrap_or_default();
                if let Some(other) = root_segs.get(&rb) {
                    merged.extend(other.iter().copied());
                }
                root_segs.insert(nr, merged);
            }
        }
    }

    let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
    for idx in 0..n {
        clusters.entry(uf.find(idx)).or_default().push(idx);
    }

    let mut sorted_roots: Vec<usize> = clusters.keys().copied().collect();
    sorted_roots.sort_unstable();
    let mut root_to_vid = HashMap::with_capacity(sorted_roots.len());
    let mut vertices = Vec::with_capacity(sorted_roots.len());
    for (vid, root) in sorted_roots.into_iter().enumerate() {
        root_to_vid.insert(root, vid);
        let members = &clusters[&root];
        // Orthogonal-exact vertex welding:
        // If a cluster contains horizontal segments, pin Y from their length-weighted mean Y;
        // if it contains vertical segments, pin X from their length-weighted mean X!
        // This prevents short T-junction stubs or window jambs from dragging long walls off-axis!
        let (mut wx_v, mut sum_x_v) = (0.0, 0.0);
        let (mut wy_h, mut sum_y_h) = (0.0, 0.0);
        let (mut w_all, mut sum_x_all, mut sum_y_all) = (0.0, 0.0, 0.0);
        for &idx in members {
            let s = segments[idx / 2];
            let w = s.length_px.max(1.0);
            let [px, py] = raw_pts[idx];
            w_all += w;
            sum_x_all += px * w;
            sum_y_all += py * w;
            let is_h = s.angle_deg <= 2.0 || s.angle_deg >= 178.0;
            let is_v = (s.angle_deg - 90.0).abs() <= 2.0;
            if is_h {
                wy_h += w;
                sum_y_h += py * w;
            }
            if is_v {
                wx_v += w;
                sum_x_v += px * w;
            }
        }
        let vx = if wx_v > 0.0 { sum_x_v / wx_v } else { sum_x_all / w_all.max(1e-9) };
        let vy = if wy_h > 0.0 { sum_y_h / wy_h } else { sum_y_all / w_all.max(1e-9) };
        vertices.push([vx, vy]);
    }

    let edges: Vec<(usize, usize)> = (0..segments.len())
        .map(|i| {
            let va = root_to_vid[&uf.find(2 * i)];
            let vb = root_to_vid[&uf.find(2 * i + 1)];
            (va, vb)
        })
        .collect();

    (vertices, edges)
}

fn reapply_units(
    dimensions: &[DimensionConstraint],
    config: &SolveConfig,
) -> (Vec<DimensionConstraint>, ResolvedUnit, String) {
    let parsed_like: Vec<ParsedDimension> = dimensions
        .iter()
        .filter(|d| d.enabled)
        .map(|d| ParsedDimension {
            raw_value: d.raw_value,
            explicit_unit: d.unit_explicit.then_some(d.unit),
            unit_explicit: d.unit_explicit,
            has_decimal: (d.raw_value - d.raw_value.round()).abs() > 1e-6
                || d.raw_text.contains('.')
                || d.raw_text.contains(','),
            is_diameter: d.is_diameter,
            is_radius: d.is_radius,
        })
        .collect();
    let (inferred_unit, reason) = infer_drawing_unit(&parsed_like, config.unit_mode);
    let mixed = mixed_units(
        dimensions.iter().filter(|d| d.enabled).map(|d| (d.raw_text.as_str(), d.raw_value, d.unit_explicit)),
        config.unit_mode,
    );
    let reason = if mixed { "Quote miste: con due decimali in metri, intere in centimetri".to_string() } else { reason };

    let out = dimensions
        .iter()
        .map(|d| {
            let mut dc = d.clone();
            if !dc.unit_explicit {
                dc.unit = match config.unit_mode {
                    UnitMode::Meters => ResolvedUnit::Meters,
                    UnitMode::Centimeters => ResolvedUnit::Centimeters,
                    UnitMode::Millimeters => ResolvedUnit::Millimeters,
                    // Decided when the number was read, with all the others at hand.
                    UnitMode::Auto => dc.unit,
                };
            }
            dc.value_meters = (to_meters(dc.raw_value, dc.unit) * 1e6).round() / 1e6;
            dc
        })
        .collect();

    (out, inferred_unit, reason)
}

// ── Matrix-free Sparse Levenberg-Marquardt + Jacobi PCG ─────────────────────

struct LmProblem<'a> {
    x0: &'a [f64],
    valid_edges: &'a [(usize, usize, usize, f64, f64, bool)], // (eidx, va, vb, dx0, dy0, constrained)
    horiz_edges: &'a [(usize, usize)],
    vert_edges: &'a [(usize, usize)],
    dim_constraints: &'a [(usize, usize, f64, f64)], // (va, vb, target_m, weight)
    wall_constraints: &'a [(usize, usize, usize, usize, usize, f64, f64, f64)], // (va1, vb1, va2, vb2, axis, sign, target_m, weight)
}

const W_ANCHOR: f64 = 0.28;
const W_SHAPE_FREE: f64 = 1.2;
const W_SHAPE_CONSTRAINED: f64 = 0.05;
const W_ORTHO: f64 = 22.0;

impl<'a> LmProblem<'a> {
    fn cost(&self, x: &[f64]) -> f64 {
        let mut sum = 0.0;
        for i in 0..x.len() {
            let r = W_ANCHOR * (x[i] - self.x0[i]);
            sum += r * r;
        }
        for &(_, va, vb, dx0, dy0, constrained) in self.valid_edges {
            let w = if constrained { W_SHAPE_CONSTRAINED } else { W_SHAPE_FREE };
            let rx = w * ((x[2 * vb] - x[2 * va]) - dx0);
            let ry = w * ((x[2 * vb + 1] - x[2 * va + 1]) - dy0);
            sum += rx * rx + ry * ry;
        }
        for &(va, vb) in self.horiz_edges {
            let r = W_ORTHO * (x[2 * vb + 1] - x[2 * va + 1]);
            sum += r * r;
        }
        for &(va, vb) in self.vert_edges {
            let r = W_ORTHO * (x[2 * vb] - x[2 * va]);
            sum += r * r;
        }
        for &(va, vb, target_m, w_d) in self.dim_constraints {
            let len = (x[2 * vb] - x[2 * va]).hypot(x[2 * vb + 1] - x[2 * va + 1]);
            let r = w_d * (len - target_m);
            sum += r * r;
        }
        for &(va1, vb1, va2, vb2, axis, sign, target_m, w_w) in self.wall_constraints {
            let c1 = 0.5 * (x[2 * va1 + axis] + x[2 * vb1 + axis]);
            let c2 = 0.5 * (x[2 * va2 + axis] + x[2 * vb2 + axis]);
            let r = w_w * (sign * (c2 - c1) - target_m);
            sum += r * r;
        }
        0.5 * sum
    }

    /// Compute gradient `g = J^T r`, diagonal `diag(J^T J)`, and linearized
    /// unit vectors for nonlinear distance constraints at current `x`.
    fn linearize(&self, x: &[f64]) -> (Vec<f64>, Vec<f64>, Vec<(usize, usize, f64, f64, f64)>) {
        let n = x.len();
        let mut g = vec![0.0; n];
        let mut diag = vec![W_ANCHOR * W_ANCHOR; n];

        for i in 0..n {
            g[i] += W_ANCHOR * W_ANCHOR * (x[i] - self.x0[i]);
        }
        for &(_, va, vb, dx0, dy0, constrained) in self.valid_edges {
            let w = if constrained { W_SHAPE_CONSTRAINED } else { W_SHAPE_FREE };
            let w2 = w * w;
            let rx = (x[2 * vb] - x[2 * va]) - dx0;
            let ry = (x[2 * vb + 1] - x[2 * va + 1]) - dy0;
            g[2 * vb] += w2 * rx;
            g[2 * va] -= w2 * rx;
            g[2 * vb + 1] += w2 * ry;
            g[2 * va + 1] -= w2 * ry;
            diag[2 * vb] += w2;
            diag[2 * va] += w2;
            diag[2 * vb + 1] += w2;
            diag[2 * va + 1] += w2;
        }
        let wo2 = W_ORTHO * W_ORTHO;
        for &(va, vb) in self.horiz_edges {
            let r = x[2 * vb + 1] - x[2 * va + 1];
            g[2 * vb + 1] += wo2 * r;
            g[2 * va + 1] -= wo2 * r;
            diag[2 * vb + 1] += wo2;
            diag[2 * va + 1] += wo2;
        }
        for &(va, vb) in self.vert_edges {
            let r = x[2 * vb] - x[2 * va];
            g[2 * vb] += wo2 * r;
            g[2 * va] -= wo2 * r;
            diag[2 * vb] += wo2;
            diag[2 * va] += wo2;
        }

        let mut dim_lin = Vec::with_capacity(self.dim_constraints.len());
        for &(va, vb, target_m, w_d) in self.dim_constraints {
            let dx = x[2 * vb] - x[2 * va];
            let dy = x[2 * vb + 1] - x[2 * va + 1];
            let len = dx.hypot(dy).max(1e-9);
            let ux = dx / len;
            let uy = dy / len;
            let r = w_d * (len - target_m);
            let wx = w_d * ux;
            let wy = w_d * uy;
            g[2 * vb] += wx * r;
            g[2 * va] -= wx * r;
            g[2 * vb + 1] += wy * r;
            g[2 * va + 1] -= wy * r;
            diag[2 * vb] += wx * wx;
            diag[2 * va] += wx * wx;
            diag[2 * vb + 1] += wy * wy;
            diag[2 * va + 1] += wy * wy;
            dim_lin.push((va, vb, wx, wy, w_d));
        }

        for &(va1, vb1, va2, vb2, axis, sign, target_m, w_w) in self.wall_constraints {
            let c1 = 0.5 * (x[2 * va1 + axis] + x[2 * vb1 + axis]);
            let c2 = 0.5 * (x[2 * va2 + axis] + x[2 * vb2 + axis]);
            let r = w_w * (sign * (c2 - c1) - target_m);
            let coeff = 0.5 * w_w * sign;
            g[2 * va2 + axis] += coeff * r;
            g[2 * vb2 + axis] += coeff * r;
            g[2 * va1 + axis] -= coeff * r;
            g[2 * vb1 + axis] -= coeff * r;
            let c2_sq = coeff * coeff;
            diag[2 * va2 + axis] += c2_sq;
            diag[2 * vb2 + axis] += c2_sq;
            diag[2 * va1 + axis] += c2_sq;
            diag[2 * vb1 + axis] += c2_sq;
        }

        (g, diag, dim_lin)
    }

    /// Matrix-free product `out = (J^T J + lambda * diag) v`.
    fn apply_normal(
        &self,
        v: &[f64],
        out: &mut [f64],
        diag: &[f64],
        dim_lin: &[(usize, usize, f64, f64, f64)],
        lambda: f64,
    ) {
        let n = v.len();
        let wa2 = W_ANCHOR * W_ANCHOR;
        for i in 0..n {
            out[i] = (wa2 + lambda * diag[i].max(1e-6)) * v[i];
        }
        for &(_, va, vb, _, _, constrained) in self.valid_edges {
            let w = if constrained { W_SHAPE_CONSTRAINED } else { W_SHAPE_FREE };
            let w2 = w * w;
            let jx = v[2 * vb] - v[2 * va];
            let jy = v[2 * vb + 1] - v[2 * va + 1];
            out[2 * vb] += w2 * jx;
            out[2 * va] -= w2 * jx;
            out[2 * vb + 1] += w2 * jy;
            out[2 * va + 1] -= w2 * jy;
        }
        let wo2 = W_ORTHO * W_ORTHO;
        for &(va, vb) in self.horiz_edges {
            let j = v[2 * vb + 1] - v[2 * va + 1];
            out[2 * vb + 1] += wo2 * j;
            out[2 * va + 1] -= wo2 * j;
        }
        for &(va, vb) in self.vert_edges {
            let j = v[2 * vb] - v[2 * va];
            out[2 * vb] += wo2 * j;
            out[2 * va] -= wo2 * j;
        }
        for &(va, vb, wx, wy, _) in dim_lin {
            let j = wx * (v[2 * vb] - v[2 * va]) + wy * (v[2 * vb + 1] - v[2 * va + 1]);
            out[2 * vb] += wx * j;
            out[2 * va] -= wx * j;
            out[2 * vb + 1] += wy * j;
            out[2 * va + 1] -= wy * j;
        }
        for &(va1, vb1, va2, vb2, axis, sign, _, w_w) in self.wall_constraints {
            let coeff = 0.5 * w_w * sign;
            let j = coeff * (v[2 * va2 + axis] + v[2 * vb2 + axis] - v[2 * va1 + axis] - v[2 * vb1 + axis]);
            out[2 * va2 + axis] += coeff * j;
            out[2 * vb2 + axis] += coeff * j;
            out[2 * va1 + axis] -= coeff * j;
            out[2 * vb1 + axis] -= coeff * j;
        }
    }

    fn solve_pcg(
        &self,
        rhs: &[f64],
        diag: &[f64],
        dim_lin: &[(usize, usize, f64, f64, f64)],
        lambda: f64,
        max_iters: usize,
    ) -> Vec<f64> {
        let n = rhs.len();
        let mut x = vec![0.0; n];
        let mut r = rhs.to_vec();
        let inv_m: Vec<f64> = diag
            .iter()
            .map(|&d| 1.0 / ((1.0 + lambda) * d.max(1e-6)))
            .collect();
        let mut z: Vec<f64> = (0..n).map(|i| inv_m[i] * r[i]).collect();
        let mut p = z.clone();
        let mut ap = vec![0.0; n];

        let mut rz: f64 = r.iter().zip(&z).map(|(a, b)| a * b).sum();
        let rhs_norm = rhs.iter().map(|v| v * v).sum::<f64>().sqrt();
        if rhs_norm < 1e-12 {
            return x;
        }

        for _ in 0..max_iters {
            self.apply_normal(&p, &mut ap, diag, dim_lin, lambda);
            let pap: f64 = p.iter().zip(&ap).map(|(a, b)| a * b).sum();
            if pap <= 1e-18 {
                break;
            }
            let alpha = rz / pap;
            let mut r_norm_sq = 0.0;
            for i in 0..n {
                x[i] += alpha * p[i];
                r[i] -= alpha * ap[i];
                r_norm_sq += r[i] * r[i];
            }
            if r_norm_sq.sqrt() <= 1e-8 * rhs_norm {
                break;
            }
            let mut rz_new = 0.0;
            for i in 0..n {
                z[i] = inv_m[i] * r[i];
                rz_new += r[i] * z[i];
            }
            let beta = rz_new / rz.max(1e-30);
            for i in 0..n {
                p[i] = z[i] + beta * p[i];
            }
            rz = rz_new;
        }
        x
    }

    fn optimize(&self) -> Vec<f64> {
        let n = self.x0.len();
        let mut x = self.x0.to_vec();
        let mut cur_cost = self.cost(&x);
        let mut lambda = 1e-3;
        let pcg_iters = (n / 2).clamp(80, 400);

        for _ in 0..25 {
            let (g, diag, dim_lin) = self.linearize(&x);
            let g_norm = g.iter().map(|v| v * v).sum::<f64>().sqrt();
            if g_norm < 1e-8 {
                break;
            }
            let neg_g: Vec<f64> = g.iter().map(|&v| -v).collect();
            let mut accepted = false;
            for _ in 0..6 {
                let delta = self.solve_pcg(&neg_g, &diag, &dim_lin, lambda, pcg_iters);
                let step_norm = delta.iter().map(|v| v * v).sum::<f64>().sqrt();
                if step_norm < 1e-9 {
                    return x;
                }
                let cand: Vec<f64> = x.iter().zip(&delta).map(|(a, b)| a + b).collect();
                let cand_cost = self.cost(&cand);
                if cand_cost < cur_cost {
                    let rel = (cur_cost - cand_cost) / cur_cost.max(1e-12);
                    x = cand;
                    cur_cost = cand_cost;
                    lambda = (lambda * 0.35).max(1e-7);
                    accepted = true;
                    if rel < 1e-8 {
                        return x;
                    }
                    break;
                } else {
                    lambda = (lambda * 5.0).min(1e4);
                }
            }
            if !accepted {
                break;
            }
        }
        x
    }
}

/// Scale shared by the largest group of samples, and how many they are.
fn agreed_scale(samples: &[f64]) -> (f64, usize) {
    let group = |s: f64| -> Vec<f64> { samples.iter().copied().filter(|v| (v / s - 1.0).abs() <= 0.05).collect() };
    let mut best: Vec<f64> = Vec::new();
    // From the middle outwards: with no majority the middle one wins.
    let mut order = samples.to_vec();
    let mid = median_f64(samples.to_vec());
    order.sort_by(|a, b| (a - mid).abs().total_cmp(&(b - mid).abs()));
    for s in order {
        let g = group(s);
        if g.len() > best.len() {
            best = g;
        }
    }
    let n = best.len();
    (median_f64(best), n)
}

/// Calibrate scale in metres and straighten the lines. The walls are never
/// moved to fit a written dimension, only to fit one the user has set
/// (from `raster2dxf/backend/solver.py::solve_geometry`).
pub fn solve_geometry(
    segments: &[VectorSegment],
    circles: &[VectorCircle],
    dimensions: &[DimensionConstraint],
    image_height_px: usize,
    config: &SolveConfig,
    auto_relink: bool,
) -> (SolveResult, Vec<DimensionConstraint>) {
    let (mut dims_updated, inferred_unit, unit_reason) = reapply_units(dimensions, config);
    let enabled_segs: Vec<&VectorSegment> = segments.iter().filter(|s| s.enabled).collect();
    let enabled_cirs: Vec<&VectorCircle> = circles.iter().filter(|c| c.enabled).collect();
    let seg_by_id: HashMap<&str, &VectorSegment> = enabled_segs.iter().map(|&s| (s.id.as_str(), s)).collect();

    if auto_relink {
        let segs_owned: Vec<VectorSegment> = enabled_segs.iter().map(|&s| s.clone()).collect();
        dims_updated = link_dimensions_to_segments(&dims_updated, &segs_owned, true, None);
    }

    // Step 1: Global / anisotropic X-Y scale calibration
    let mut scale_samples = Vec::new();

    let mut chain_any = Vec::new();

    for d in &mut dims_updated {
        if !d.enabled || d.is_outlier || d.value_meters <= 0.0 {
            continue;
        }
        if let (Some(p1), Some(p2)) = (d.p1, d.p2) {
            let dx = (p2[0] - p1[0]).abs();
            let dy = (p2[1] - p1[1]).abs();
            let dist = dx.hypot(dy);
            if dist > 2.0 {
                let sc = d.value_meters / dist;
                d.inferred_scale_m_per_px = Some((sc * 1e8).round() / 1e8);
                scale_samples.push(sc);
                chain_any.push(sc);
            }
        } else if let Some(ref sid) = d.segment_id {
            if let Some(&s) = seg_by_id.get(sid.as_str()) {
                if s.length_px > 2.0 {
                    let sc = d.value_meters / s.length_px;
                    d.inferred_scale_m_per_px = Some((sc * 1e8).round() / 1e8);
                    scale_samples.push(sc);
                }
            }
        }
    }

    // One scale for the whole drawing, the same along X and Y: the shape stays
    // the one of the scan. Dimensions that disagree with it are left out.
    let (scale, scale_source) = if let Some(ms) = config.manual_scale_m_per_px.filter(|&v| v > 0.0) {
        (ms, "Scala manuale / da scala nominale".to_string())
    } else if !chain_any.is_empty() {
        let (s, n) = agreed_scale(&chain_any);
        (s, format!("Calibrata da {n} catene di quota su {}", chain_any.len()))
    } else if !scale_samples.is_empty() {
        let (s, n) = agreed_scale(&scale_samples);
        (s, format!("Calibrata automaticamente da {n} quote su {}", scale_samples.len()))
    } else {
        (0.01, "Scala provvisoria (100 px = 1 m): usa P2D_CALIBRA o imposta scala".to_string())
    };
    let (scale_x, scale_y) = (scale, scale);

    if enabled_segs.is_empty() && enabled_cirs.is_empty() {
        let reports = dims_updated
            .iter()
            .map(|d| DimensionReport {
                id: d.id.clone(),
                raw_text: d.raw_text.clone(),
                raw_value: d.raw_value,
                unit: d.unit,
                target_meters: d.value_meters,
                actual_meters: None,
                error_mm: None,
                segment_id: d.segment_id.clone(),
                enabled: d.enabled,
                status: if d.enabled { "unlinked" } else { "disabled" }.to_string(),
            })
            .collect();
        return (
            SolveResult {
                scale_m_per_px: (scale * 1e8).round() / 1e8,
                scale_x_m_per_px: scale_x,
                scale_y_m_per_px: scale_y,
                scale_source,
                inferred_unit,
                unit_reason,
                width_m: 0.0,
                height_m: 0.0,
                min_x_m: 0.0,
                min_y_m: 0.0,
                solved_segments: Vec::new(),
                solved_circles: Vec::new(),
                solved_dimensions: Vec::new(),
                dimension_reports: reports,
                max_error_mm: 0.0,
                mean_error_mm: 0.0,
                constrained_count: 0,
            },
            dims_updated,
        );
    }

    // Step 2: Build vertex graph (CAD Y-up in metres)
    let snap_px = if config.rectify_geometry { config.endpoint_snap_px } else { 0.0 };
    let (verts_px, edges) = weld_endpoints(&enabled_segs, snap_px);
    let n_verts = verts_px.len();
    let img_h = image_height_px as f64;

    let mut verts_m_init: Vec<[f64; 2]> = verts_px
        .iter()
        .map(|&[px, py]| [px * scale_x, (img_h - py) * scale_y])
        .collect();

    let seg_idx_by_id: HashMap<&str, usize> = enabled_segs
        .iter()
        .enumerate()
        .map(|(i, &s)| (s.id.as_str(), i))
        .collect();

    let mut constrained_edge_targets: HashMap<usize, f64> = HashMap::new();
    let mut moved_edges: HashSet<usize> = HashSet::new();
    let mut moved_pairs: HashSet<String> = HashSet::new();
    let mut wall_pair_targets: HashMap<String, (usize, usize, usize, usize, usize, f64, f64)> = HashMap::new();

    for d in &mut dims_updated {
        if !d.enabled || d.is_outlier || d.value_meters <= 0.0 {
            continue;
        }
        let is_user_manual = d.text_id.is_none();
        if let (Some(ref w1), Some(ref w2)) = (&d.wall1_id, &d.wall2_id) {
            if w1 != w2 {
                if let (Some(&e1), Some(&e2)) = (seg_idx_by_id.get(w1.as_str()), seg_idx_by_id.get(w2.as_str())) {
                    let (va1, vb1) = edges[e1];
                    let (va2, vb2) = edges[e2];
                    let axis = usize::from((45.0..=135.0).contains(&d.orientation_deg));
                    let c1 = 0.5 * (verts_m_init[va1][axis] + verts_m_init[vb1][axis]);
                    let c2 = 0.5 * (verts_m_init[va2][axis] + verts_m_init[vb2][axis]);
                    let delta0 = c2 - c1;
                    let init_dist = delta0.abs();
                    if init_dist > 1e-3 && (is_user_manual || (init_dist - d.value_meters).abs() / d.value_meters <= 0.15) {
                        let sign = if delta0 >= 0.0 { 1.0 } else { -1.0 };
                        if is_user_manual {
                            moved_pairs.insert(d.id.clone());
                        }
                        wall_pair_targets.insert(d.id.clone(), (va1, vb1, va2, vb2, axis, sign, d.value_meters));
                    } else {
                        d.is_outlier = true;
                    }
                    continue;
                }
            }
        }
        if let Some(ref sid) = d.segment_id {
            if let Some(&eidx) = seg_idx_by_id.get(sid.as_str()) {
                let (va, vb) = edges[eidx];
                let init_len = (verts_m_init[vb][0] - verts_m_init[va][0])
                    .hypot(verts_m_init[vb][1] - verts_m_init[va][1]);
                if is_user_manual || (init_len > 1e-4 && (init_len - d.value_meters).abs() / d.value_meters <= 0.09) {
                    constrained_edge_targets.insert(eidx, d.value_meters);
                    if is_user_manual {
                        moved_edges.insert(eidx);
                    }
                } else {
                    d.is_outlier = true;
                }
            }
        }
    }

    // Step 3: Constrained nonlinear least-squares rectification
    let mut verts_m_solved = verts_m_init.clone();
    if config.rectify_geometry && n_verts >= 2 && !edges.is_empty() {
        let ortho_tol = config.ortho_snap_deg;
        let mut horiz_edges = Vec::new();
        let mut vert_edges = Vec::new();
        let mut valid_edges = Vec::new();

        for (eidx, &(va, vb)) in edges.iter().enumerate() {
            if va == vb {
                continue;
            }
            let dx0 = verts_m_init[vb][0] - verts_m_init[va][0];
            let dy0 = verts_m_init[vb][1] - verts_m_init[va][1];
            if dx0.hypot(dy0) < 1e-6 {
                continue;
            }
            let is_c = moved_edges.contains(&eidx);
            valid_edges.push((eidx, va, vb, dx0, dy0, is_c));
            if ortho_tol > 0.0 {
                let ang = dy0.atan2(dx0).to_degrees().rem_euclid(180.0);
                if ang <= ortho_tol || ang >= 180.0 - ortho_tol {
                    horiz_edges.push((va, vb));
                } else if (ang - 90.0).abs() <= ortho_tol {
                    vert_edges.push((va, vb));
                }
            }
        }

        let dim_constraints: Vec<(usize, usize, f64, f64)> = constrained_edge_targets
            .iter()
            .filter(|(eidx, _)| moved_edges.contains(eidx))
            .filter_map(|(&eidx, &t)| {
                let (va, vb) = edges[eidx];
                (va != vb).then_some((va, vb, t, 120.0))
            })
            .collect();

        let wall_constraints: Vec<(usize, usize, usize, usize, usize, f64, f64, f64)> = wall_pair_targets
            .iter()
            .filter(|(id, _)| moved_pairs.contains(*id))
            .map(|(_, &(va1, vb1, va2, vb2, axis, sign, t))| (va1, vb1, va2, vb2, axis, sign, t, 160.0))
            .collect();

        if !valid_edges.is_empty()
            && (!horiz_edges.is_empty()
                || !vert_edges.is_empty()
                || !dim_constraints.is_empty()
                || !wall_constraints.is_empty())
        {
            let mut x0 = Vec::with_capacity(2 * n_verts);
            for &[x, y] in &verts_m_init {
                x0.push(x);
                x0.push(y);
            }
            let prob = LmProblem {
                x0: &x0,
                valid_edges: &valid_edges,
                horiz_edges: &horiz_edges,
                vert_edges: &vert_edges,
                dim_constraints: &dim_constraints,
                wall_constraints: &wall_constraints,
            };
            let sol = prob.optimize();
            for i in 0..n_verts {
                verts_m_solved[i] = [sol[2 * i], sol[2 * i + 1]];
            }
        }
    }
    let _ = &mut verts_m_init;

    // Step 4: Shift CAD coordinates so bottom-left sits at (0, 0) m
    let (mut min_x_m, mut max_x_m, mut min_y_m, mut max_y_m) =
        (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for &[x, y] in &verts_m_solved {
        min_x_m = min_x_m.min(x);
        max_x_m = max_x_m.max(x);
        min_y_m = min_y_m.min(y);
        max_y_m = max_y_m.max(y);
    }
    for c in &enabled_cirs {
        let cx_m = c.cx * scale;
        let cy_m = (img_h - c.cy) * scale;
        let r_m = c.r * scale;
        min_x_m = min_x_m.min(cx_m - r_m);
        max_x_m = max_x_m.max(cx_m + r_m);
        min_y_m = min_y_m.min(cy_m - r_m);
        max_y_m = max_y_m.max(cy_m + r_m);
    }
    if min_x_m > max_x_m {
        min_x_m = 0.0;
        max_x_m = 0.0;
        min_y_m = 0.0;
        max_y_m = 0.0;
    }

    let mut solved_segments = Vec::with_capacity(enabled_segs.len());
    let mut seg_actual_m: HashMap<String, f64> = HashMap::with_capacity(enabled_segs.len());

    for (eidx, &s) in enabled_segs.iter().enumerate() {
        let (va, vb) = edges[eidx];
        let [x1_raw, y1_raw] = verts_m_solved[va];
        let [x2_raw, y2_raw] = verts_m_solved[vb];
        let (x1_m, y1_m) = (x1_raw - min_x_m, y1_raw - min_y_m);
        let (x2_m, y2_m) = (x2_raw - min_x_m, y2_raw - min_y_m);
        let len_m = (x2_m - x1_m).hypot(y2_m - y1_m);
        seg_actual_m.insert(s.id.clone(), len_m);

        let target_m = constrained_edge_targets.get(&eidx).copied();
        let err_mm = target_m.map(|t| (((len_m - t).abs() * 1000.0) * 100.0).round() / 100.0);
        solved_segments.push(SolvedSegment {
            id: s.id.clone(),
            x1_m: (x1_m * 1e6).round() / 1e6,
            y1_m: (y1_m * 1e6).round() / 1e6,
            x2_m: (x2_m * 1e6).round() / 1e6,
            y2_m: (y2_m * 1e6).round() / 1e6,
            x1_px: ((x1_raw / scale_x) * 100.0).round() / 100.0,
            y1_px: ((img_h - y1_raw / scale_y) * 100.0).round() / 100.0,
            x2_px: ((x2_raw / scale_x) * 100.0).round() / 100.0,
            y2_px: ((img_h - y2_raw / scale_y) * 100.0).round() / 100.0,
            length_m: (len_m * 1e5).round() / 1e5,
            target_length_m: target_m.map(|t| (t * 1e5).round() / 1e5),
            error_mm: err_mm,
            constrained: target_m.is_some(),
            layer: s.layer.clone(),
        });
    }

    let solved_circles: Vec<SolvedCircle> = enabled_cirs
        .iter()
        .map(|&c| SolvedCircle {
            id: c.id.clone(),
            cx_m: ((c.cx * scale - min_x_m) * 1e6).round() / 1e6,
            cy_m: (((img_h - c.cy) * scale - min_y_m) * 1e6).round() / 1e6,
            r_m: ((c.r * scale) * 1e6).round() / 1e6,
            layer: c.layer.clone(),
        })
        .collect();

    // Step 5: Exact MURI wall corner (spigolo) anchoring for HAWKE linear dimensions
    let verts_m_shifted: Vec<[f64; 2]> = verts_m_solved
        .iter()
        .map(|&[x, y]| [x - min_x_m, y - min_y_m])
        .collect();

    let mut vert_max_h_muri = vec![0.0f64; n_verts];
    let mut vert_max_v_muri = vec![0.0f64; n_verts];
    let mut muri_vids_set = HashSet::new();
    for (eidx, &s) in enabled_segs.iter().enumerate() {
        if s.layer != "MURI" {
            continue;
        }
        let (va, vb) = edges[eidx];
        muri_vids_set.insert(va);
        muri_vids_set.insert(vb);
        let dx_m = (verts_m_shifted[vb][0] - verts_m_shifted[va][0]).abs();
        let dy_m = (verts_m_shifted[vb][1] - verts_m_shifted[va][1]).abs();
        let seg_l = dx_m.hypot(dy_m);
        if dx_m >= dy_m * 3.0 {
            vert_max_h_muri[va] = vert_max_h_muri[va].max(seg_l);
            vert_max_h_muri[vb] = vert_max_h_muri[vb].max(seg_l);
        } else if dy_m >= dx_m * 3.0 {
            vert_max_v_muri[va] = vert_max_v_muri[va].max(seg_l);
            vert_max_v_muri[vb] = vert_max_v_muri[vb].max(seg_l);
        }
    }
    let mut muri_vids: Vec<usize> = muri_vids_set.into_iter().collect();
    muri_vids.sort_unstable();

    let pick_wall_corner = |va: usize, vb: usize, axis: usize, chain_other_m: f64| -> (f64, f64) {
        let other_axis = 1 - axis;
        let wall_coord = 0.5 * (verts_m_shifted[va][axis] + verts_m_shifted[vb][axis]);
        let mut cands = vec![va, vb];
        for &vid in &muri_vids {
            if vid != va && vid != vb && (verts_m_shifted[vid][axis] - wall_coord).abs() <= 0.008 {
                cands.push(vid);
            }
        }
        let mut best_vid = va;
        let mut best_score = f64::INFINITY;
        for vid in cands {
            let dist_other = (verts_m_shifted[vid][other_axis] - chain_other_m).abs();
            let is_true_corner = vert_max_h_muri[vid] > 0.05 && vert_max_v_muri[vid] > 0.05;
            let is_main_corner = vert_max_h_muri[vid] >= 0.55 && vert_max_v_muri[vid] >= 0.55;
            let corner_pen = if is_main_corner {
                0.0
            } else if is_true_corner {
                0.18
            } else {
                0.65
            };
            let wall_pen = if vid == va || vid == vb { 0.0 } else { 0.04 };
            let score = dist_other + corner_pen + wall_pen;
            if score < best_score {
                best_score = score;
                best_vid = vid;
            }
        }
        (verts_m_shifted[best_vid][0], verts_m_shifted[best_vid][1])
    };

    let mut reports = Vec::with_capacity(dims_updated.len());
    let mut solved_dimensions = Vec::new();
    let mut errors_mm = Vec::new();
    let mut constrained_count = 0usize;

    for d in &mut dims_updated {
        let mut actual = None;
        let mut err_mm = None;
        let mut status = "unlinked".to_string();

        if !d.enabled {
            status = "disabled".to_string();
        } else if d.is_outlier {
            status = "outlier".to_string();
            if let Some(ref sid) = d.segment_id {
                if let Some(&len) = seg_actual_m.get(sid) {
                    actual = Some((len * 1e5).round() / 1e5);
                    err_mm = Some((((len - d.value_meters).abs() * 1000.0) * 100.0).round() / 100.0);
                }
            }
        } else if let Some(&(va1, vb1, va2, vb2, axis, _, _)) = wall_pair_targets.get(&d.id) {
            let (p1x_m, p1y_m, p2x_m, p2y_m, base_x_m, base_y_m, act, dim_ang) = if axis == 0 {
                let chain_y_px = d.chain_pos_px.unwrap_or_else(|| d.p1.map_or(d.cy, |p| p[1]));
                let base_y = (img_h - chain_y_px) * scale_y - min_y_m;
                let (x1, y1) = pick_wall_corner(va1, vb1, 0, base_y);
                let (x2, y2) = pick_wall_corner(va2, vb2, 0, base_y);
                (x1, y1, x2, y2, 0.5 * (x1 + x2), base_y, (x2 - x1).abs(), 0.0)
            } else {
                let chain_x_px = d.chain_pos_px.unwrap_or_else(|| d.p1.map_or(d.cx, |p| p[0]));
                let base_x = chain_x_px * scale_x - min_x_m;
                let (x1, y1) = pick_wall_corner(va1, vb1, 1, base_x);
                let (x2, y2) = pick_wall_corner(va2, vb2, 1, base_x);
                (x1, y1, x2, y2, base_x, 0.5 * (y1 + y2), (y2 - y1).abs(), 90.0)
            };
            let act_r = (act * 1e5).round() / 1e5;
            let err = (((act - d.value_meters).abs() * 1000.0) * 100.0).round() / 100.0;
            actual = Some(act_r);
            err_mm = Some(err);
            status = "ok".to_string();
            errors_mm.push(err);
            constrained_count += 1;
            solved_dimensions.push(SolvedDimension {
                id: d.id.clone(),
                x1_m: (p1x_m * 1e6).round() / 1e6,
                y1_m: (p1y_m * 1e6).round() / 1e6,
                x2_m: (p2x_m * 1e6).round() / 1e6,
                y2_m: (p2y_m * 1e6).round() / 1e6,
                length_m: act_r,
                on_chain_line: true,
                base_x_m: Some((base_x_m * 1e6).round() / 1e6),
                base_y_m: Some((base_y_m * 1e6).round() / 1e6),
                dim_angle_deg: Some(dim_ang),
            });
        } else if let Some(ref sid) = d.segment_id {
            if let Some(&len) = seg_actual_m.get(sid) {
                let act_r = (len * 1e5).round() / 1e5;
                let err = (((len - d.value_meters).abs() * 1000.0) * 100.0).round() / 100.0;
                actual = Some(act_r);
                err_mm = Some(err);
                status = "ok".to_string();
                errors_mm.push(err);
                constrained_count += 1;
                if let Some(ss) = solved_segments.iter().find(|ss| &ss.id == sid) {
                    solved_dimensions.push(SolvedDimension {
                        id: d.id.clone(),
                        x1_m: ss.x1_m,
                        y1_m: ss.y1_m,
                        x2_m: ss.x2_m,
                        y2_m: ss.y2_m,
                        length_m: act_r,
                        on_chain_line: false,
                        base_x_m: None,
                        base_y_m: None,
                        dim_angle_deg: None,
                    });
                }
            }
        } else if let (Some(p1), Some(p2)) = (d.p1, d.p2) {
            let p1x = p1[0] * scale_x - min_x_m;
            let p1y = (img_h - p1[1]) * scale_y - min_y_m;
            let p2x = p2[0] * scale_x - min_x_m;
            let p2y = (img_h - p2[1]) * scale_y - min_y_m;
            let act = (p2x - p1x).hypot(p2y - p1y);
            let act_r = (act * 1e5).round() / 1e5;
            let err = (((act - d.value_meters).abs() * 1000.0) * 100.0).round() / 100.0;
            actual = Some(act_r);
            err_mm = Some(err);
            status = "ok".to_string();
            errors_mm.push(err);
            constrained_count += 1;
            solved_dimensions.push(SolvedDimension {
                id: d.id.clone(),
                x1_m: (p1x * 1e6).round() / 1e6,
                y1_m: (p1y * 1e6).round() / 1e6,
                x2_m: (p2x * 1e6).round() / 1e6,
                y2_m: (p2y * 1e6).round() / 1e6,
                length_m: act_r,
                on_chain_line: d.is_chain_dim,
                base_x_m: None,
                base_y_m: None,
                dim_angle_deg: None,
            });
        }

        reports.push(DimensionReport {
            id: d.id.clone(),
            raw_text: d.raw_text.clone(),
            raw_value: d.raw_value,
            unit: d.unit,
            target_meters: (d.value_meters * 1e5).round() / 1e5,
            actual_meters: actual,
            error_mm: err_mm,
            segment_id: d.segment_id.clone(),
            enabled: d.enabled,
            status,
        });
    }

    let max_err = errors_mm.iter().copied().fold(0.0f64, f64::max);
    let mean_err = if errors_mm.is_empty() {
        0.0
    } else {
        errors_mm.iter().sum::<f64>() / errors_mm.len() as f64
    };

    let result = SolveResult {
        scale_m_per_px: (scale * 1e8).round() / 1e8,
        scale_x_m_per_px: scale_x,
        scale_y_m_per_px: scale_y,
        scale_source,
        inferred_unit,
        unit_reason,
        width_m: ((max_x_m - min_x_m) * 1e4).round() / 1e4,
        height_m: ((max_y_m - min_y_m) * 1e4).round() / 1e4,
        min_x_m,
        min_y_m,
        solved_segments,
        solved_circles,
        solved_dimensions,
        dimension_reports: reports,
        max_error_mm: (max_err * 100.0).round() / 100.0,
        mean_error_mm: (mean_err * 100.0).round() / 100.0,
        constrained_count,
    };

    (result, dims_updated)
}
