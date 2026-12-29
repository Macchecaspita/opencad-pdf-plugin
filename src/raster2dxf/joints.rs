// SPDX-License-Identifier: GPL-3.0-only
//! The faces of the walls made whole: a line that stops and starts again is
//! one, ends that all but meet do meet, and what sticks out past a corner goes.

use crate::raster2dxf::preprocess::GrayImage;
use crate::raster2dxf::{angle_diff_deg, normalize_angle_deg, sheet, VectorSegment};

/// A level or upright line: where it is, from where to where.
#[derive(Clone, Copy, Debug)]
struct Line {
    of: usize,
    up: bool,
    pos: f64,
    lo: f64,
    hi: f64,
}

fn line(of: usize, s: &VectorSegment, tol: f64) -> Option<Line> {
    let up = angle_diff_deg(s.angle_deg, 90.0) <= tol;
    if !s.enabled || (!up && angle_diff_deg(s.angle_deg, 0.0) > tol) {
        return None;
    }
    let (a, b, pos) = if up { (s.y1, s.y2, (s.x1 + s.x2) * 0.5) } else { (s.x1, s.x2, (s.y1 + s.y2) * 0.5) };
    Some(Line { of, up, pos, lo: a.min(b), hi: a.max(b) })
}

fn put(s: &mut VectorSegment, l: &Line) {
    (s.x1, s.y1, s.x2, s.y2) = if l.up { (l.pos, l.lo, l.pos, l.hi) } else { (l.lo, l.pos, l.hi, l.pos) };
    s.length_px = l.hi - l.lo;
    s.angle_deg = normalize_angle_deg(s.x2 - s.x1, s.y2 - s.y1);
}

fn walls(segs: &[VectorSegment]) -> Vec<Line> {
    segs.iter().enumerate().filter(|(_, s)| s.layer == "MURI").filter_map(|(i, s)| line(i, s, 1.5)).collect()
}

fn holes(segs: &[VectorSegment]) -> Vec<Line> {
    segs.iter().enumerate().filter(|(_, s)| s.id.starts_with("apertura_")).filter_map(|(i, s)| line(i, s, 1.5)).collect()
}

/// Whether the end `e` of `l` is met by another line.
fn met(l: &Line, e: f64, all: &[Line]) -> bool {
    all.iter().any(|o| {
        o.of != l.of
            && if o.up == l.up {
                (o.pos - l.pos).abs() <= 1.5 && o.lo <= e + 1.5 && o.hi >= e - 1.5
            } else {
                (o.pos - e).abs() <= 1.5 && o.lo <= l.pos + 1.5 && o.hi >= l.pos - 1.5
            }
    })
}

/// Close the lines of the walls. `z`: how large the sheet is drawn.
pub fn close(segs: &mut Vec<VectorSegment>, gray: &GrayImage, z: f64) -> usize {
    let mut done = 0;
    let ink = |up: bool, t: f64, r: f64| {
        (-2..=2).any(|d| {
            let (x, y) = if up { (r + d as f64, t) } else { (t, r + d as f64) };
            x >= 0.0 && y >= 0.0 && (x as usize) < gray.w && (y as usize) < gray.h && gray.get(x as usize, y as usize) < 185
        })
    };
    let drawn = |up: bool, pos: f64, a: f64, b: f64| {
        let n = (b - a).abs().ceil().max(1.0) as usize;
        (0..=n).filter(|i| ink(up, a + (b - a) * *i as f64 / n as f64, pos)).count() as f64 / (n + 1) as f64
    };
    // 0. The glass of a window that runs on inside the wall beside it.
    let (w, h) = (walls(segs), holes(segs));
    let face = |l: &Line, side: f64| {
        w.iter().any(|o| o.up == l.up && (4.0 * z..=26.0 * z).contains(&((o.pos - l.pos) * side)) && o.hi.min(l.hi) - o.lo.max(l.lo) >= (l.hi - l.lo) * 0.6)
    };
    let glass: Vec<usize> = w
        .iter()
        .filter(|l| {
            l.hi - l.lo <= 70.0 * z
                && face(l, 1.0)
                && face(l, -1.0)
                && h.iter().any(|o| o.up == l.up && (o.pos - l.pos).abs() <= 3.5 * z && ((o.lo - l.hi).abs() <= 8.0 * z || (o.hi - l.lo).abs() <= 8.0 * z))
        })
        .map(|l| l.of)
        .collect();
    for i in glass.into_iter().rev() {
        segs.remove(i);
    }
    // 1. A thin line that joins two loose ends of walls is a wall too.
    for _ in 0..2 {
        let (w, h) = (walls(segs), holes(segs));
        let all: Vec<Line> = w.iter().chain(&h).copied().collect();
        // Loose ends: where they are, and which way the wall goes.
        let loose: Vec<[f64; 2]> = w
            .iter()
            .filter(|l| l.hi - l.lo >= 12.0 * z)
            .flat_map(|l| [l.lo, l.hi].map(|e| (*l, e)))
            .filter(|(l, e)| !met(l, *e, &all))
            .map(|(l, e)| if l.up { [l.pos, e] } else { [e, l.pos] })
            .collect();
        let touches = |p: [f64; 2]| all.iter().any(|o| {
            let (t, r) = if o.up { (p[1], p[0]) } else { (p[0], p[1]) };
            (r - o.pos).abs() <= 5.0 * z && t >= o.lo - 5.0 * z && t <= o.hi + 5.0 * z
        });
        let mut turned = Vec::new();
        for (i, s) in segs.iter().enumerate().filter(|(_, s)| s.layer == sheet::LAYER && s.source != "hatch" && s.length_px >= 7.0 * z) {
            let Some(mut l) = line(i, s, 4.0) else { continue };
            let end = |e: f64| if l.up { [l.pos, e] } else { [e, l.pos] };
            let near = |p: [f64; 2]| {
                loose
                    .iter()
                    .copied()
                    .filter(|q| (p[0] - q[0]).abs().max((p[1] - q[1]).abs()) <= 7.0 * z)
                    .min_by(|a, b| (a[0] - p[0]).hypot(a[1] - p[1]).total_cmp(&(b[0] - p[0]).hypot(b[1] - p[1])))
            };
            let (a, b) = (near(end(l.lo)), near(end(l.hi)));
            if (a.is_none() && b.is_none()) || (a.is_none() && !touches(end(l.lo))) || (b.is_none() && !touches(end(l.hi))) {
                continue;
            }
            if drawn(l.up, l.pos, l.lo, l.hi) < 0.8 {
                continue;
            }
            let k = usize::from(!l.up);
            let t = usize::from(l.up);
            let of: Vec<f64> = [a, b].iter().flatten().map(|p| p[k]).collect();
            l.pos = of.iter().sum::<f64>() / of.len() as f64;
            if let Some(p) = a { l.lo = p[t] }
            if let Some(p) = b { l.hi = p[t] }
            if l.hi - l.lo >= 4.0 {
                turned.push(l);
            }
        }
        if turned.is_empty() {
            break;
        }
        for l in turned {
            let s = &mut segs[l.of];
            put(s, &l);
            s.layer = "MURI".to_string();
            s.source = "weight".into();
            s.id = format!("tratto_chiuso_{}", l.of);
            done += 1;
        }
    }
    // A face missing between a loose end and another, or an opening.
    let (w, h) = (walls(segs), holes(segs));
    let all: Vec<Line> = w.iter().chain(&h).copied().collect();
    let at = |l: &Line, e: f64| if l.up { [l.pos, e] } else { [e, l.pos] };
    let loose: Vec<[f64; 2]> = w
        .iter()
        .filter(|l| l.hi - l.lo >= 12.0 * z)
        .flat_map(|l| [l.lo, l.hi].map(|e| (*l, e)))
        .filter(|(l, e)| !met(l, *e, &all))
        .map(|(l, e)| at(&l, e))
        .collect();
    let mut ends = loose.clone();
    ends.extend(h.iter().flat_map(|l| [at(l, l.lo), at(l, l.hi)]));
    let mut new: Vec<Line> = Vec::new();
    for p in &loose {
        for q in &ends {
            for up in [true, false] {
                let (r, t) = if up { (0, 1) } else { (1, 0) };
                let (a, b) = (p[t].min(q[t]), p[t].max(q[t]));
                if (p[r] - q[r]).abs() > 3.5 * z || !(5.0 * z..=100.0 * z).contains(&(b - a)) {
                    continue;
                }
                let l = Line { of: usize::MAX, up, pos: q[r], lo: a, hi: b };
                let known: f64 = all
                    .iter()
                    .chain(&new)
                    .filter(|o| o.up == up && (o.pos - l.pos).abs() <= 3.5 * z)
                    .map(|o| (o.hi.min(b) - o.lo.max(a)).max(0.0))
                    .sum();
                if known <= 3.0 * z && drawn(up, l.pos, a, b) >= 0.9 {
                    new.push(l);
                }
            }
        }
    }
    for (n, l) in new.iter().enumerate() {
        let mut s = VectorSegment {
            id: format!("tratto_unito_{n}"),
            x1: 0.0,
            y1: 0.0,
            x2: 0.0,
            y2: 0.0,
            length_px: 0.0,
            angle_deg: 0.0,
            layer: "MURI".to_string(),
            source: "weight".into(),
            enabled: true,
        };
        put(&mut s, l);
        segs.push(s);
        done += 1;
    }
    // 2. The same line on both sides of a hole that is no opening.
    let mut w = walls(segs);
    let h = holes(segs);
    for i in 0..w.len() {
        let l = w[i];
        let next = (0..w.len())
            .filter(|&j| j != i && w[j].up == l.up && (w[j].pos - l.pos).abs() <= 2.5 * z && w[j].lo > l.hi + 0.5)
            .min_by(|&a, &b| w[a].lo.total_cmp(&w[b].lo));
        let Some(j) = next else { continue };
        let (a, b) = (l.hi, w[j].lo);
        let hole = b - a;
        if hole > 80.0 * z {
            continue;
        }
        let opening = h.iter().any(|o| o.up == l.up && (o.pos - l.pos).abs() <= 30.0 * z && o.lo < b - 2.0 && o.hi > a + 2.0);
        // Two walls may end there, square to it: then it is a passage.
        let sides = w.iter().filter(|o| o.up != l.up && o.lo <= l.pos + 2.0 && o.hi >= l.pos - 2.0 && ((o.pos - a).abs() <= 2.0 || (o.pos - b).abs() <= 2.0)).count();
        if opening || !(hole <= 5.0 * z || drawn(l.up, l.pos, a, b) >= if sides >= 2 { 0.95 } else { 0.85 }) {
            continue;
        }
        w[i].hi = b;
        put(&mut segs[l.of], &w[i]);
        done += 1;
    }
    // Up to the opening it is cut by.
    for l in walls(segs) {
        let mut n = l;
        for o in h.iter().filter(|o| o.up == l.up && (o.pos - l.pos).abs() <= 2.5 * z) {
            if (0.5..=9.0 * z).contains(&(l.lo - o.hi)) { n.lo = o.hi }
            if (0.5..=9.0 * z).contains(&(o.lo - l.hi)) { n.hi = o.lo }
        }
        if (n.lo, n.hi) != (l.lo, l.hi) {
            put(&mut segs[l.of], &n);
            done += 1;
        }
    }
    // 3. Corners: ends that stop short of a wall, or go past it.
    for _ in 0..2 {
        let w = walls(segs);
        let all: Vec<Line> = w.iter().copied().chain(holes(segs)).collect();
        for l in &w {
            let mut n = *l;
            for low in [true, false] {
                let (e, way) = if low { (l.lo, -1.0) } else { (l.hi, 1.0) };
                if met(l, e, &all) {
                    continue;
                }
                let cross = w
                    .iter()
                    .filter(|o| o.up != l.up && o.hi - o.lo >= 8.0 * z && o.lo <= l.pos + 9.0 * z && o.hi >= l.pos - 9.0 * z)
                    .map(|o| (o.pos, (o.pos - e) * way, o.lo <= l.pos + 1.5 && o.hi >= l.pos - 1.5))
                    .filter(|(_, d, on)| if *on { (-9.0 * z..=10.0 * z).contains(d) } else { (-4.0 * z..=9.0 * z).contains(d) })
                    .min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()));
                if let Some((pos, ..)) = cross {
                    if low { n.lo = pos } else { n.hi = pos }
                }
            }
            if (n.lo, n.hi) != (l.lo, l.hi) && n.hi - n.lo >= 2.0 {
                put(&mut segs[l.of], &n);
                done += 1;
            }
        }
    }
    // 4. Treads are as long as their flight.
    let steps: Vec<Line> = segs.iter().enumerate().filter(|(_, s)| s.layer == "SCALE").filter_map(|(i, s)| line(i, s, 3.0)).collect();
    for l in &steps {
        let mut by: Vec<&Line> = steps.iter().filter(|o| o.up == l.up && (o.pos - l.pos).abs() <= 75.0 * z && o.lo < l.hi && o.hi > l.lo && o.hi - o.lo >= (l.hi - l.lo) * 0.9).collect();
        if by.len() < 5 {
            continue;
        }
        by.sort_by(|a, b| a.lo.total_cmp(&b.lo));
        let lo = by[by.len() / 2].lo;
        by.sort_by(|a, b| a.hi.total_cmp(&b.hi));
        let hi = by[by.len() / 2].hi;
        let agree = by.iter().filter(|o| (o.lo - lo).abs() <= 3.0 * z && (o.hi - hi).abs() <= 3.0 * z).count();
        let mut n = *l;
        if agree < 4 || l.hi - l.lo < (hi - lo) * 0.4 || hi - lo < 20.0 {
            continue;
        }
        if n.lo > lo + 0.5 && n.lo < lo + (hi - lo) * 0.6 && drawn(l.up, l.pos, lo, n.lo) >= 0.6 { n.lo = lo }
        if n.hi < hi - 0.5 && n.hi > hi - (hi - lo) * 0.6 && drawn(l.up, l.pos, n.hi, hi) >= 0.6 { n.hi = hi }
        if (n.lo, n.hi) != (l.lo, l.hi) {
            put(&mut segs[l.of], &n);
            done += 1;
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(layer: &str, x1: f64, y1: f64, x2: f64, y2: f64) -> VectorSegment {
        VectorSegment {
            id: format!("{layer}{x1}{y1}"),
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
    fn broken_faces_are_made_whole_and_passages_stay() {
        let mut g = GrayImage::new(400, 300, 255);
        for x in 40..=150 {
            g.set(x, 50, 10);
        }
        for y in 50..=90 {
            g.set(150, y, 10);
        }
        let mut segs = vec![
            seg("MURI", 40.0, 50.0, 80.0, 50.0),
            seg("MURI", 95.0, 50.0, 146.0, 50.0),
            // The step at the end is thin, and hangs from two loose ends.
            seg("CARTIGLIO", 150.0, 52.0, 150.0, 88.0),
            seg("MURI", 153.0, 90.0, 220.0, 90.0),
            // An empty passage.
            seg("MURI", 250.0, 90.0, 300.0, 90.0),
        ];
        close(&mut segs, &g, 1.0);
        let w = walls(&segs);
        let on = |up: bool, pos: f64, lo: f64, hi: f64| w.iter().any(|l| l.up == up && (l.pos - pos).abs() < 4.0 && l.lo <= lo + 4.0 && l.hi >= hi - 4.0);
        assert!(on(false, 50.0, 40.0, 95.0), "{w:?}");
        assert!(on(true, 150.0, 50.0, 90.0), "{w:?}");
        assert!(!w.iter().any(|l| !l.up && l.lo < 230.0 && l.hi > 240.0), "{w:?}");
    }
}