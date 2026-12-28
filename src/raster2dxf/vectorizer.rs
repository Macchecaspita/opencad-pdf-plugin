// SPDX-License-Identifier: GPL-3.0-only
//! Raster & PDF vectorization engine (port of `raster2dxf/backend/vectorizer.py`):
//! - Component-aware text masking (preserves long walls touching text labels)
//! - Zhang-Suen 1-pixel centerline thinning + graph polyline tracing
//! - Contour extraction mode
//! - Circularity + radial-std circle detection
//! - Double-wall-safe collinear segment merging + connected short-segment retention
//! - Tight T-junction splitting

use std::collections::HashSet;

use crate::raster2dxf::preprocess::{binarize_drawing, connected_components_8, GrayImage, LoadedDocument};
use crate::raster2dxf::{angle_diff_deg, normalize_angle_deg, DetectedText, VectorCircle, VectorMode, VectorSegment};

/// Erase ink belonging to detected texts WITHOUT chopping adjacent long walls.
pub fn remove_text_components(binary: &GrayImage, texts: &[DetectedText], pad: f64) -> GrayImage {
    if texts.is_empty() {
        return binary.clone();
    }
    let (w, h) = (binary.w, binary.h);
    let mut text_zone = vec![0u8; w * h];
    let mut any_zone = false;

    for t in texts {
        if !t.enabled {
            continue;
        }
        let mut x0 = f64::MAX;
        let mut y0 = f64::MAX;
        let mut x1 = f64::MIN;
        let mut y1 = f64::MIN;
        for p in &t.bbox {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
        let ix0 = (x0 - pad).floor().max(0.0) as usize;
        let iy0 = (y0 - pad).floor().max(0.0) as usize;
        let ix1 = ((x1 + pad).ceil() as usize).min(w.saturating_sub(1));
        let iy1 = ((y1 + pad).ceil() as usize).min(h.saturating_sub(1));
        if ix0 <= ix1 && iy0 <= iy1 {
            any_zone = true;
            for y in iy0..=iy1 {
                let row = &mut text_zone[y * w..(y + 1) * w];
                for x in ix0..=ix1 {
                    row[x] = 255;
                }
            }
            // If this looks like a ceiling-height label ("2,50 m" / "3,00 m"), also cover
            // the small "H.=" prefix region immediately to its left on the same baseline
            // so stray isolated "H" / "=" strokes are cleanly removed.
            let low = t.raw_text.trim().to_ascii_lowercase();
            if (low.ends_with(" m") || low.ends_with('m')) && t.angle_deg < 20.0 && t.height_px >= 10.0 {
                let pre_x0 = (x0 - t.height_px * 3.4).floor().max(0.0) as usize;
                let pre_x1 = ix0;
                if pre_x0 < pre_x1 {
                    for y in iy0..=iy1 {
                        let row = &mut text_zone[y * w..(y + 1) * w];
                        for x in pre_x0..=pre_x1 {
                            row[x] = 255;
                        }
                    }
                }
            }
        }
    }

    if !any_zone {
        return binary.clone();
    }

    let (labels, stats) = connected_components_8(&binary.data, w, h);
    let mut erase_lbl = vec![false; stats.len()];

    for (lbl, st) in stats.iter().enumerate().skip(1) {
        if st.area == 0 {
            continue;
        }
        let mut overlap = 0usize;
        for y in st.y..st.y + st.h {
            let row_off = y * w;
            for x in st.x..st.x + st.w {
                let idx = row_off + x;
                if labels[idx] as usize == lbl && text_zone[idx] != 0 {
                    overlap += 1;
                }
            }
        }
        if overlap > 0 {
            let inside_ratio = overlap as f64 / (st.area as f64).max(1.0);
            if inside_ratio >= 0.55 {
                erase_lbl[lbl] = true;
            }
        }
    }

    let mut out = binary.data.clone();
    for (i, &lbl) in labels.iter().enumerate() {
        if lbl > 0 && erase_lbl[lbl as usize] {
            out[i] = 0;
        }
    }
    GrayImage { w, h, data: out }
}

/// Zhang-Suen 2-subiteration thinning returning a `{0, 1}` 1-pixel skeleton.
pub fn thin_zhang_suen(binary: &GrayImage, max_iters: usize) -> GrayImage {
    let (w, h) = (binary.w, binary.h);
    if w < 3 || h < 3 {
        return GrayImage::new(w, h, 0);
    }
    let pw = w + 2;
    let ph = h + 2;
    let mut img = vec![0u8; pw * ph];
    for y in 0..h {
        for x in 0..w {
            if binary.data[y * w + x] != 0 {
                img[(y + 1) * pw + (x + 1)] = 1;
            }
        }
    }
    let mut to_remove = Vec::with_capacity(4096);

    for _ in 0..max_iters {
        let mut changed = false;
        for step in 0..2 {
            to_remove.clear();
            for y in 1..=h {
                let r_up = (y - 1) * pw;
                let r_mid = y * pw;
                let r_dn = (y + 1) * pw;
                for x in 1..=w {
                    if img[r_mid + x] == 0 {
                        continue;
                    }
                    let p2 = img[r_up + x];
                    let p3 = img[r_up + x + 1];
                    let p4 = img[r_mid + x + 1];
                    let p5 = img[r_dn + x + 1];
                    let p6 = img[r_dn + x];
                    let p7 = img[r_dn + x - 1];
                    let p8 = img[r_mid + x - 1];
                    let p9 = img[r_up + x - 1];

                    let neighbors = p2 + p3 + p4 + p5 + p6 + p7 + p8 + p9;
                    if !(2..=6).contains(&neighbors) {
                        continue;
                    }
                    let cond = if step == 0 {
                        (p2 & p4 & p6) == 0 && (p4 & p6 & p8) == 0
                    } else {
                        (p2 & p4 & p8) == 0 && (p2 & p6 & p8) == 0
                    };
                    if !cond {
                        continue;
                    }
                    let transitions = u8::from(p2 == 0 && p3 == 1)
                        + u8::from(p3 == 0 && p4 == 1)
                        + u8::from(p4 == 0 && p5 == 1)
                        + u8::from(p5 == 0 && p6 == 1)
                        + u8::from(p6 == 0 && p7 == 1)
                        + u8::from(p7 == 0 && p8 == 1)
                        + u8::from(p8 == 0 && p9 == 1)
                        + u8::from(p9 == 0 && p2 == 1);
                    if transitions == 1 {
                        to_remove.push(r_mid + x);
                    }
                }
            }
            if !to_remove.is_empty() {
                for &idx in &to_remove {
                    img[idx] = 0;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Sequential 8-connectivity-preserving staircase-elbow pruning:
    // Zhang-Suen leaves 4-connected 2-pixel elbows on diagonal lines (e.g. 20°/45° slanted walls),
    // which give every staircase step 8-neighbor degree >= 3 and cause trace_skeleton_polylines
    // to shatter diagonals into dropped 2-pixel edges. Removing an elbow pixel only when its
    // opposite side is empty AND a diagonal continuation pixel is present preserves every
    // 90° L-corner, T-junction, and 8-connectivity while making slanted walls 100% continuous!
    for y in 1..=h {
        let r_up = (y - 1) * pw;
        let r_mid = y * pw;
        let r_dn = (y + 1) * pw;
        for x in 1..=w {
            if img[r_mid + x] == 0 {
                continue;
            }
            let p2 = img[r_up + x];
            let p3 = img[r_up + x + 1];
            let p4 = img[r_mid + x + 1];
            let p5 = img[r_dn + x + 1];
            let p6 = img[r_dn + x];
            let p7 = img[r_dn + x - 1];
            let p8 = img[r_mid + x - 1];
            let p9 = img[r_up + x - 1];

            let is_tr_stair = p2 == 1 && p4 == 1 && p3 == 0 && p6 == 0 && p7 == 0 && p8 == 0 && (p9 == 1 || p5 == 1);
            let is_br_stair = p4 == 1 && p6 == 1 && p5 == 0 && p8 == 0 && p9 == 0 && p2 == 0 && (p3 == 1 || p7 == 1);
            let is_bl_stair = p6 == 1 && p8 == 1 && p7 == 0 && p2 == 0 && p3 == 0 && p4 == 0 && (p5 == 1 || p9 == 1);
            let is_tl_stair = p8 == 1 && p2 == 1 && p9 == 0 && p4 == 0 && p5 == 0 && p6 == 0 && (p7 == 1 || p3 == 1);
            if is_tr_stair || is_br_stair || is_bl_stair || is_tl_stair {
                img[r_mid + x] = 0;
            }
        }
    }

    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let src = &img[(y + 1) * pw + 1..(y + 1) * pw + 1 + w];
        out[y * w..(y + 1) * w].copy_from_slice(src);
    }
    GrayImage { w, h, data: out }
}

/// Perpendicular distance from point `p` to segment `(a, b)`.
fn point_to_line_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len = dx.hypot(dy);
    if len < 1e-9 {
        return (p.0 - a.0).hypot(p.1 - a.1);
    }
    ((p.0 - a.0) * dy - (p.1 - a.1) * dx).abs() / len
}

/// Ramer-Douglas-Peucker polyline simplification.
fn rdp_simplify(pts: &[(f64, f64)], eps: f64) -> Vec<(f64, f64)> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    let mut stack = vec![(0usize, pts.len() - 1)];

    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let a = pts[start];
        let b = pts[end];
        let mut max_d = -1.0;
        let mut max_i = start;
        for (i, &p) in pts.iter().enumerate().take(end).skip(start + 1) {
            let d = point_to_line_dist(p, a, b);
            if d > max_d {
                max_d = d;
                max_i = i;
            }
        }
        if max_d > eps {
            keep[max_i] = true;
            stack.push((start, max_i));
            stack.push((max_i, end));
        }
    }

    pts.iter()
        .enumerate()
        .filter_map(|(i, &p)| keep[i].then_some(p))
        .collect()
}

fn rdp_closed(pts: &[(f64, f64)], eps: f64) -> Vec<(f64, f64)> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    // Split at the point farthest from pts[0]
    let p0 = pts[0];
    let mut far_i = 1;
    let mut far_d = -1.0;
    for (i, &p) in pts.iter().enumerate().skip(1) {
        let d = (p.0 - p0.0).hypot(p.1 - p0.1);
        if d > far_d {
            far_d = d;
            far_i = i;
        }
    }
    let mut half1 = rdp_simplify(&pts[0..=far_i], eps);
    let mut tail = Vec::with_capacity(pts.len() - far_i + 1);
    tail.extend_from_slice(&pts[far_i..]);
    tail.push(p0);
    let half2 = rdp_simplify(&tail, eps);
    if half2.len() > 2 {
        half1.extend_from_slice(&half2[1..half2.len() - 1]);
    }
    half1
}

/// Trace a 1-pixel `{0, 1}` skeleton into simplified straight line segments.
pub fn trace_skeleton_polylines(skel: &GrayImage, approx_eps: f64) -> Vec<[f64; 4]> {
    let (w, h) = (skel.w, skel.h);
    if w < 2 || h < 2 {
        return Vec::new();
    }
    const OFFSETS: [(isize, isize); 8] = [
        (-1, 0),
        (1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (-1, 1),
        (1, -1),
        (1, 1),
    ];

    let mut deg = vec![0u8; w * h];
    let mut node_mask = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            if skel.data[idx] == 0 {
                continue;
            }
            let mut d = 0u8;
            for (dx, dy) in OFFSETS {
                let nx = x as isize + dx;
                let ny = y as isize + dy;
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h && skel.data[ny as usize * w + nx as usize] != 0 {
                    d += 1;
                }
            }
            deg[idx] = d;
            if d == 1 || d >= 3 {
                node_mask[idx] = true;
            }
        }
    }

    let get_neighbors = |x: usize, y: usize| -> Vec<(usize, usize)> {
        let mut res = Vec::with_capacity(8);
        for (dx, dy) in OFFSETS {
            let nx = x as isize + dx;
            let ny = y as isize + dy;
            if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h && skel.data[ny as usize * w + nx as usize] != 0 {
                res.push((nx as usize, ny as usize));
            }
        }
        res
    };

    let edge_key = |a: (usize, usize), b: (usize, usize)| -> (usize, usize) {
        let ia = a.1 * w + a.0;
        let ib = b.1 * w + b.0;
        if ia < ib { (ia, ib) } else { (ib, ia) }
    };

    let mut visited_edges: HashSet<(usize, usize)> = HashSet::new();
    let mut visited_pixels = vec![false; w * h];
    let mut polylines: Vec<(Vec<(f64, f64)>, bool)> = Vec::new();

    for sy in 0..h {
        for sx in 0..w {
            if !node_mask[sy * w + sx] {
                continue;
            }
            let start = (sx, sy);
            for nb in get_neighbors(sx, sy) {
                let ek = edge_key(start, nb);
                if visited_edges.contains(&ek) {
                    continue;
                }
                visited_edges.insert(ek);
                visited_pixels[sy * w + sx] = true;
                visited_pixels[nb.1 * w + nb.0] = true;
                let mut path = vec![(sx as f64, sy as f64), (nb.0 as f64, nb.1 as f64)];

                let mut prev = start;
                let mut curr = nb;
                while !node_mask[curr.1 * w + curr.0] {
                    let mut nxt = None;
                    for cand in get_neighbors(curr.0, curr.1) {
                        if cand != prev && !visited_edges.contains(&edge_key(curr, cand)) {
                            nxt = Some(cand);
                            break;
                        }
                    }
                    let Some(next_pt) = nxt else { break };
                    visited_edges.insert(edge_key(curr, next_pt));
                    visited_pixels[next_pt.1 * w + next_pt.0] = true;
                    path.push((next_pt.0 as f64, next_pt.1 as f64));
                    prev = curr;
                    curr = next_pt;
                    if curr == start {
                        break;
                    }
                }
                if path.len() >= 3 {
                    let closed = curr == start && path.len() >= 4;
                    if closed {
                        path.pop();
                    }
                    polylines.push((path, closed));
                }
            }
        }
    }

    // Closed loops without branch/end nodes
    for sy in 0..h {
        for sx in 0..w {
            let idx = sy * w + sx;
            if skel.data[idx] == 0 || visited_pixels[idx] {
                continue;
            }
            let start = (sx, sy);
            visited_pixels[idx] = true;
            let nbs = get_neighbors(sx, sy);
            let Some(&first) = nbs.first() else { continue };
            visited_edges.insert(edge_key(start, first));
            let mut path = vec![(sx as f64, sy as f64)];
            let mut prev = start;
            let mut curr = first;
            while curr != start {
                path.push((curr.0 as f64, curr.1 as f64));
                visited_pixels[curr.1 * w + curr.0] = true;
                let next_pt = get_neighbors(curr.0, curr.1)
                    .into_iter()
                    .find(|&p| p != prev && !visited_edges.contains(&edge_key(curr, p)));
                let Some(nxt) = next_pt else { break };
                visited_edges.insert(edge_key(curr, nxt));
                prev = curr;
                curr = nxt;
            }
            if path.len() >= 4 {
                polylines.push((path, true));
            }
        }
    }

    let mut raw_segments = Vec::new();
    for (pl, is_closed) in polylines {
        // Use tighter RDP tolerance on compact paths (small pilasters & door stubs <= 65 px)
        // so 3-px 90° L-steps never collapse into slanted chords, while keeping long
        // 5°/20° slanted walls smooth and unfragmented!
        let (mut min_x, mut max_x, mut min_y, mut max_y) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for &(px, py) in &pl {
            min_x = min_x.min(px);
            max_x = max_x.max(px);
            min_y = min_y.min(py);
            max_y = max_y.max(py);
        }
        let max_span = (max_x - min_x).max(max_y - min_y);
        let eps = if max_span <= 65.0 { (approx_eps * 0.62).min(0.65) } else { approx_eps };
        let approx = if is_closed {
            rdp_closed(&pl, eps)
        } else {
            rdp_simplify(&pl, eps)
        };
        if approx.len() < 2 {
            continue;
        }
        for k in 0..approx.len() - 1 {
            raw_segments.push([approx[k].0, approx[k].1, approx[k + 1].0, approx[k + 1].1]);
        }
        if is_closed && approx.len() >= 3 {
            let last = approx[approx.len() - 1];
            let first = approx[0];
            raw_segments.push([last.0, last.1, first.0, first.1]);
        }
    }
    raw_segments
}

/// Extract ordered 8-connected boundary pixels of a binary image (contour mode).
pub fn extract_contour_segments(binary: &GrayImage, approx_eps: f64) -> Vec<[f64; 4]> {
    let (w, h) = (binary.w, binary.h);
    let mut border = GrayImage::new(w, h, 0);
    for y in 0..h {
        for x in 0..w {
            if binary.data[y * w + x] == 0 {
                continue;
            }
            let is_edge = x == 0
                || y == 0
                || x + 1 == w
                || y + 1 == h
                || binary.data[y * w + x - 1] == 0
                || binary.data[y * w + x + 1] == 0
                || binary.data[(y - 1) * w + x] == 0
                || binary.data[(y + 1) * w + x] == 0;
            if is_edge {
                border.data[y * w + x] = 1;
            }
        }
    }
    trace_skeleton_polylines(&border, approx_eps)
}

/// Detect clean geometric circles via connected-component circularity + radial fit.
pub fn detect_circles(binary: &GrayImage, min_radius: f64) -> Vec<VectorCircle> {
    let (w, h) = (binary.w, binary.h);
    let (labels, stats) = connected_components_8(&binary.data, w, h);
    let mut circles: Vec<VectorCircle> = Vec::new();

    for (lbl, st) in stats.iter().enumerate().skip(1) {
        let diam_min = min_radius * 2.0;
        if (st.w as f64) < diam_min || (st.h as f64) < diam_min {
            continue;
        }
        let aspect = st.w as f64 / (st.h as f64).max(1.0);
        if !(0.82..=1.22).contains(&aspect) {
            continue;
        }
        // Collect boundary pixels of this component
        let mut bpts: Vec<(f64, f64)> = Vec::new();
        for y in st.y..st.y + st.h {
            for x in st.x..st.x + st.w {
                if labels[y * w + x] as usize != lbl {
                    continue;
                }
                let on_edge = x == st.x
                    || y == st.y
                    || x + 1 == st.x + st.w
                    || y + 1 == st.y + st.h
                    || labels[y * w + x - 1] as usize != lbl
                    || labels[y * w + x + 1] as usize != lbl
                    || labels[(y - 1) * w + x] as usize != lbl
                    || labels[(y + 1) * w + x] as usize != lbl;
                if on_edge {
                    bpts.push((x as f64, y as f64));
                }
            }
        }
        if bpts.len() < 24 {
            continue;
        }
        let n = bpts.len() as f64;
        let cx = bpts.iter().map(|p| p.0).sum::<f64>() / n;
        let cy = bpts.iter().map(|p| p.1).sum::<f64>() / n;
        // Take outer boundary ring (for hollow circles, outer ring has max radii)
        let dists: Vec<f64> = bpts.iter().map(|p| (p.0 - cx).hypot(p.1 - cy)).collect();
        let max_r = dists.iter().copied().fold(0.0f64, f64::max);
        if max_r < min_radius {
            continue;
        }
        let outer: Vec<f64> = dists.iter().copied().filter(|&d| d >= max_r * 0.78).collect();
        if outer.len() < 20 {
            continue;
        }
        let mean_r = outer.iter().sum::<f64>() / outer.len() as f64;
        if mean_r < min_radius {
            continue;
        }
        let var = outer.iter().map(|&d| (d - mean_r).powi(2)).sum::<f64>() / outer.len() as f64;
        let rel_std = var.sqrt() / mean_r.max(1.0);
        if rel_std > 0.06 {
            continue;
        }
        // Check angular coverage across 16 sectors (must be a full closed circle, not an arc)
        let mut sectors = [false; 16];
        for (p, &d) in bpts.iter().zip(&dists) {
            if d >= max_r * 0.78 {
                let ang = (p.1 - cy).atan2(p.0 - cx).rem_euclid(std::f64::consts::TAU);
                let s = ((ang / std::f64::consts::TAU) * 16.0).floor() as usize;
                sectors[s.min(15)] = true;
            }
        }
        if sectors.iter().filter(|&&b| b).count() < 14 {
            continue;
        }

        let mut dup = false;
        for ex in &mut circles {
            if (ex.cx - cx).hypot(ex.cy - cy) < (mean_r * 0.15).max(8.0)
                && (ex.r - mean_r).abs() < (mean_r * 0.18).max(8.0)
            {
                ex.cx = ((ex.cx + cx) * 50.0).round() / 100.0;
                ex.cy = ((ex.cy + cy) * 50.0).round() / 100.0;
                ex.r = ((ex.r + mean_r) * 50.0).round() / 100.0;
                dup = true;
                break;
            }
        }
        if !dup {
            circles.push(VectorCircle {
                id: format!("cir_{}", circles.len()),
                cx: (cx * 100.0).round() / 100.0,
                cy: (cy * 100.0).round() / 100.0,
                r: (mean_r * 100.0).round() / 100.0,
                layer: "MURI".to_string(),
                source: "raster".to_string(),
                enabled: true,
            });
        }
    }
    circles
}

fn segment_lies_on_circle(seg: [f64; 4], c: &VectorCircle) -> bool {
    let mx = (seg[0] + seg[2]) * 0.5;
    let my = (seg[1] + seg[3]) * 0.5;
    let tol = (c.r * 0.14).max(5.0);
    for (px, py) in [(seg[0], seg[1]), (mx, my), (seg[2], seg[3])] {
        if ((px - c.cx).hypot(py - c.cy) - c.r).abs() > tol {
            return false;
        }
    }
    true
}

/// Merge fragmented collinear segments while keeping closely-spaced parallel
/// double walls distinct, preserving connected short segments (door jambs/caps),
/// and splitting at T-junctions.
pub fn merge_collinear_segments(
    raw_segments: &[[f64; 4]],
    min_length_px: f64,
    angle_tol_deg: f64,
    perp_tol_px: f64,
    gap_tol_px: f64,
) -> Vec<[f64; 4]> {
    let min_keep = (min_length_px * 0.35).max(3.5);
    let mut merged: Vec<[f64; 4]> = raw_segments
        .iter()
        .copied()
        .filter(|s| (s[2] - s[0]).hypot(s[3] - s[1]) >= min_keep)
        .collect();
    if merged.is_empty() {
        return Vec::new();
    }

    merged.sort_by(|a, b| {
        let la = (a[2] - a[0]).hypot(a[3] - a[1]);
        let lb = (b[2] - b[0]).hypot(b[3] - b[1]);
        lb.total_cmp(&la)
    });

    for _pass in 0..2 {
        let mut used = vec![false; merged.len()];
        let mut next_merged = Vec::new();

        for i in 0..merged.len() {
            if used[i] {
                continue;
            }
            used[i] = true;
            let [ax1, ay1, ax2, ay2] = merged[i];
            let (adx, ady) = (ax2 - ax1, ay2 - ay1);
            let alen = adx.hypot(ady);
            if alen < 1e-6 {
                continue;
            }
            let (ux, uy) = (adx / alen, ady / alen);
            let (nx, ny) = (-uy, ux);
            let a_ang = normalize_angle_deg(adx, ady);

            let (mut t_min, mut t_max) = (0.0f64, alen);
            let mut n_sum = 0.0f64;
            let mut w_sum = 2.0 * alen;

            let mut changed = true;
            while changed {
                changed = false;
                for j in (i + 1)..merged.len() {
                    if used[j] {
                        continue;
                    }
                    let [bx1, by1, bx2, by2] = merged[j];
                    let (bdx, bdy) = (bx2 - bx1, by2 - by1);
                    let blen = bdx.hypot(bdy);
                    if blen < 1e-6 {
                        used[j] = true;
                        continue;
                    }
                    let b_ang = normalize_angle_deg(bdx, bdy);
                    if angle_diff_deg(a_ang, b_ang) > angle_tol_deg {
                        continue;
                    }
                    let p1_n = (bx1 - ax1) * nx + (by1 - ay1) * ny;
                    let p2_n = (bx2 - ax1) * nx + (by2 - ay1) * ny;
                    if p1_n.abs().max(p2_n.abs()) > perp_tol_px {
                        continue;
                    }
                    let p1_t = (bx1 - ax1) * ux + (by1 - ay1) * uy;
                    let p2_t = (bx2 - ax1) * ux + (by2 - ay1) * uy;
                    let (bt_min, bt_max) = (p1_t.min(p2_t), p1_t.max(p2_t));
                    if bt_max < t_min - gap_tol_px || bt_min > t_max + gap_tol_px {
                        continue;
                    }
                    used[j] = true;
                    t_min = t_min.min(bt_min);
                    t_max = t_max.max(bt_max);
                    n_sum += (p1_n + p2_n) * blen;
                    w_sum += 2.0 * blen;
                    changed = true;
                }
            }

            let avg_n = n_sum / w_sum.max(1e-9);
            next_merged.push([
                ax1 + ux * t_min + nx * avg_n,
                ay1 + uy * t_min + ny * avg_n,
                ax1 + ux * t_max + nx * avg_n,
                ay1 + uy * t_max + ny * avg_n,
            ]);
        }
        merged = next_merged;
    }

    // Chain-merge nearly-collinear touching oblique/straight pieces BEFORE length
    // filtering so short quantized staircase fragments (5..9 px) on 5°/20° slanted
    // walls unite into continuous walls instead of getting discarded!
    let chained = merge_chained_collinear_segments(&merged, 4.5, 6.5, 1.8);

    let long_segs: Vec<[f64; 4]> = chained
        .iter()
        .copied()
        .filter(|s| (s[2] - s[0]).hypot(s[3] - s[1]) >= min_length_px)
        .collect();
    let short_cands: Vec<[f64; 4]> = chained
        .iter()
        .copied()
        .filter(|s| {
            let l = (s[2] - s[0]).hypot(s[3] - s[1]);
            l >= 3.0 && l < min_length_px
        })
        .collect();

    let kept_short = keep_connected_short_segments(&short_cands, &long_segs, 3.8);
    let mut filtered = long_segs;
    filtered.extend(kept_short);

    split_at_tjunctions(
        &filtered,
        (perp_tol_px * 1.3).max(1.8).min(2.6),
        (min_length_px * 0.35).max(3.5),
    )
}

/// Merge chains of touching or near-touching nearly-collinear segments into one
/// clean straight segment whenever all intermediate endpoints stay within
/// `max_dev_px` of the resulting chord. Essential for quantized slanted walls!
fn merge_chained_collinear_segments(
    segments: &[[f64; 4]],
    max_gap_px: f64,
    max_ang_deg: f64,
    max_dev_px: f64,
) -> Vec<[f64; 4]> {
    if segments.len() < 2 {
        return segments.to_vec();
    }
    let mut work: Vec<[f64; 4]> = segments.to_vec();
    for _pass in 0..4 {
        let mut changed = false;
        let mut used = vec![false; work.len()];
        let mut next: Vec<[f64; 4]> = Vec::with_capacity(work.len());

        // Longest first so main walls absorb small quantized fragments
        work.sort_by(|a, b| {
            let la = (a[2] - a[0]).hypot(a[3] - a[1]);
            let lb = (b[2] - b[0]).hypot(b[3] - b[1]);
            lb.total_cmp(&la)
        });

        for i in 0..work.len() {
            if used[i] {
                continue;
            }
            used[i] = true;
            let mut cur = work[i];
            let mut chain_pts = vec![(cur[0], cur[1]), (cur[2], cur[3])];

            let mut grew = true;
            while grew {
                grew = false;
                let cur_ang = normalize_angle_deg(cur[2] - cur[0], cur[3] - cur[1]);
                let cur_len = (cur[2] - cur[0]).hypot(cur[3] - cur[1]);
                if cur_len < 1e-6 {
                    break;
                }
                for j in (i + 1)..work.len() {
                    if used[j] {
                        continue;
                    }
                    let b = work[j];
                    let b_ang = normalize_angle_deg(b[2] - b[0], b[3] - b[1]);
                    if angle_diff_deg(cur_ang, b_ang) > max_ang_deg {
                        continue;
                    }
                    // Check 4 endpoint pairings to see if they meet end-to-end
                    let pairs = [
                        ((cur[0], cur[1]), (b[0], b[1]), (cur[2], cur[3]), (b[2], b[3])),
                        ((cur[0], cur[1]), (b[2], b[3]), (cur[2], cur[3]), (b[0], b[1])),
                        ((cur[2], cur[3]), (b[0], b[1]), (cur[0], cur[1]), (b[2], b[3])),
                        ((cur[2], cur[3]), (b[2], b[3]), (cur[0], cur[1]), (b[0], b[1])),
                    ];
                    let mut best_cand: Option<([f64; 4], (f64, f64), (f64, f64))> = None;
                    for (meet_a, meet_b, far_a, far_b) in pairs {
                        let gap = (meet_a.0 - meet_b.0).hypot(meet_a.1 - meet_b.1);
                        if gap > max_gap_px {
                            continue;
                        }
                        let new_len = (far_b.0 - far_a.0).hypot(far_b.1 - far_a.1);
                        let b_len = (b[2] - b[0]).hypot(b[3] - b[1]);
                        // Must actually extend (not fold back on top of itself)
                        if new_len < cur_len.max(b_len) + b_len.min(cur_len) * 0.45 {
                            continue;
                        }
                        // Every point in the chain must lie within max_dev_px of the new chord
                        let dev_ok = chain_pts
                            .iter()
                            .copied()
                            .chain([meet_b, far_b])
                            .all(|p| point_to_line_dist(p, far_a, far_b) <= max_dev_px);
                        if dev_ok {
                            best_cand = Some(([far_a.0, far_a.1, far_b.0, far_b.1], meet_b, far_b));
                            break;
                        }
                    }
                    if let Some((merged_seg, mb, fb)) = best_cand {
                        used[j] = true;
                        cur = merged_seg;
                        chain_pts.push(mb);
                        chain_pts.push(fb);
                        grew = true;
                        changed = true;
                    }
                }
            }
            next.push(cur);
        }
        work = next;
        if !changed {
            break;
        }
    }
    work
}

fn keep_connected_short_segments(
    short_cands: &[[f64; 4]],
    anchor_segs: &[[f64; 4]],
    touch_tol_px: f64,
) -> Vec<[f64; 4]> {
    if short_cands.is_empty() || anchor_segs.is_empty() {
        return Vec::new();
    }
    let dist_pt_seg = |px: f64, py: f64, s: &[f64; 4]| -> f64 {
        let (dx, dy) = (s[2] - s[0], s[3] - s[1]);
        let len_sq = dx * dx + dy * dy;
        if len_sq < 1e-6 {
            (px - s[0]).hypot(py - s[1])
        } else {
            let t = (((px - s[0]) * dx + (py - s[1]) * dy) / len_sq).clamp(0.0, 1.0);
            (px - (s[0] + t * dx)).hypot(py - (s[1] + t * dy))
        }
    };
    let pt_near_anchor = |px: f64, py: f64| -> bool {
        anchor_segs.iter().any(|s| dist_pt_seg(px, py, s) <= touch_tol_px)
    };

    // Preserve short door jambs, wall returns, small pilasters & closed chimneys:
    // iteratively prune short segments that have a dangling endpoint (not touching
    // any long anchor or any remaining short segment), then keep only components
    // connected to a long wall OR forming a substantial closed loop (>= 16 px).
    let n = short_cands.len();
    let mut alive = vec![true; n];
    let short_tol = (touch_tol_px * 0.9).min(3.4);

    let mut changed = true;
    while changed {
        changed = false;
        for i in 0..n {
            if !alive[i] {
                continue;
            }
            let s = short_cands[i];
            let end_ok = |px: f64, py: f64| -> bool {
                if pt_near_anchor(px, py) {
                    return true;
                }
                for j in 0..n {
                    if j != i && alive[j] && dist_pt_seg(px, py, &short_cands[j]) <= short_tol {
                        return true;
                    }
                }
                false
            };
            if !end_ok(s[0], s[1]) || !end_ok(s[2], s[3]) {
                alive[i] = false;
                changed = true;
            }
        }
    }

    // Group remaining short segments into connected components and verify each
    // component either touches a long wall or has total perimeter >= 16 px.
    let mut visited = vec![false; n];
    let mut kept = Vec::new();
    for start in 0..n {
        if !alive[start] || visited[start] {
            continue;
        }
        let mut comp = vec![start];
        visited[start] = true;
        let mut head = 0;
        let mut touches_long = false;
        let mut total_len = 0.0;
        while head < comp.len() {
            let cur = comp[head];
            head += 1;
            let sc = short_cands[cur];
            total_len += (sc[2] - sc[0]).hypot(sc[3] - sc[1]);
            if !touches_long && (pt_near_anchor(sc[0], sc[1]) || pt_near_anchor(sc[2], sc[3])) {
                touches_long = true;
            }
            for nxt in 0..n {
                if !alive[nxt] || visited[nxt] {
                    continue;
                }
                let sn = short_cands[nxt];
                let linked = dist_pt_seg(sc[0], sc[1], &sn) <= short_tol
                    || dist_pt_seg(sc[2], sc[3], &sn) <= short_tol
                    || dist_pt_seg(sn[0], sn[1], &sc) <= short_tol
                    || dist_pt_seg(sn[2], sn[3], &sc) <= short_tol;
                if linked {
                    visited[nxt] = true;
                    comp.push(nxt);
                }
            }
        }
        if touches_long || total_len >= 16.0 {
            for idx in comp {
                kept.push(short_cands[idx]);
            }
        }
    }
    kept
}

fn split_at_tjunctions(segments: &[[f64; 4]], tol_px: f64, min_piece_px: f64) -> Vec<[f64; 4]> {
    if segments.len() < 2 {
        return segments.to_vec();
    }
    let mut endpoints = Vec::with_capacity(segments.len() * 2);
    for (idx, &[x1, y1, x2, y2]) in segments.iter().enumerate() {
        let ang = normalize_angle_deg(x2 - x1, y2 - y1);
        endpoints.push((x1, y1, ang, idx));
        endpoints.push((x2, y2, ang, idx));
    }

    let mut result = Vec::with_capacity(segments.len());
    for (idx, &[x1, y1, x2, y2]) in segments.iter().enumerate() {
        let (dx, dy) = (x2 - x1, y2 - y1);
        let seg_len = dx.hypot(dy);
        if seg_len < min_piece_px * 2.0 {
            result.push([x1, y1, x2, y2]);
            continue;
        }
        let (ux, uy) = (dx / seg_len, dy / seg_len);
        let seg_ang = normalize_angle_deg(dx, dy);

        let mut split_ts = Vec::new();
        for &(px, py, p_ang, p_idx) in &endpoints {
            if p_idx == idx || angle_diff_deg(seg_ang, p_ang) < 15.0 {
                continue;
            }
            let t = (px - x1) * ux + (py - y1) * uy;
            if t <= min_piece_px || t >= seg_len - min_piece_px {
                continue;
            }
            let perp = ((px - x1) * (-uy) + (py - y1) * ux).abs();
            if perp <= tol_px {
                split_ts.push(t);
            }
        }

        if split_ts.is_empty() {
            result.push([x1, y1, x2, y2]);
            continue;
        }

        split_ts.sort_by(f64::total_cmp);
        let mut clustered = vec![split_ts[0]];
        for &t in &split_ts[1..] {
            let last = clustered.last_mut().unwrap();
            if t - *last > min_piece_px {
                clustered.push(t);
            } else {
                *last = (*last + t) * 0.5;
            }
        }
        let mut cuts = Vec::with_capacity(clustered.len() + 2);
        cuts.push(0.0);
        cuts.extend(clustered);
        cuts.push(seg_len);

        for pair in cuts.windows(2) {
            if pair[1] - pair[0] >= min_piece_px {
                result.push([
                    x1 + ux * pair[0],
                    y1 + uy * pair[0],
                    x1 + ux * pair[1],
                    y1 + uy * pair[1],
                ]);
            }
        }
    }
    result
}

/// Vectorize a loaded PDF or raster image into clean line segments and circles.
pub fn vectorize_document(
    doc: &LoadedDocument,
    texts: &[DetectedText],
    mode: VectorMode,
    min_line_length_px: f64,
    threshold_sensitivity: f64,
    detect_circles_flag: bool,
    merge_tolerance_px: f64,
) -> (Vec<VectorSegment>, Vec<VectorCircle>, VectorMode) {
    let mut effective_mode = match mode {
        VectorMode::Auto => {
            if doc.file_type == "pdf_vector" && doc.pdf_segments.len() >= 4 {
                VectorMode::PdfVector
            } else {
                VectorMode::Skeleton
            }
        }
        other => other,
    };

    let mut circles = Vec::new();
    let (merged, source_tag): (Vec<[f64; 4]>, &'static str) =
        if effective_mode == VectorMode::PdfVector && !doc.pdf_segments.is_empty() {
            let raw: Vec<[f64; 4]> = doc.pdf_segments.iter().map(|s| [s.x1, s.y1, s.x2, s.y2]).collect();
            let m = merge_collinear_segments(
                &raw,
                (min_line_length_px * 0.5).max(5.0),
                1.5,
                (merge_tolerance_px * 0.4).max(1.0).min(2.0),
                (merge_tolerance_px * 0.7).max(2.5),
            );
            (m, "pdf_vector")
        } else {
            let binary_raw = binarize_drawing(&doc.gray, threshold_sensitivity);
            let binary = remove_text_components(&binary_raw, texts, 3.0);

            if detect_circles_flag {
                circles = detect_circles(&binary, (min_line_length_px * 0.8).max(12.0));
            }

            let (raw, tag) = match effective_mode {
                VectorMode::Contours => (extract_contour_segments(&binary, 1.1), "contours"),
                _ => {
                    effective_mode = VectorMode::Skeleton;
                    let skel = thin_zhang_suen(&binary, 40);
                    (trace_skeleton_polylines(&skel, 1.05), "skeleton")
                }
            };

            // Keep perpendicular tolerance tight (<= 1.6 px) so parallel double walls
            // never collapse, while allowing 3.2° / 4 px collinear merge so slanted walls stay continuous!
            let perp_tol = (merge_tolerance_px * 0.42).max(1.1).min(1.6);
            let gap_tol = (merge_tolerance_px * 1.25).max(3.0).min(4.5);
            let mut m = merge_collinear_segments(&raw, min_line_length_px, 3.2, perp_tol, gap_tol);
            if !circles.is_empty() {
                m.retain(|&seg| !circles.iter().any(|c| segment_lies_on_circle(seg, c)));
            }
            (m, tag)
        };

    let segments = merged
        .into_iter()
        .enumerate()
        .map(|(idx, [x1, y1, x2, y2])| {
            let len = (x2 - x1).hypot(y2 - y1);
            VectorSegment {
                id: format!("seg_{idx}"),
                x1: (x1 * 100.0).round() / 100.0,
                y1: (y1 * 100.0).round() / 100.0,
                x2: (x2 * 100.0).round() / 100.0,
                y2: (y2 * 100.0).round() / 100.0,
                length_px: (len * 100.0).round() / 100.0,
                angle_deg: normalize_angle_deg(x2 - x1, y2 - y1),
                layer: "MURI".to_string(),
                source: source_tag.to_string(),
                enabled: true,
            }
        })
        .collect();

    (segments, circles, effective_mode)
}
