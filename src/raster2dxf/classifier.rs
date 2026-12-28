// SPDX-License-Identifier: GPL-3.0-only
//! Semantic CAD layer classifier & drawn dimension-chain reconstructor
//! (port of `raster2dxf/backend/classifier.py`):
//! - `SCALE`: periodic staircases (split treads, entry steps, stringers, walk-lines, L-landings)
//! - `QUOTE_DISEGNATE`: drawn raster dimension lines (0°/90°), extension lines & cross-ticks
//! - `FINESTRE`: exterior perimeter triple-parallel window glass/frame lines
//! - `MURI`: paired double-line structural walls, corners & end-caps
//! - Reconstructs exact `(p1, p2)` pixel spans and bounding `MURI` wall IDs for chains!

use std::collections::{BTreeMap, HashSet};

use crate::raster2dxf::{angle_diff_deg, DetectedText, DimensionConstraint, ResolvedUnit, VectorSegment};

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

fn seg_dir_norm(s: &VectorSegment) -> (f64, f64, f64, f64, f64) {
    let (dx, dy) = (s.x2 - s.x1, s.y2 - s.y1);
    let len = dx.hypot(dy);
    if len < 1e-6 {
        return (1.0, 0.0, 0.0, 1.0, 0.0);
    }
    let (ux, uy) = (dx / len, dy / len);
    (ux, uy, -uy, ux, len)
}

fn parallel_gap_and_overlap(s1: &VectorSegment, s2: &VectorSegment) -> (f64, f64) {
    let (ux, uy, nx, ny, l1) = seg_dir_norm(s1);
    if l1 < 1e-6 {
        return (1e9, 0.0);
    }
    let d1 = (s2.x1 - s1.x1) * nx + (s2.y1 - s1.y1) * ny;
    let d2 = (s2.x2 - s1.x1) * nx + (s2.y2 - s1.y1) * ny;
    let perp = ((d1 + d2) * 0.5).abs();
    let t1 = (s2.x1 - s1.x1) * ux + (s2.y1 - s1.y1) * uy;
    let t2 = (s2.x2 - s1.x1) * ux + (s2.y2 - s1.y1) * uy;
    let (tmin, tmax) = (t1.min(t2), t1.max(t2));
    let overlap = (l1.min(tmax) - 0.0f64.max(tmin)).max(0.0);
    (perp, overlap)
}

fn point_to_seg_info(px: f64, py: f64, s: &VectorSegment) -> (f64, f64, f64) {
    let (ux, uy, nx, ny, len) = seg_dir_norm(s);
    if len < 1e-6 {
        let d = (px - s.x1).hypot(py - s.y1);
        return (d, 0.5, d);
    }
    let proj = (px - s.x1) * ux + (py - s.y1) * uy;
    let t_norm = proj / len;
    let perp = ((px - s.x1) * nx + (py - s.y1) * ny).abs();
    let along_gap = if proj < 0.0 {
        -proj
    } else if proj > len {
        proj - len
    } else {
        0.0
    };
    (perp, t_norm, along_gap)
}

#[derive(Clone)]
struct VirtualBar {
    idxs: Vec<usize>,
    coord: f64,
    span_min: f64,
    span_max: f64,
}

fn build_virtual_collinear_bars(segments: &[VectorSegment], horiz: bool) -> Vec<VirtualBar> {
    let mut raw: Vec<(usize, f64, f64, f64)> = Vec::new();
    for (i, s) in segments.iter().enumerate() {
        if !s.enabled || s.source == "window_jamb" {
            continue;
        }
        // Protect genuine exterior-wall windows (enclosed by a wall face much longer than the window)
        // from ever being swallowed into adjacent staircases, while still allowing stair treads!
        if s.layer == "FINESTRE" {
            let (_, _, nx, ny, slen) = seg_dir_norm(s);
            let inside_long_wall = segments.iter().enumerate().any(|(j, t)| {
                if j == i || !t.enabled || t.length_px < slen * 1.7 {
                    return false;
                }
                if angle_diff_deg(s.angle_deg, t.angle_deg) > 4.5 {
                    return false;
                }
                let d1 = ((t.x1 - s.x1) * nx + (t.y1 - s.y1) * ny).abs();
                let d2 = ((t.x2 - s.x1) * nx + (t.y2 - s.y1) * ny).abs();
                let (_, ov) = parallel_gap_and_overlap(s, t);
                (1.5..=14.0).contains(&(0.5 * (d1 + d2))) && ov >= slen * 0.70
            });
            if inside_long_wall {
                continue;
            }
        }
        let (smin, smax, coord) = if horiz {
            if !(s.angle_deg <= 5.5 || s.angle_deg >= 174.5) {
                continue;
            }
            (s.x1.min(s.x2), s.x1.max(s.x2), (s.y1 + s.y2) * 0.5)
        } else {
            if (s.angle_deg - 90.0).abs() > 5.5 {
                continue;
            }
            (s.y1.min(s.y2), s.y1.max(s.y2), (s.x1 + s.x2) * 0.5)
        };
        if smax - smin >= 8.0 {
            raw.push((i, coord, smin, smax));
        }
    }

    raw.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)));
    let mut used = vec![false; raw.len()];
    let mut bars = Vec::new();

    for a in 0..raw.len() {
        if used[a] {
            continue;
        }
        used[a] = true;
        let mut idxs = vec![raw[a].0];
        let mut coords = vec![raw[a].1];
        let mut smin = raw[a].2;
        let mut smax = raw[a].3;

        let mut changed = true;
        while changed {
            changed = false;
            let avg_c = coords.iter().sum::<f64>() / coords.len() as f64;
            for b in (a + 1)..raw.len() {
                if used[b] || (raw[b].1 - avg_c).abs() > 3.5 {
                    continue;
                }
                if raw[b].2 <= smax + 8.0 && raw[b].3 >= smin - 8.0 {
                    used[b] = true;
                    idxs.push(raw[b].0);
                    coords.push(raw[b].1);
                    smin = smin.min(raw[b].2);
                    smax = smax.max(raw[b].3);
                    changed = true;
                }
            }
        }
        let len = smax - smin;
        if (18.0..=250.0).contains(&len) {
            bars.push(VirtualBar {
                idxs,
                coord: coords.iter().sum::<f64>() / coords.len() as f64,
                span_min: smin,
                span_max: smax,
            });
        }
    }
    bars
}

fn detect_stairs_indices(segments: &[VectorSegment]) -> HashSet<usize> {
    if segments.len() < 5 {
        return HashSet::new();
    }
    let mut stair_idxs: HashSet<usize> = HashSet::new();
    let mut flight_boxes: Vec<(bool, f64, f64, f64, f64)> = Vec::new();

    for horiz in [true, false] {
        let bars = build_virtual_collinear_bars(segments, horiz);
        if bars.len() < 4 {
            continue;
        }
        for a in 0..bars.len() {
            let min_a = bars[a].span_min;
            let max_a = bars[a].span_max;
            let len_a = max_a - min_a;
            let tol = (len_a * 0.25).max(16.0);
            let mut group: Vec<usize> = vec![a];
            for b in (a + 1)..bars.len() {
                if (bars[b].span_min - min_a).abs() <= tol && (bars[b].span_max - max_a).abs() <= tol {
                    group.push(b);
                }
            }
            if group.len() < 4 {
                continue;
            }
            group.sort_by(|&i, &j| bars[i].coord.total_cmp(&bars[j].coord));

            let mut runs: Vec<Vec<usize>> = Vec::new();
            let mut run = vec![group[0]];
            for &bi in &group[1..] {
                let gap = bars[bi].coord - bars[*run.last().unwrap()].coord;
                if gap <= 46.0 {
                    run.push(bi);
                } else {
                    if run.len() >= 4 {
                        runs.push(run);
                    }
                    run = vec![bi];
                }
            }
            if run.len() >= 4 {
                runs.push(run);
            }

            for r in runs {
                let coords: Vec<f64> = r.iter().map(|&i| bars[i].coord).collect();
                let gaps: Vec<f64> = coords
                    .windows(2)
                    .map(|w| w[1] - w[0])
                    .filter(|&g| g >= 5.5)
                    .collect();
                if gaps.len() < 3 {
                    continue;
                }
                let med_gap = median_f64(gaps.clone());
                if !(6.0..=42.0).contains(&med_gap) {
                    continue;
                }
                let regular = gaps
                    .iter()
                    .filter(|&&g| (g - med_gap).abs() <= (med_gap * 0.38).max(4.0))
                    .count();
                if (regular as f64 / gaps.len() as f64) < 0.65 {
                    continue;
                }

                let s_min_span = median_f64(r.iter().map(|&i| bars[i].span_min).collect());
                let s_max_span = median_f64(r.iter().map(|&i| bars[i].span_max).collect());
                let span_len = s_max_span - s_min_span;
                let mut s_min_c = coords.iter().copied().fold(f64::MAX, f64::min);
                let mut s_max_c = coords.iter().copied().fold(f64::MIN, f64::max);

                let mut extended = r.clone();
                for (bi, bar) in bars.iter().enumerate() {
                    if extended.contains(&bi) {
                        continue;
                    }
                    let ov = bar.span_max.min(s_max_span) - bar.span_min.max(s_min_span);
                    if ov < span_len * 0.65 || (bar.span_max - bar.span_min) > span_len * 1.45 {
                        continue;
                    }
                    if (s_min_c - bar.coord > 0.0 && s_min_c - bar.coord <= med_gap * 1.65)
                        || (bar.coord - s_max_c > 0.0 && bar.coord - s_max_c <= med_gap * 1.65)
                    {
                        extended.push(bi);
                        s_min_c = s_min_c.min(bar.coord);
                        s_max_c = s_max_c.max(bar.coord);
                    }
                }

                for &bi in &extended {
                    for &orig_i in &bars[bi].idxs {
                        stair_idxs.insert(orig_i);
                    }
                }

                let all_min_span = extended.iter().map(|&i| bars[i].span_min).fold(f64::MAX, f64::min);
                let all_max_span = extended.iter().map(|&i| bars[i].span_max).fold(f64::MIN, f64::max);
                let (fx0, fy0, fx1, fy1) = if horiz {
                    (all_min_span, s_min_c, all_max_span, s_max_c)
                } else {
                    (s_min_c, all_min_span, s_max_c, all_max_span)
                };
                flight_boxes.push((horiz, fx0, fy0, fx1, fy1));

                // Side stringers, center walk-line & arrow heads — strictly bounded to flight box
                // Never steal structural windows or enclosing double-wall faces!
                for (j, sj) in segments.iter().enumerate() {
                    if !sj.enabled || stair_idxs.contains(&j) || sj.layer == "FINESTRE" || sj.source == "window_jamb" {
                        continue;
                    }
                    let mx = (sj.x1 + sj.x2) * 0.5;
                    let my = (sj.y1 + sj.y2) * 0.5;
                    let (sx1, sx2) = (sj.x1.min(sj.x2), sj.x1.max(sj.x2));
                    let (sy1, sy2) = (sj.y1.min(sj.y2), sj.y1.max(sj.y2));

                    if horiz {
                        if (sj.angle_deg - 90.0).abs() <= 4.0 {
                            if mx >= fx0 - 4.0 && mx <= fx1 + 4.0 {
                                let y_ov = sy2.min(fy1 + med_gap * 0.8) - sy1.max(fy0 - med_gap * 0.8);
                                if y_ov >= (fy1 - fy0) * 0.55
                                    && (sy2 - sy1) <= (fy1 - fy0) + med_gap * 1.4
                                    && sy1 >= fy0 - med_gap * 0.9
                                    && sy2 <= fy1 + med_gap * 0.9
                                {
                                    stair_idxs.insert(j);
                                }
                            }
                        } else if mx >= fx0 - 3.0
                            && mx <= fx1 + 3.0
                            && my >= fy0 - 6.0
                            && my <= fy1 + 6.0
                            && sj.length_px <= span_len * 0.55
                        {
                            stair_idxs.insert(j);
                        }
                    } else if sj.angle_deg <= 4.0 || sj.angle_deg >= 176.0 {
                        if my >= fy0 - 4.0 && my <= fy1 + 4.0 {
                            let x_ov = sx2.min(fx1 + med_gap * 0.8) - sx1.max(fx0 - med_gap * 0.8);
                            if x_ov >= (fx1 - fx0) * 0.55
                                && (sx2 - sx1) <= (fx1 - fx0) + med_gap * 1.4
                                && sx1 >= fx0 - med_gap * 0.9
                                && sx2 <= fx1 + med_gap * 0.9
                            {
                                stair_idxs.insert(j);
                            }
                        }
                    } else if mx >= fx0 - 6.0
                        && mx <= fx1 + 6.0
                        && my >= fy0 - 3.0
                        && my <= fy1 + 3.0
                        && sj.length_px <= span_len * 0.55
                    {
                        stair_idxs.insert(j);
                    }
                }
            }
        }
    }

    // L-shaped stair landings
    for i in 0..flight_boxes.len() {
        let (o1, ax0, ay0, ax1, ay1) = flight_boxes[i];
        for &(o2, bx0, by0, bx1, by1) in &flight_boxes[(i + 1)..] {
            if o1 == o2 {
                continue;
            }
            let w_est = (if o1 { ax1 - ax0 } else { ay1 - ay0 }).max(if o2 { bx1 - bx0 } else { by1 - by0 });
            let gap_x = (ax0.max(bx0) - ax1.min(bx1)).max(0.0);
            let gap_y = (ay0.max(by0) - ay1.min(by1)).max(0.0);
            if gap_x <= w_est * 1.35 && gap_y <= w_est * 1.35 {
                let (cx0, cx1) = if o1 { (ax0 - 8.0, ax1 + 8.0) } else { (bx0 - 8.0, bx1 + 8.0) };
                let (cy0, cy1) = if o1 { (by0 - 8.0, by1 + 8.0) } else { (ay0 - 8.0, ay1 + 8.0) };
                for (j, sj) in segments.iter().enumerate() {
                    if !sj.enabled || stair_idxs.contains(&j) || sj.layer == "FINESTRE" || sj.source == "window_jamb" || sj.length_px > w_est * 1.6 {
                        continue;
                    }
                    if sj.x1 >= cx0
                        && sj.x1 <= cx1
                        && sj.x2 >= cx0
                        && sj.x2 <= cx1
                        && sj.y1 >= cy0
                        && sj.y1 <= cy1
                        && sj.y2 >= cy0
                        && sj.y2 <= cy1
                    {
                        stair_idxs.insert(j);
                    }
                }
            }
        }
    }

    stair_idxs
}

fn detect_tight_wall_twins(
    segments: &[VectorSegment],
    exclude: &HashSet<usize>,
    max_gap: f64,
) -> (Vec<bool>, Vec<Vec<(usize, f64)>>) {
    let n = segments.len();
    let mut has_twin = vec![false; n];
    let mut twin_gaps = vec![Vec::new(); n];
    for i in 0..n {
        if exclude.contains(&i) || !segments[i].enabled || segments[i].length_px < 14.0 {
            continue;
        }
        for j in (i + 1)..n {
            if exclude.contains(&j) || !segments[j].enabled || segments[j].length_px < 14.0 {
                continue;
            }
            if angle_diff_deg(segments[i].angle_deg, segments[j].angle_deg) > 6.0 {
                continue;
            }
            let (perp, ov) = parallel_gap_and_overlap(&segments[i], &segments[j]);
            let min_ov = (segments[i].length_px.min(segments[j].length_px) * 0.45).min(20.0);
            if perp >= 3.5 && perp <= max_gap && ov >= min_ov {
                has_twin[i] = true;
                has_twin[j] = true;
                twin_gaps[i].push((j, perp));
                twin_gaps[j].push((i, perp));
            }
        }
    }
    (has_twin, twin_gaps)
}

fn reconstruct_dimension_chains(
    segments: &[VectorSegment],
    dim_line_idxs: &HashSet<usize>,
    dimensions: &[DimensionConstraint],
    building_bbox: Option<(f64, f64, f64, f64)>,
    non_wall_idxs: &HashSet<usize>,
) -> Vec<DimensionConstraint> {
    if dim_line_idxs.is_empty() || dimensions.is_empty() {
        return dimensions.to_vec();
    }

    let mut out_dims = Vec::with_capacity(dimensions.len());

    for d in dimensions {
        let mut dc = d.clone();
        if !dc.enabled {
            out_dims.push(dc);
            continue;
        }

        let pref_vert = (45.0..=135.0).contains(&dc.orientation_deg);
        let orient_order = [pref_vert, !pref_vert];

        let mut chosen = None;
        for is_vert in orient_order {
            let (ux, uy) = if is_vert { (0.0, 1.0) } else { (1.0, 0.0) };
            let (nx, ny) = (-uy, ux);
            let d_ang = if is_vert { 90.0 } else { 0.0 };

            let mut collinear_segs: Vec<(usize, f64, f64)> = Vec::new();
            let mut perp_vals: Vec<f64> = Vec::new();
            for &idx in dim_line_idxs {
                let s = &segments[idx];
                if angle_diff_deg(s.angle_deg, d_ang) > 8.0 {
                    continue;
                }
                let p1_n = (s.x1 - dc.cx) * nx + (s.y1 - dc.cy) * ny;
                let p2_n = (s.x2 - dc.cx) * nx + (s.y2 - dc.cy) * ny;
                let avg_n = (p1_n + p2_n) * 0.5;
                if avg_n.abs() > 22.0 {
                    continue;
                }
                let t1 = (s.x1 - dc.cx) * ux + (s.y1 - dc.cy) * uy;
                let t2 = (s.x2 - dc.cx) * ux + (s.y2 - dc.cy) * uy;
                collinear_segs.push((idx, t1.min(t2), t1.max(t2)));
                perp_vals.push(avg_n);
            }
            if collinear_segs.is_empty() {
                continue;
            }
            collinear_segs.sort_by(|a, b| a.1.total_cmp(&b.1));
            let mut merged_runs: Vec<[f64; 2]> = Vec::new();
            for (_, a, b) in collinear_segs {
                if merged_runs.is_empty() || a > merged_runs.last().unwrap()[1] + 140.0 {
                    merged_runs.push([a, b]);
                } else {
                    let last = merged_runs.last_mut().unwrap();
                    last[1] = last[1].max(b);
                }
            }
            if let Some(run) = merged_runs.into_iter().find(|r| r[0] - 85.0 <= 0.0 && 0.0 <= r[1] + 85.0) {
                chosen = Some((is_vert, ux, uy, nx, ny, d_ang, median_f64(perp_vals), run));
                break;
            }
        }

        let Some((is_vert, ux, uy, nx, ny, d_ang, chain_n, active_run)) = chosen else {
            out_dims.push(dc);
            continue;
        };

        let ox = dc.cx + nx * chain_n;
        let oy = dc.cy + ny * chain_n;
        let (run_min, run_max) = (active_run[0], active_run[1]);

        let is_outer_chain = building_bbox.is_some_and(|(bx0, by0, bx1, by1)| {
            if !is_vert {
                oy < by0 - 10.0 || oy > by1 + 10.0
            } else {
                ox < bx0 - 10.0 || ox > bx1 + 10.0
            }
        });

        let mut left_ticks: Vec<(f64, Option<usize>)> = Vec::new();
        let mut right_ticks: Vec<(f64, Option<usize>)> = Vec::new();

        for (idx, s) in segments.iter().enumerate() {
            if angle_diff_deg(s.angle_deg, d_ang) < 70.0 {
                continue;
            }
            let s_n1 = (s.x1 - ox) * nx + (s.y1 - oy) * ny;
            let s_n2 = (s.x2 - ox) * nx + (s.y2 - oy) * ny;
            if !(s_n1.min(s_n2) <= 18.0 && s_n1.max(s_n2) >= -18.0) {
                continue;
            }
            let t_cross = (((s.x1 + s.x2) * 0.5) - ox) * ux + (((s.y1 + s.y2) * 0.5) - oy) * uy;
            if t_cross < run_min - 28.0 || t_cross > run_max + 28.0 {
                continue;
            }
            let wall_ref = if is_outer_chain {
                if !dim_line_idxs.contains(&idx) {
                    continue;
                }
                None
            } else {
                if non_wall_idxs.contains(&idx) && (!dim_line_idxs.contains(&idx) || s.length_px > 30.0) {
                    continue;
                }
                if non_wall_idxs.contains(&idx) { None } else { Some(idx) }
            };

            if t_cross < -14.0 {
                left_ticks.push((t_cross, wall_ref));
            } else if t_cross > 14.0 {
                right_ticks.push((t_cross, wall_ref));
            }
        }

        let find_aligned_muri = |t_target: f64| -> (f64, Option<String>) {
            let mut best_idx = None;
            let mut best_score = f64::INFINITY;
            let mut best_t = t_target;
            for (idx, s) in segments.iter().enumerate() {
                if non_wall_idxs.contains(&idx) || !s.enabled || s.length_px < 18.0 {
                    continue;
                }
                if angle_diff_deg(s.angle_deg, d_ang) < 70.0 {
                    continue;
                }
                let t_s = (((s.x1 + s.x2) * 0.5) - ox) * ux + (((s.y1 + s.y2) * 0.5) - oy) * uy;
                let dt = (t_s - t_target).abs();
                if dt > 18.0 {
                    continue;
                }
                let s_n1 = (s.x1 - ox) * nx + (s.y1 - oy) * ny;
                let s_n2 = (s.x2 - ox) * nx + (s.y2 - oy) * ny;
                let n_dist = if s_n1.min(s_n2) <= 0.0 && 0.0 <= s_n1.max(s_n2) {
                    0.0
                } else {
                    s_n1.abs().min(s_n2.abs())
                };
                let score = dt * 3.0 + n_dist * 0.12 - s.length_px.min(200.0) * 0.05;
                if score < best_score {
                    best_score = score;
                    best_idx = Some(idx);
                    best_t = t_s;
                }
            }
            match best_idx {
                Some(i) => (best_t, Some(segments[i].id.clone())),
                None => (t_target, None),
            }
        };

        let (t_start, w1_id, t_end, w2_id) = if is_outer_chain {
            let ts = left_ticks
                .iter()
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map_or(run_min, |x| x.0);
            let te = right_ticks
                .iter()
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .map_or(run_max, |x| x.0);
            let (ts, w1) = find_aligned_muri(ts);
            let (te, w2) = find_aligned_muri(te);
            (ts, w1, te, w2)
        } else {
            let (ts, w1) = match left_ticks.iter().max_by(|a, b| a.0.total_cmp(&b.0)) {
                Some(&(t, Some(i))) => (t, Some(segments[i].id.clone())),
                Some(&(t, None)) => find_aligned_muri(t),
                None => find_aligned_muri(run_min),
            };
            let (te, w2) = match right_ticks.iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
                Some(&(t, Some(i))) => (t, Some(segments[i].id.clone())),
                Some(&(t, None)) => find_aligned_muri(t),
                None => find_aligned_muri(run_max),
            };
            (ts, w1, te, w2)
        };

        if (t_end - t_start) >= 24.0 {
            dc.p1 = Some([
                ((ox + ux * t_start) * 100.0).round() / 100.0,
                ((oy + uy * t_start) * 100.0).round() / 100.0,
            ]);
            dc.p2 = Some([
                ((ox + ux * t_end) * 100.0).round() / 100.0,
                ((oy + uy * t_end) * 100.0).round() / 100.0,
            ]);
            dc.orientation_deg = if is_vert { 90.0 } else { 0.0 };
            dc.is_chain_dim = true;
            dc.wall1_id = w1_id;
            dc.wall2_id = w2_id;
            dc.chain_pos_px = Some(((if is_vert { ox } else { oy }) * 100.0).round() / 100.0);
            dc.segment_id = None;
        }
        out_dims.push(dc);
    }

    out_dims
}

/// Classify segments into `MURI`, `SCALE`, `FINESTRE`, `QUOTE_DISEGNATE` and
/// reconstruct exact drawn dimension chains anchored to `MURI` walls.
pub fn classify_drawing_layers(
    segments: &[VectorSegment],
    dimensions: &[DimensionConstraint],
    texts: &[DetectedText],
    separate_drawn_dim_lines: bool,
) -> (Vec<VectorSegment>, Vec<DimensionConstraint>, BTreeMap<String, usize>) {
    if segments.is_empty() {
        return (segments.to_vec(), dimensions.to_vec(), BTreeMap::new());
    }

    let mut out = segments.to_vec();
    let n = out.len();

    // 0. Auto-filter bare wall-thickness integers (10, 15, 40) on explicit-meter plans
    let explicit_m_cnt = dimensions
        .iter()
        .filter(|d| d.enabled && d.unit_explicit && d.unit == ResolvedUnit::Meters && d.value_meters < 30.0)
        .count();
    let cleaned_dims: Vec<DimensionConstraint> = dimensions
        .iter()
        .map(|d| {
            let mut dc = d.clone();
            if explicit_m_cnt >= 3
                && !dc.unit_explicit
                && dc.text_id.is_some()
                && (dc.raw_value - dc.raw_value.round()).abs() < 1e-6
                && dc.raw_value >= 10.0
            {
                dc.is_outlier = true;
                dc.enabled = false;
            }
            dc
        })
        .collect();

    // 1. Staircases (SCALE)
    let stair_idxs = detect_stairs_indices(&out);

    // 2. Dimension text anchors
    let mut dim_pts: Vec<(f64, f64, f64)> = cleaned_dims
        .iter()
        .filter(|d| d.enabled)
        .map(|d| (d.cx, d.cy, d.orientation_deg))
        .collect();
    for t in texts {
        if t.is_dimension && t.enabled {
            dim_pts.push((t.cx, t.cy, t.angle_deg));
        }
    }

    let (really_tight_wall, _) = detect_tight_wall_twins(&out, &stair_idxs, 22.0);

    // 3. Drawn dimension lines
    let mut on_dim_text_idxs: HashSet<usize> = HashSet::new();
    if separate_drawn_dim_lines && !dim_pts.is_empty() {
        for (i, s) in out.iter().enumerate() {
            if !s.enabled || stair_idxs.contains(&i) || really_tight_wall[i] || s.length_px < 16.0 {
                continue;
            }
            for &(dcx, dcy, dang) in &dim_pts {
                let is_par = angle_diff_deg(s.angle_deg, dang) <= 8.0;
                let is_perp = angle_diff_deg(s.angle_deg, (dang + 90.0).rem_euclid(180.0)) <= 8.0;
                if !is_par && !is_perp {
                    continue;
                }
                let (perp, _, along_gap) = point_to_seg_info(dcx, dcy, s);
                if (is_par && perp <= 16.0 && along_gap <= 95.0)
                    || (is_perp && perp <= 20.0 && along_gap <= 65.0)
                {
                    on_dim_text_idxs.insert(i);
                    break;
                }
            }
        }
    }

    let mut dim_line_idxs: HashSet<usize> = HashSet::new();
    let mut building_bbox: Option<(f64, f64, f64, f64)> = None;
    let twin_gaps: Vec<Vec<(usize, f64)>>;

    // Only separate drawn dimension lines when actual dimension texts were found on the sheet!
    if separate_drawn_dim_lines && !on_dim_text_idxs.is_empty() {
        dim_line_idxs.extend(on_dim_text_idxs);

        // 3b. Collinear propagation along broken chains
        let mut changed = true;
        while changed {
            changed = false;
            let snapshot: Vec<usize> = dim_line_idxs.iter().copied().collect();
            for (i, s) in out.iter().enumerate() {
                if !s.enabled || stair_idxs.contains(&i) || dim_line_idxs.contains(&i) || really_tight_wall[i] {
                    continue;
                }
                for &di in &snapshot {
                    let ds = &out[di];
                    if angle_diff_deg(s.angle_deg, ds.angle_deg) > 4.0 {
                        continue;
                    }
                    let (_, _, nx, ny, _) = seg_dir_norm(ds);
                    let p1 = ((s.x1 - ds.x1) * nx + (s.y1 - ds.y1) * ny).abs();
                    let p2 = ((s.x2 - ds.x1) * nx + (s.y2 - ds.y1) * ny).abs();
                    if p1.max(p2) <= 4.5 {
                        dim_line_idxs.insert(i);
                        changed = true;
                        break;
                    }
                }
            }
        }

        // 3c. Structural double-wall building bbox
        let excl: HashSet<usize> = stair_idxs.union(&dim_line_idxs).copied().collect();
        let (has_wall_twin_clean, tg) = detect_tight_wall_twins(&out, &excl, 30.0);
        twin_gaps = tg;
        let mut wall_xs = Vec::new();
        let mut wall_ys = Vec::new();
        for i in 0..n {
            if has_wall_twin_clean[i] {
                wall_xs.push(out[i].x1);
                wall_xs.push(out[i].x2);
                wall_ys.push(out[i].y1);
                wall_ys.push(out[i].y2);
            }
        }

        if wall_xs.len() >= 8 {
            let b_xmin = wall_xs.iter().copied().fold(f64::MAX, f64::min);
            let b_xmax = wall_xs.iter().copied().fold(f64::MIN, f64::max);
            let b_ymin = wall_ys.iter().copied().fold(f64::MAX, f64::min);
            let b_ymax = wall_ys.iter().copied().fold(f64::MIN, f64::max);
            building_bbox = Some((b_xmin, b_ymin, b_xmax, b_ymax));

            let margin = 10.0;
            for (i, s) in out.iter().enumerate() {
                if !s.enabled || stair_idxs.contains(&i) || dim_line_idxs.contains(&i) || has_wall_twin_clean[i] {
                    continue;
                }
                if s.y1.max(s.y2) < b_ymin - margin
                    || s.y1.min(s.y2) > b_ymax + margin
                    || s.x1.max(s.x2) < b_xmin - margin
                    || s.x1.min(s.x2) > b_xmax + margin
                {
                    dim_line_idxs.insert(i);
                }
            }

            // Perpendicular extension lines & cross-ticks
            let snapshot: Vec<usize> = dim_line_idxs.iter().copied().collect();
            for (i, s) in out.iter().enumerate() {
                if !s.enabled || stair_idxs.contains(&i) || dim_line_idxs.contains(&i) || has_wall_twin_clean[i] {
                    continue;
                }
                let mx = (s.x1 + s.x2) * 0.5;
                let my = (s.y1 + s.y2) * 0.5;
                let mid_outside = my < b_ymin - 6.0 || my > b_ymax + 6.0 || mx < b_xmin - 6.0 || mx > b_xmax + 6.0;
                if !mid_outside && s.length_px > 34.0 {
                    continue;
                }
                for &di in &snapshot {
                    let ds = &out[di];
                    if angle_diff_deg(s.angle_deg, ds.angle_deg) < 25.0 {
                        continue;
                    }
                    let (perp, _, along_gap) = point_to_seg_info(mx, my, ds);
                    if perp <= s.length_px * 0.65 && along_gap <= 22.0 {
                        dim_line_idxs.insert(i);
                        break;
                    }
                }
            }
        }
    } else {
        let (_, tg) = detect_tight_wall_twins(&out, &stair_idxs, 30.0);
        twin_gaps = tg;
    }

    // 4. Detect Window glass/frame lines & jambs (FINESTRE):
    //    Any line (12..150 px) centered strictly between two parallel wall faces (gap 1.6..15 px
    //    on BOTH sides, total wall thickness 3.5..28 px, overlap >= 70%), works on horizontal,
    //    vertical AND oblique exterior/interior walls! Also includes refiner's window_jamb segments.
    let mut window_idxs: HashSet<usize> = HashSet::new();
    for (i, s) in out.iter().enumerate() {
        if !s.enabled || stair_idxs.contains(&i) || dim_line_idxs.contains(&i) {
            continue;
        }
        if s.source == "window_jamb" || s.layer == "FINESTRE" {
            window_idxs.insert(i);
            continue;
        }
        if !(12.0..=150.0).contains(&s.length_px) {
            continue;
        }
        let (ux, uy, nx, ny, slen) = seg_dir_norm(s);
        let min_wall_len = slen * 0.90;
        let mut best_pos: Option<f64> = None;
        let mut best_neg: Option<f64> = None;
        let mut is_collinear_wall_piece = false;
        for (j, t) in out.iter().enumerate() {
            if j == i || !t.enabled || stair_idxs.contains(&j) || dim_line_idxs.contains(&j) {
                continue;
            }
            if angle_diff_deg(s.angle_deg, t.angle_deg) > 4.5 {
                continue;
            }
            let d1 = (t.x1 - s.x1) * nx + (t.y1 - s.y1) * ny;
            let d2 = (t.x2 - s.x1) * nx + (t.y2 - s.y1) * ny;
            let t1 = (t.x1 - s.x1) * ux + (t.y1 - s.y1) * uy;
            let t2 = (t.x2 - s.x1) * ux + (t.y2 - s.y1) * uy;
            let (tmin, tmax) = (t1.min(t2), t1.max(t2));
            if d1.abs().max(d2.abs()) <= 1.5 && t.length_px >= 12.0 {
                let near_lo = (tmax >= -6.0 && tmax <= 4.0) && tmin < -8.0;
                let near_hi = (tmin >= slen - 4.0 && tmin <= slen + 6.0) && tmax > slen + 8.0;
                if near_lo || near_hi {
                    is_collinear_wall_piece = true;
                    break;
                }
            }
            if t.length_px < min_wall_len {
                continue;
            }
            if d1 * d2 <= 0.0 {
                continue;
            }
            let avg_d = 0.5 * (d1 + d2);
            if !(1.5..=16.0).contains(&avg_d.abs()) {
                continue;
            }
            let ov = slen.min(tmax) - 0.0f64.max(tmin);
            if ov < slen * 0.70 {
                continue;
            }
            if avg_d > 0.0 {
                if best_pos.is_none_or(|b| avg_d < b) {
                    best_pos = Some(avg_d);
                }
            } else if best_neg.is_none_or(|b| avg_d.abs() < b.abs()) {
                best_neg = Some(avg_d);
            }
        }
        if is_collinear_wall_piece {
            continue;
        }
        if let (Some(dp), Some(dn)) = (best_pos, best_neg) {
            let wall_t = dp - dn;
            let balance = dp.min(dn.abs()) / dp.max(dn.abs()).max(1e-6);
            if (4.0..=28.0).contains(&wall_t) && balance >= 0.25 {
                window_idxs.insert(i);
            }
        }
    }

    // Also include short perpendicular window jambs (<= 28 px) directly touching a detected window glass line!
    let glass_snapshot: Vec<usize> = window_idxs
        .iter()
        .copied()
        .filter(|&i| out[i].source != "window_jamb")
        .collect();
    for (j, sj) in out.iter().enumerate() {
        if !sj.enabled || stair_idxs.contains(&j) || dim_line_idxs.contains(&j) || window_idxs.contains(&j) {
            continue;
        }
        if sj.length_px > 28.0 {
            continue;
        }
        let mx = (sj.x1 + sj.x2) * 0.5;
        let my = (sj.y1 + sj.y2) * 0.5;
        for &wi in &glass_snapshot {
            let ws = &out[wi];
            if angle_diff_deg(sj.angle_deg, ws.angle_deg) < 70.0 {
                continue;
            }
            let d1 = (mx - ws.x1).hypot(my - ws.y1);
            let d2 = (mx - ws.x2).hypot(my - ws.y2);
            if d1.min(d2) <= 4.5 {
                window_idxs.insert(j);
                break;
            }
        }
    }

    // 4b. Detect Door openings & jamb caps (PORTE):
    //     Two aligned wall end-caps (short segments 2.2..28 px, parallel within 8 deg, same wall axis
    //     within 5 px) facing each other across a clear doorway passage (14..68 px wide) -> classify
    //     the flanking jamb caps (or any door-leaf/threshold line inside the passage) on PORTE!
    let mut door_idxs: HashSet<usize> = HashSet::new();
    let short_caps: Vec<usize> = out
        .iter()
        .enumerate()
        .filter(|&(i, s)| {
            s.enabled
                && !stair_idxs.contains(&i)
                && !dim_line_idxs.contains(&i)
                && !window_idxs.contains(&i)
                && (2.2..=28.0).contains(&s.length_px)
        })
        .map(|(i, _)| i)
        .collect();

    for a_pos in 0..short_caps.len() {
        let ia = short_caps[a_pos];
        let sa = &out[ia];
        let (ux, uy, nx, ny, la) = seg_dir_norm(sa);
        let mxa = (sa.x1 + sa.x2) * 0.5;
        let mya = (sa.y1 + sa.y2) * 0.5;
        for &ib in &short_caps[(a_pos + 1)..] {
            let sb = &out[ib];
            if angle_diff_deg(sa.angle_deg, sb.angle_deg) > 8.0 {
                continue;
            }
            let lb = sb.length_px;
            if (la - lb).abs() > (la.max(lb) * 0.35).max(3.0) {
                continue;
            }
            let mxb = (sb.x1 + sb.x2) * 0.5;
            let myb = (sb.y1 + sb.y2) * 0.5;
            // Aligned along cap direction (same wall centerline) and separated across doorway gap
            let along_cap = ((mxb - mxa) * ux + (myb - mya) * uy).abs();
            let gap = ((mxb - mxa) * nx + (myb - mya) * ny).abs();
            if along_cap > 4.5 || !(14.0..=68.0).contains(&gap) {
                continue;
            }
            // Verify there is NO long wall blocking the middle of the doorway gap
            let mid_x = 0.5 * (mxa + mxb);
            let mid_y = 0.5 * (mya + myb);
            let mut blocked = false;
            for (k, sk) in out.iter().enumerate() {
                if k == ia || k == ib || !sk.enabled || stair_idxs.contains(&k) || dim_line_idxs.contains(&k) {
                    continue;
                }
                let (perp, t_norm, along_g) = point_to_seg_info(mid_x, mid_y, sk);
                if perp <= la * 0.65 && along_g <= 2.0 && (0.0..=1.0).contains(&t_norm) {
                    blocked = true;
                    break;
                }
            }
            if !blocked {
                // Verify each cap is actually a double-wall end-cap (wall faces extending
                // AWAY from the doorway at BOTH ends of the cap) rather than a single-wall
                // pilaster or closed freestanding chimney!
                let dir_ab_x = mxb - mxa;
                let dir_ab_y = myb - mya;
                let has_wall_away = |cap_idx: usize, mx: f64, my: f64, away_x: f64, away_y: f64| -> bool {
                    let norm = away_x.hypot(away_y).max(1e-6);
                    let (ax, ay) = (away_x / norm, away_y / norm);
                    let cap = &out[cap_idx];
                    let mut end1_max_len = 0.0f64;
                    let mut end2_max_len = 0.0f64;
                    for (k, sk) in out.iter().enumerate() {
                        if k == cap_idx || !sk.enabled || sk.length_px < 8.0 {
                            continue;
                        }
                        if angle_diff_deg(cap.angle_deg, sk.angle_deg) < 70.0 {
                            continue;
                        }
                        let smx = 0.5 * (sk.x1 + sk.x2) - mx;
                        let smy = 0.5 * (sk.y1 + sk.y2) - my;
                        if smx * ax + smy * ay <= 3.5 {
                            continue;
                        }
                        let t1 = (sk.x1 - cap.x1).hypot(sk.y1 - cap.y1).min((sk.x2 - cap.x1).hypot(sk.y2 - cap.y1));
                        let t2 = (sk.x1 - cap.x2).hypot(sk.y1 - cap.y2).min((sk.x2 - cap.x2).hypot(sk.y2 - cap.y2));
                        if t1 <= 3.5 {
                            end1_max_len = end1_max_len.max(sk.length_px);
                        }
                        if t2 <= 3.5 {
                            end2_max_len = end2_max_len.max(sk.length_px);
                        }
                    }
                    let long_min = (cap.length_px * 1.15).max(14.0);
                    end1_max_len.max(end2_max_len) >= long_min && end1_max_len.min(end2_max_len) >= 9.0
                };
                if has_wall_away(ia, mxa, mya, -dir_ab_x, -dir_ab_y)
                    && has_wall_away(ib, mxb, myb, dir_ab_x, dir_ab_y)
                {
                    door_idxs.insert(ia);
                    door_idxs.insert(ib);
                }
            }
        }
    }

    // 5. Reconstruct exact drawn dimension chains anchored to MURI walls
    let non_wall: HashSet<usize> = dim_line_idxs
        .union(&stair_idxs)
        .copied()
        .chain(window_idxs.iter().copied())
        .chain(door_idxs.iter().copied())
        .collect();
    let updated_dims =
        reconstruct_dimension_chains(&out, &dim_line_idxs, &cleaned_dims, building_bbox, &non_wall);

    // 6. Assign final CAD layers
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for k in ["MURI", "SCALE", "FINESTRE", "PORTE", "QUOTE_DISEGNATE"] {
        counts.insert(k.to_string(), 0);
    }
    for (i, s) in out.iter_mut().enumerate() {
        if stair_idxs.contains(&i) {
            s.layer = "SCALE".to_string();
            *counts.get_mut("SCALE").unwrap() += 1;
        } else if dim_line_idxs.contains(&i) {
            s.layer = "QUOTE_DISEGNATE".to_string();
            s.enabled = false;
            *counts.get_mut("QUOTE_DISEGNATE").unwrap() += 1;
        } else if window_idxs.contains(&i) {
            s.layer = "FINESTRE".to_string();
            *counts.get_mut("FINESTRE").unwrap() += 1;
        } else if door_idxs.contains(&i) {
            s.layer = "PORTE".to_string();
            *counts.get_mut("PORTE").unwrap() += 1;
        } else {
            s.layer = "MURI".to_string();
            if s.enabled {
                *counts.get_mut("MURI").unwrap() += 1;
            }
        }
    }
    let _ = twin_gaps;

    (out, updated_dims, counts)
}
