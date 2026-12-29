// SPDX-License-Identifier: GPL-3.0-only
//! Furniture and sanitary ware: what is drawn inside a room, on its own or
//! against a wall. Its lines are followed again on the ink, whole, and go on a
//! layer of their own.

use crate::raster2dxf::preprocess::{connected_components_8, make_ink_mask, GrayImage};
use crate::raster2dxf::vectorizer::{thin_zhang_suen, trace_skeleton_polylines};
use crate::raster2dxf::{angle_diff_deg, normalize_angle_deg, sheet, VectorCircle, VectorSegment};

pub const LAYER: &str = "ARREDI";

type Rect = [f64; 4];

fn rect(s: &VectorSegment) -> Rect {
    [s.x1.min(s.x2), s.y1.min(s.y2), s.x1.max(s.x2), s.y1.max(s.y2)]
}

/// How far apart two boxes are.
fn apart(a: &Rect, b: &Rect) -> f64 {
    (a[0] - b[2]).max(b[0] - a[2]).max(0.0).hypot((a[1] - b[3]).max(b[1] - a[3]).max(0.0))
}

fn building(s: &VectorSegment) -> bool {
    s.enabled && matches!(s.layer.as_str(), "MURI" | "FINESTRE" | "PORTE")
}

/// Treads: many of them side by side.
fn stairs(segs: &[VectorSegment]) -> Vec<bool> {
    let of: Vec<usize> = (0..segs.len()).filter(|&i| segs[i].enabled && segs[i].layer == "SCALE").collect();
    let mut out = vec![false; segs.len()];
    for &i in &of {
        let c = |s: &VectorSegment| [(s.x1 + s.x2) * 0.5, (s.y1 + s.y2) * 0.5];
        let near = of
            .iter()
            .filter(|&&j| {
                let (a, b) = (c(&segs[i]), c(&segs[j]));
                angle_diff_deg(segs[i].angle_deg, segs[j].angle_deg) <= 4.0
                    && (a[0] - b[0]).hypot(a[1] - b[1]) <= 130.0
                    && segs[j].length_px.min(segs[i].length_px) >= segs[j].length_px.max(segs[i].length_px) * 0.7
            })
            .count();
        out[i] = near >= 5;
    }
    // And what lies among them.
    let steps: Vec<Rect> = of.iter().filter(|&&i| out[i]).map(|&i| rect(&segs[i])).collect();
    for &i in &of {
        if !out[i] {
            out[i] = steps.iter().filter(|s| apart(s, &rect(&segs[i])) <= 6.0).count() >= 2;
        }
    }
    out
}

/// Follow the furniture on the ink. `aside`: boxes of writing. Returns how
/// many pieces were found.
pub fn collect(segs: &mut Vec<VectorSegment>, circles: &[VectorCircle], gray: &GrayImage, aside: &[Rect]) -> usize {
    let (w, h) = (gray.w, gray.h);
    let walls: Vec<Rect> = segs.iter().filter(|s| building(s)).map(rect).collect();
    if walls.len() < 8 {
        return 0;
    }
    let mut ink = make_ink_mask(gray).data;
    // Rub out the building, the stairs, the axes and the writing. Of the
    // walls it is remembered where they were.
    let mut wall = vec![false; w * h];
    let treads = stairs(segs);
    let square = |s: &VectorSegment| angle_diff_deg(s.angle_deg, 90.0) <= 3.0 || angle_diff_deg(s.angle_deg, 0.0) <= 3.0;
    let loose: Vec<(Rect, bool)> = segs
        .iter()
        .filter(|s| s.enabled && s.layer == sheet::LAYER && square(s))
        .map(|s| (rect(s), angle_diff_deg(s.angle_deg, 90.0) <= 3.0))
        .collect();
    let holes: Vec<Rect> = segs.iter().filter(|s| s.enabled && s.id.starts_with("apertura_")).map(rect).collect();
    // The axis of an opening goes across it; a dashed one is many in a row.
    let is_axis = |s: &VectorSegment| {
        if !s.enabled || s.layer != sheet::LAYER || !square(s) {
            return false;
        }
        let (a, up) = (rect(s), angle_diff_deg(s.angle_deg, 90.0) <= 3.0);
        let k = usize::from(!up);
        s.length_px >= 110.0
            || (s.length_px >= 22.0 && holes.iter().any(|h| h[k + 2] - h[k] > 8.0 && a[k] > h[k] && a[k] < h[k + 2] && a[1 - k] < h[1 - k] - 3.0 && a[3 - k] > h[1 - k] + 3.0))
            || loose.iter().filter(|(b, u)| *u == up && (b[k] - a[k]).abs() <= 2.5 && (b[1 - k] - a[1 - k]).abs() <= 400.0).count() >= 5
    };
    let axes: Vec<bool> = segs.iter().map(is_axis).collect();
    for ((s, tread), axis) in segs.iter().zip(&treads).zip(axes) {
        let built = building(s);
        if !(built || axis || *tread) {
            continue;
        }
        let r = if built { 4i64 } else { 3 };
        let n = s.length_px.ceil().max(1.0) as usize;
        for i in 0..=n {
            let f = i as f64 / n as f64;
            let (x, y) = ((s.x1 + (s.x2 - s.x1) * f).round() as i64, (s.y1 + (s.y2 - s.y1) * f).round() as i64);
            for v in (y - r).max(0)..=(y + r).min(h as i64 - 1) {
                for u in (x - r).max(0)..=(x + r).min(w as i64 - 1) {
                    ink[v as usize * w + u as usize] = 0;
                    wall[v as usize * w + u as usize] |= built;
                }
            }
        }
    }
    for t in aside {
        for y in (t[1] - 3.0).max(0.0) as usize..=((t[3] + 3.0).max(0.0) as usize).min(h - 1) {
            for x in (t[0] - 3.0).max(0.0) as usize..=((t[2] + 3.0).max(0.0) as usize).min(w - 1) {
                ink[y * w + x] = 0;
            }
        }
    }
    let (labels, stats) = connected_components_8(&ink, w, h);
    // Pieces that all but touch are one.
    let mut boxes: Vec<(usize, Rect)> = stats
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, s)| s.area >= 8 && s.w.max(s.h) <= 230)
        .map(|(i, s)| (i, [s.x as f64, s.y as f64, (s.x + s.w) as f64, (s.y + s.h) as f64]))
        .collect();
    let size = |b: &Rect| (b[2] - b[0]) * (b[3] - b[1]);
    boxes.sort_by(|a, b| size(&b.1).total_cmp(&size(&a.1)));
    let both = |a: &Rect, b: &Rect| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
    // Close, and one thing with it: not a row of things.
    let fits = |b: &Rect, all: &Rect| {
        let u = both(all, b);
        apart(b, all) <= 3.0 && (u[2] - u[0]).max(u[3] - u[1]) <= 130.0
            || apart(b, all) <= 7.5 && size(&u) <= size(all) * 1.5 + 200.0 && (u[2] - u[0]).max(u[3] - u[1]) <= 130.0
    };
    let mut seen = vec![false; boxes.len()];
    let mut found: Vec<(Rect, Vec<u32>)> = Vec::new();
    for i in 0..boxes.len() {
        if seen[i] || stats[boxes[i].0].area < 40 {
            continue;
        }
        seen[i] = true;
        let mut all = boxes[i].1;
        let mut ids = vec![boxes[i].0 as u32];
        while let Some(j) = (0..boxes.len()).find(|&j| !seen[j] && fits(&boxes[j].1, &all)) {
            seen[j] = true;
            let b = boxes[j].1;
            all = both(&all, &b);
            ids.push(boxes[j].0 as u32);
        }
        found.push((all, ids));
    }
    let open: Vec<Rect> = segs.iter().filter(|s| s.enabled && matches!(s.layer.as_str(), "FINESTRE" | "PORTE")).map(rect).collect();
    found.retain(|(b, ids)| {
        let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
        let c = [(b[0] + b[2]) * 0.5, (b[1] + b[3]) * 0.5];
        if bw.min(bh) < 16.0 || bw.max(bh) < 24.0 || bw.max(bh) > 230.0 {
            return false;
        }
        // In a room: a wall on every side.
        let room = [[-1.0, 0.0], [1.0, 0.0], [0.0, -1.0], [0.0, 1.0]].iter().all(|d: &[f64; 2]| {
            walls.iter().any(|r| {
                if d[0] != 0.0 {
                    r[1] <= c[1] && r[3] >= c[1] && (r[0] - c[0]) * d[0] > 0.0
                } else {
                    r[0] <= c[0] && r[2] >= c[0] && (r[1] - c[1]) * d[1] > 0.0
                }
            })
        });
        // Against a wall, or too large for a number.
        let leans = walls.iter().any(|r| apart(r, b) <= 7.0);
        let round = circles.iter().any(|o| o.enabled && (c[0] - o.cx).hypot(c[1] - o.cy) <= o.r);
        // The leaf of a door that was not told.
        let leaf = open.iter().any(|r| apart(r, b) <= 6.0);
        if !room || round || leaf || !(leans || bw.min(bh) >= 60.0) {
            return false;
        }
        // It closes something in, with the wall it leans on.
        let (x0, y0) = ((b[0] - 8.0).max(0.0) as usize, (b[1] - 8.0).max(0.0) as usize);
        let (x1, y1) = ((b[2] as usize + 8).min(w - 1), (b[3] as usize + 8).min(h - 1));
        let (cw, ch) = (x1 - x0 + 1, y1 - y0 + 1);
        let drawn = |x: usize, y: usize| {
            let i = (y + y0) * w + x + x0;
            wall[i] || ids.contains(&labels[i])
        };
        // Small breaks in the line do not open it.
        let near: Vec<bool> = (0..ch)
            .flat_map(|y| (0..cw).map(move |x| (x, y)))
            .map(|(x, y)| (y.saturating_sub(2)..=(y + 2).min(ch - 1)).any(|v| (x.saturating_sub(2)..=(x + 2).min(cw - 1)).any(|u| drawn(u, v))))
            .collect();
        let shut = |x: usize, y: usize| near[y * cw + x];
        let mut out = vec![false; cw * ch];
        let mut next: Vec<(usize, usize)> = (0..cw).flat_map(|x| [(x, 0), (x, ch - 1)]).chain((0..ch).flat_map(|y| [(0, y), (cw - 1, y)])).collect();
        while let Some((x, y)) = next.pop() {
            if out[y * cw + x] || shut(x, y) {
                continue;
            }
            out[y * cw + x] = true;
            if x > 0 { next.push((x - 1, y)) }
            if y > 0 { next.push((x, y - 1)) }
            if x + 1 < cw { next.push((x + 1, y)) }
            if y + 1 < ch { next.push((x, y + 1)) }
        }
        // Back by as much as the breaks were closed.
        let inside = |x: usize, y: usize| {
            !drawn(x, y) && (y.saturating_sub(2)..=(y + 2).min(ch - 1)).all(|v| (x.saturating_sub(2)..=(x + 2).min(cw - 1)).all(|u| !out[v * cw + u]))
        };
        let held = (0..ch).flat_map(|y| (0..cw).map(move |x| (x, y))).filter(|&(x, y)| inside(x, y)).count();
        held as f64 >= bw * bh * 0.2
    });
    // A short flight of stairs is no furniture: three steps alike, well apart.
    found.retain(|(b, _)| {
        let of: Vec<usize> = (0..segs.len())
            .filter(|&i| segs[i].enabled && (segs[i].layer == "SCALE" || segs[i].layer == sheet::LAYER))
            .filter(|&i| square(&segs[i]) && segs[i].length_px >= 28.0 && apart(&rect(&segs[i]), b) <= 0.0)
            .collect();
        for &i in &of {
            let k = usize::from(angle_diff_deg(segs[i].angle_deg, 90.0) > 3.0);
            let r = rect(&segs[i]);
            let mut row: Vec<(f64, usize)> = of
                .iter()
                .map(|&j| (rect(&segs[j]), j))
                .filter(|(o, j)| angle_diff_deg(segs[*j].angle_deg, segs[i].angle_deg) <= 3.0 && (o[1 - k] - r[1 - k]).abs() <= 5.0 && (o[3 - k] - r[3 - k]).abs() <= 5.0)
                .map(|(o, j)| (o[k], j))
                .collect();
            row.sort_by(|a, b| a.0.total_cmp(&b.0));
            let gaps: Vec<f64> = row.windows(2).map(|w| w[1].0 - w[0].0).collect();
            let even = gaps.iter().all(|g| *g >= 8.0 && *g <= 45.0 && (g - gaps[0]).abs() <= 4.0);
            if row.len() >= 3 && even {
                for (_, j) in row {
                    segs[j].layer = "SCALE".to_string();
                }
                return false;
            }
        }
        true
    });
    if found.is_empty() || found.len() > 80 {
        return 0;
    }
    // The old scraps go, the whole lines come.
    segs.retain(|s| {
        !(s.enabled && (s.layer == sheet::LAYER || s.layer == "SCALE") && s.length_px < 110.0)
            || !found.iter().any(|(b, _)| {
                [[s.x1, s.y1], [s.x2, s.y2]].iter().all(|p| p[0] >= b[0] - 6.0 && p[0] <= b[2] + 6.0 && p[1] >= b[1] - 6.0 && p[1] <= b[3] + 6.0)
            })
    });
    for (n, (b, ids)) in found.iter().enumerate() {
        let (x0, y0) = (b[0] as usize, b[1] as usize);
        let (cw, ch) = (b[2] as usize - x0 + 4, b[3] as usize - y0 + 4);
        let mut m = GrayImage::new(cw, ch, 0);
        for y in 0..ch - 4 {
            for x in 0..cw - 4 {
                if ids.contains(&labels[(y + y0) * w + x + x0]) {
                    m.set(x + 2, y + 2, 255);
                }
            }
        }
        let lines = trace_skeleton_polylines(&thin_zhang_suen(&m, 60), 1.4);
        for (i, l) in lines.into_iter().enumerate() {
            let [mut a, mut c, mut e, mut f] = l;
            let whole = (e - a).hypot(f - c) >= 10.0;
            if whole && (e - a).abs() <= 1.6 {
                a = (a + e) * 0.5;
                e = a;
            }
            if whole && (f - c).abs() <= 1.6 {
                c = (c + f) * 0.5;
                f = c;
            }
            // Up to the wall it leans on.
            let (dx, dy) = (x0 as f64 - 2.0, y0 as f64 - 2.0);
            let (mut x1, mut y1, mut x2, mut y2) = (a + dx, c + dy, e + dx, f + dy);
            for r in &walls {
                if y1 == y2 && r[2] - r[0] < 1.0 && y1 >= r[1] && y1 <= r[3] {
                    if (x1 - r[0]).abs() <= 7.0 { x1 = r[0] }
                    if (x2 - r[0]).abs() <= 7.0 { x2 = r[0] }
                }
                if x1 == x2 && r[3] - r[1] < 1.0 && x1 >= r[0] && x1 <= r[2] {
                    if (y1 - r[1]).abs() <= 7.0 { y1 = r[1] }
                    if (y2 - r[1]).abs() <= 7.0 { y2 = r[1] }
                }
            }
            let long = (x2 - x1).hypot(y2 - y1);
            if long < 0.8 {
                continue;
            }
            segs.push(VectorSegment {
                id: format!("arredo_{n}_{i}"),
                x1,
                y1,
                x2,
                y2,
                length_px: long,
                angle_deg: normalize_angle_deg(x2 - x1, y2 - y1),
                layer: LAYER.to_string(),
                source: "furniture".into(),
                enabled: true,
            });
        }
    }
    found.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(layer: &str, x1: f64, y1: f64, x2: f64, y2: f64) -> VectorSegment {
        VectorSegment {
            id: String::new(),
            x1,
            y1,
            x2,
            y2,
            length_px: (x2 - x1).hypot(y2 - y1),
            angle_deg: normalize_angle_deg(x2 - x1, y2 - y1),
            layer: layer.into(),
            source: String::new(),
            enabled: true,
        }
    }

    #[test]
    fn a_basin_by_the_wall_is_furniture_and_a_number_is_not() {
        let mut g = GrayImage::new(400, 300, 255);
        let mut bar = |x0: usize, y0: usize, x1: usize, y1: usize| {
            for y in y0..=y1 {
                for x in x0..=x1 {
                    g.set(x, y, 10);
                }
            }
        };
        let mut segs = Vec::new();
        for (a, b) in [(40.0, 360.0), (52.0, 348.0)] {
            segs.push(seg("MURI", a, a, b, a));
            segs.push(seg("MURI", a, a, a, 300.0 - a));
            segs.push(seg("MURI", b, a, b, 300.0 - a));
            segs.push(seg("MURI", a, 300.0 - a, b, 300.0 - a));
        }
        for s in &segs {
            bar(s.x1 as usize - 1, s.y1 as usize - 1, s.x2 as usize + 1, s.y2 as usize + 1);
        }
        // The basin, from the wall, and a zero in the middle of the room.
        bar(54, 100, 95, 101);
        bar(54, 150, 95, 151);
        bar(94, 100, 95, 151);
        for (x0, y0, x1, y1) in [(200, 130, 218, 131), (200, 158, 218, 159), (200, 130, 201, 159), (217, 130, 218, 159)] {
            bar(x0, y0, x1, y1);
        }
        segs.push(seg("CARTIGLIO", 60.0, 100.0, 90.0, 100.0));
        assert_eq!(collect(&mut segs, &[], &g, &[]), 1);
        assert!(segs.iter().all(|s| s.layer != "CARTIGLIO"));
        let own: Vec<Rect> = segs.iter().filter(|s| s.layer == LAYER).map(rect).collect();
        assert!(own.len() >= 3 && own.iter().all(|r| r[2] < 100.0), "{own:?}");
        assert!(own.iter().any(|r| (r[0] - 52.0).abs() < 0.1), "{own:?}");
    }
}