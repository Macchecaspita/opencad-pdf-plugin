// SPDX-License-Identifier: GPL-3.0-only
//! Hatches: slanted lines side by side at the same distance.
//!
//! Their lines leave the drawing and come back as one area, with the outline
//! they fill and the pattern they are drawn with, so that nothing of a hatch
//! can cross its outline. No size is fixed: all go by the distance between
//! the lines.

use crate::raster2dxf::preprocess::GrayImage;
use crate::raster2dxf::{angle_diff_deg, normalize_angle_deg, VectorSegment};

/// Layer of the hatches.
pub const LAYER: &str = "RETINI";

/// One set of parallel lines: they pass at `base` and every `gap` from there.
#[derive(Debug, Clone)]
pub struct Lines {
    pub angle_deg: f64,
    pub gap: f64,
    pub base: [f64; 2],
}

/// A hatched area in pixels: the outline first, then the holes.
#[derive(Debug, Clone)]
pub struct HatchArea {
    pub rings: Vec<Vec<[f64; 2]>>,
    pub lines: Vec<Lines>,
}

/// Lines of one direction and one distance, taken out of the drawing.
pub struct Group {
    angle: f64,
    gap: f64,
    segs: Vec<VectorSegment>,
}

/// Lines within this of level or upright are walls, steps, tiles.
const SQUARE: f64 = 8.0;

fn slanted(s: &VectorSegment) -> bool {
    angle_diff_deg(s.angle_deg, 0.0) > SQUARE && angle_diff_deg(s.angle_deg, 90.0) > SQUARE
}

/// A segment seen along a direction: `lo..hi` along, `a`, `b` across there.
#[derive(Clone, Copy)]
struct Seen {
    lo: f64,
    hi: f64,
    a: f64,
    b: f64,
}

impl Seen {
    fn new(s: &VectorSegment, angle: f64) -> Self {
        let (sin, cos) = angle.to_radians().sin_cos();
        let p = |x: f64, y: f64| (x * cos + y * sin, y * cos - x * sin);
        let (p, q) = (p(s.x1, s.y1), p(s.x2, s.y2));
        let (p, q) = if p.0 <= q.0 { (p, q) } else { (q, p) };
        Seen { lo: p.0, hi: q.0, a: p.1, b: q.1 }
    }
    fn at(&self, t: f64) -> f64 {
        let f = ((t - self.lo) / (self.hi - self.lo).max(1e-6)).clamp(0.0, 1.0);
        self.a + (self.b - self.a) * f
    }
}

/// Directions met among the slanted lines, most drawn first.
fn directions(segs: &[&VectorSegment]) -> Vec<f64> {
    let mut left: Vec<&VectorSegment> = segs.to_vec();
    let mut out = Vec::new();
    while out.len() < 12 {
        let weight = |a: f64| left.iter().filter(|s| angle_diff_deg(s.angle_deg, a) <= 3.0).map(|s| s.length_px).sum::<f64>();
        let Some((a, w)) = (0..90).map(|k| k as f64 * 2.0).map(|a| (a, weight(a))).max_by(|x, y| x.1.total_cmp(&y.1)) else {
            break;
        };
        if w < 60.0 {
            break;
        }
        // Mean round the peak; angles wrap at 180.
        let (mut sum, mut n) = (0.0, 0.0);
        for s in left.iter().filter(|s| angle_diff_deg(s.angle_deg, a) <= 5.0) {
            let d = (s.angle_deg - a + 90.0).rem_euclid(180.0) - 90.0;
            let w = s.length_px * s.length_px;
            sum += d * w;
            n += w;
        }
        out.push((a + sum / n).rem_euclid(180.0));
        left.retain(|s| angle_diff_deg(s.angle_deg, a) > 7.0);
    }
    out
}

/// Distance between the lines round `i`, if they are as regular as a hatch.
fn gap_at(i: usize, all: &[Seen]) -> Option<f64> {
    let me = all[i];
    let mut rows: Vec<(f64, f64)> = Vec::new();
    for (j, o) in all.iter().enumerate() {
        if i == j {
            continue;
        }
        let t = (me.lo.max(o.lo) + me.hi.min(o.hi)) * 0.5;
        let off = o.at(t) - me.at(t);
        let apart = me.lo.max(o.lo) - me.hi.min(o.hi);
        if off.abs() > 2.5 && off.abs() <= 700.0 && apart <= off.abs() * 1.2 {
            rows.push((off, o.hi - o.lo));
        }
    }
    let mut near: Vec<f64> = rows.iter().map(|r| r.0.abs()).collect();
    near.sort_by(f64::total_cmp);
    let mut tried: Vec<f64> = Vec::new();
    for g in near {
        if tried.iter().any(|t| (g - t).abs() <= (t * 0.12).max(1.5)) {
            continue;
        }
        if tried.len() >= 5 || g > 170.0 {
            break;
        }
        tried.push(g);
        if g < 3.5 {
            continue;
        }
        let tol = (g * 0.22).max(1.3);
        let hit = |k: i32| rows.iter().any(|r| (r.0 - g * k as f64).abs() <= tol);
        let count = (-4..=4).filter(|k| *k != 0 && hit(*k)).count();
        // Enough lines in a row, on one side or on both.
        let run = (-3..=0).any(|a| (a..=a + 3).all(|k| k == 0 || hit(k)));
        // Little that is out of step.
        let (mut on, mut off) = (0.0, 0.0);
        for r in rows.iter().filter(|r| r.0.abs() <= g * 4.4) {
            let k = (r.0 / g).round();
            if k != 0.0 && (r.0 - k * g).abs() <= tol {
                on += r.1
            } else {
                off += r.1
            }
        }
        if count >= 4 && run && off <= on * 0.35 {
            return Some(g);
        }
    }
    None
}

/// Take the lines of the hatches out of `segs`.
pub fn take(segs: &mut Vec<VectorSegment>) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    let mut taken = vec![false; segs.len()];
    let lean: Vec<usize> = (0..segs.len()).filter(|&i| segs[i].enabled && segs[i].length_px >= 5.0 && slanted(&segs[i])).collect();
    if lean.len() < 5 || lean.len() > 20_000 {
        return out;
    }
    let all: Vec<&VectorSegment> = lean.iter().map(|&i| &segs[i]).collect();
    for angle in directions(&all) {
        let of: Vec<usize> =
            lean.iter().copied().filter(|&i| !taken[i] && angle_diff_deg(segs[i].angle_deg, angle) <= 9.0).collect();
        let seen: Vec<Seen> = of.iter().map(|&i| Seen::new(&segs[i], angle)).collect();
        let mut found: Vec<(usize, f64)> = (0..of.len()).filter_map(|k| gap_at(k, &seen).map(|g| (of[k], g))).collect();
        while found.len() >= 4 {
            // The distance most drawn; a missing line makes it look double.
            let mut by: Vec<(f64, f64)> = found.iter().map(|(i, g)| (*g, segs[*i].length_px)).collect();
            by.sort_by(|a, b| a.0.total_cmp(&b.0));
            let weight = |g: f64| by.iter().filter(|x| (x.0 / g - 1.0).abs() <= 0.12).map(|x| x.1).sum::<f64>();
            let gap = by.iter().map(|x| x.0).max_by(|a, b| weight(*a).total_cmp(&weight(*b))).unwrap();
            let same = |g: f64| [0.5, 1.0, 2.0].iter().any(|k| (g / (gap * k) - 1.0).abs() <= 0.25);
            let (mine, rest): (Vec<_>, Vec<_>) = found.into_iter().partition(|x| same(x.1));
            found = rest;
            if mine.len() < 4 {
                continue;
            }
            for m in &mine {
                taken[m.0] = true;
            }
            out.push(Group { angle, gap, segs: mine.iter().map(|m| segs[m.0].clone()).collect() });
        }
    }
    // Their neighbours that keep no step of their own.
    for &i in lean.iter().filter(|&&i| !taken[i]) {
        let s = &segs[i];
        let near = out.iter().any(|g| {
            angle_diff_deg(g.angle, s.angle_deg) <= 9.0 && s.length_px <= g.gap * 12.0 && {
                let me = Seen::new(s, g.angle);
                let beside = |side: f64| {
                    g.segs.iter().any(|o| {
                        let o = Seen::new(o, g.angle);
                        let t = (me.lo.max(o.lo) + me.hi.min(o.hi)) * 0.5;
                        let off = (o.at(t) - me.at(t)) * side;
                        me.lo.max(o.lo) - me.hi.min(o.hi) <= g.gap && off > -g.gap * 0.3 && off <= g.gap * 1.6
                    })
                };
                beside(1.0) && beside(-1.0)
            }
        });
        if near {
            segs[i].source = "hatch".into();
        }
    }
    let mut i = 0;
    segs.retain(|_| {
        i += 1;
        !taken[i - 1]
    });
    out
}

/// Squares of the sheet, `cell` pixels wide, with some to spare all round.
struct Grid {
    w: usize,
    h: usize,
    cell: f64,
    pad: f64,
}

impl Grid {
    fn at(&self, x: f64, y: f64) -> Option<usize> {
        let (c, r) = ((x / self.cell + self.pad).floor(), (y / self.cell + self.pad).floor());
        (c >= 0.0 && r >= 0.0 && c < self.w as f64 && r < self.h as f64).then(|| r as usize * self.w + c as usize)
    }
    fn draw(&self, on: &mut [bool], s: &VectorSegment) {
        let n = (s.length_px / self.cell * 3.0).ceil().max(1.0) as usize;
        for i in 0..=n {
            let f = i as f64 / n as f64;
            if let Some(c) = self.at(s.x1 + (s.x2 - s.x1) * f, s.y1 + (s.y2 - s.y1) * f) {
                on[c] = true;
            }
        }
    }
    /// Squares whose distance from one that is `on` is at most `r` squares.
    fn grow(&self, on: &[bool], r: f64) -> Vec<bool> {
        const FAR: f64 = 1e12;
        let mut d: Vec<f64> = on.iter().map(|o| if *o { 0.0 } else { FAR }).collect();
        let pass = |f: &[f64], out: &mut [f64]| {
            // Lower envelope of parabolas.
            let n = f.len();
            let (mut v, mut z) = (vec![0usize; n], vec![0f64; n + 1]);
            let mut k = 0;
            (z[0], z[1]) = (-FAR, FAR);
            for q in 1..n {
                loop {
                    let p = v[k];
                    let s = ((f[q] + (q * q) as f64) - (f[p] + (p * p) as f64)) / (2 * q - 2 * p) as f64;
                    if s <= z[k] && k > 0 {
                        k -= 1;
                        continue;
                    }
                    k += 1;
                    v[k] = q;
                    z[k] = s;
                    z[k + 1] = FAR;
                    break;
                }
            }
            k = 0;
            for (q, o) in out.iter_mut().enumerate() {
                while z[k + 1] < q as f64 {
                    k += 1;
                }
                let e = q as f64 - v[k] as f64;
                *o = e * e + f[v[k]];
            }
        };
        let mut line = vec![0.0; self.h];
        let mut got = vec![0.0; self.h];
        for x in 0..self.w {
            for y in 0..self.h {
                line[y] = d[y * self.w + x];
            }
            pass(&line, &mut got);
            for y in 0..self.h {
                d[y * self.w + x] = got[y];
            }
        }
        let mut got = vec![0.0; self.w];
        for row in d.chunks_mut(self.w) {
            pass(row, &mut got);
            row.copy_from_slice(&got);
        }
        d.into_iter().map(|v| v <= r * r).collect()
    }
    /// Join what is less than `2 r` squares apart.
    fn close(&self, on: &[bool], r: f64) -> Vec<bool> {
        let out: Vec<bool> = self.grow(on, r).into_iter().map(|v| !v).collect();
        self.grow(&out, r).into_iter().map(|v| !v).collect()
    }
    /// Areas of squares side by side.
    fn parts(&self, on: &[bool]) -> Vec<Vec<usize>> {
        let mut seen = vec![false; on.len()];
        let mut out = Vec::new();
        for s in 0..on.len() {
            if !on[s] || seen[s] {
                continue;
            }
            seen[s] = true;
            let mut set = vec![s];
            let mut i = 0;
            while i < set.len() {
                let c = set[i];
                i += 1;
                let (x, y) = (c % self.w, c / self.w);
                let mut go = |ok: bool, n: usize| {
                    if ok && on[n] && !seen[n] {
                        seen[n] = true;
                        set.push(n);
                    }
                };
                go(x > 0, c.wrapping_sub(1));
                go(x + 1 < self.w, c + 1);
                go(y > 0, c.wrapping_sub(self.w));
                go(y + 1 < self.h, c + self.w);
            }
            out.push(set);
        }
        out
    }
    /// The squares reached from `set` without crossing `wall`, if they are
    /// few more than the set itself: the lines drawn round it close it.
    fn enclosed(&self, set: &[usize], wall: &[bool]) -> Option<Vec<usize>> {
        let most = set.len() * 7 / 5;
        let mut seen = vec![false; wall.len()];
        let mut out: Vec<usize> = Vec::new();
        for &c in set.iter().filter(|c| !wall[**c]) {
            seen[c] = true;
            out.push(c);
        }
        let mut i = 0;
        while i < out.len() {
            let c = out[i];
            i += 1;
            let (x, y) = (c % self.w, c / self.w);
            if x == 0 || y == 0 || x + 1 == self.w || y + 1 == self.h || out.len() > most {
                return None;
            }
            for n in [c - 1, c + 1, c - self.w, c + self.w] {
                if !wall[n] && !seen[n] {
                    seen[n] = true;
                    out.push(n);
                }
            }
        }
        (out.len() * 10 >= set.len() * 7).then_some(out)
    }
    /// The loops round a set of squares, in pixels, longest area first.
    fn loops(&self, set: &[usize]) -> Vec<Vec<[f64; 2]>> {
        use std::collections::{HashMap, HashSet};
        let has: HashSet<usize> = set.iter().copied().collect();
        let w1 = self.w + 1;
        let mut next: HashMap<usize, Vec<usize>> = HashMap::new();
        for &c in set {
            let (x, y) = (c % self.w, c / self.w);
            let v = |x: usize, y: usize| y * w1 + x;
            let mut edge = |out: bool, a: usize, b: usize| {
                if out {
                    next.entry(a).or_default().push(b);
                }
            };
            edge(y == 0 || !has.contains(&(c - self.w)), v(x, y), v(x + 1, y));
            edge(x + 1 == self.w || !has.contains(&(c + 1)), v(x + 1, y), v(x + 1, y + 1));
            edge(y + 1 == self.h || !has.contains(&(c + self.w)), v(x + 1, y + 1), v(x, y + 1));
            edge(x == 0 || !has.contains(&(c - 1)), v(x, y + 1), v(x, y));
        }
        let mut starts: Vec<usize> = next.keys().copied().collect();
        starts.sort_unstable();
        let mut out = Vec::new();
        for s in starts {
            while next.get(&s).is_some_and(|n| !n.is_empty()) {
                let mut ring = vec![s];
                let mut at = s;
                while let Some(n) = next.get_mut(&at).and_then(|n| n.pop()) {
                    at = n;
                    if at == s {
                        break;
                    }
                    ring.push(at);
                }
                let ring: Vec<[f64; 2]> = ring
                    .into_iter()
                    .map(|v| [((v % w1) as f64 - self.pad) * self.cell, ((v / w1) as f64 - self.pad) * self.cell])
                    .collect();
                out.push(ring);
            }
        }
        out.sort_by(|a: &Vec<[f64; 2]>, b| area(b).abs().total_cmp(&area(a).abs()));
        out
    }
}

fn area(r: &[[f64; 2]]) -> f64 {
    (0..r.len()).map(|i| (r[i], r[(i + 1) % r.len()])).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum::<f64>() * 0.5
}

pub fn inside(r: &[[f64; 2]], x: f64, y: f64) -> bool {
    let mut on = false;
    for i in 0..r.len() {
        let (a, b) = (r[i], r[(i + 1) % r.len()]);
        if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] {
            on = !on;
        }
    }
    on
}

fn off_line(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    ((p[0] - a[0]) * dy - (p[1] - a[1]) * dx).abs() / dx.hypot(dy).max(1e-9)
}

/// Fewer corners, none of the others further than `tol`.
fn simplify(r: &[[f64; 2]], tol: f64) -> Vec<[f64; 2]> {
    fn half(r: &[[f64; 2]], tol: f64, out: &mut Vec<[f64; 2]>) {
        let (a, b) = (r[0], r[r.len() - 1]);
        let far = (1..r.len() - 1).map(|i| (i, off_line(r[i], a, b))).max_by(|x, y| x.1.total_cmp(&y.1));
        match far {
            Some((i, d)) if d > tol => {
                half(&r[..=i], tol, out);
                half(&r[i..], tol, out);
            }
            _ => out.push(a),
        }
    }
    if r.len() < 4 {
        return r.to_vec();
    }
    let away = |p: [f64; 2]| (0..r.len()).max_by(|&i, &j| (r[i][0] - p[0]).hypot(r[i][1] - p[1]).total_cmp(&(r[j][0] - p[0]).hypot(r[j][1] - p[1]))).unwrap();
    // From one corner to the furthest one and back.
    let a = away(r[0]);
    let mut turned: Vec<[f64; 2]> = r[a..].iter().chain(&r[..a]).copied().collect();
    let b = {
        let p = turned[0];
        (0..turned.len()).max_by(|&i, &j| (turned[i][0] - p[0]).hypot(turned[i][1] - p[1]).total_cmp(&(turned[j][0] - p[0]).hypot(turned[j][1] - p[1]))).unwrap()
    };
    turned.push(turned[0]);
    let mut out = Vec::new();
    half(&turned[..=b], tol, &mut out);
    half(&turned[b..], tol, &mut out);
    out
}

/// A side of an outline: a line, and whether it was drawn on the sheet.
#[derive(Clone, Copy)]
struct Side {
    p: [f64; 2],
    d: [f64; 2],
    a: [f64; 2],
    b: [f64; 2],
    drawn: bool,
}

impl Side {
    fn foot(&self, q: [f64; 2]) -> [f64; 2] {
        let t = (q[0] - self.p[0]) * self.d[0] + (q[1] - self.p[1]) * self.d[1];
        [self.p[0] + self.d[0] * t, self.p[1] + self.d[1] * t]
    }
    fn len(&self) -> f64 {
        (self.b[0] - self.a[0]).hypot(self.b[1] - self.a[1])
    }
    fn meet(&self, o: &Side) -> Option<[f64; 2]> {
        let det = self.d[0] * o.d[1] - self.d[1] * o.d[0];
        if det.abs() < 0.17 {
            return None;
        }
        let t = ((o.p[0] - self.p[0]) * o.d[1] - (o.p[1] - self.p[1]) * o.d[0]) / det;
        Some([self.p[0] + self.d[0] * t, self.p[1] + self.d[1] * t])
    }
}

fn crossed(r: &[[f64; 2]]) -> bool {
    let turn = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let n = r.len();
    (0..n).any(|i| {
        (i + 2..n).filter(|j| (j + 1) % n != i).any(|j| {
            let (a, b, c, d) = (r[i], r[(i + 1) % n], r[j], r[(j + 1) % n]);
            turn(a, b, c) * turn(a, b, d) < -1e-6 && turn(c, d, a) * turn(c, d, b) < -1e-6
        })
    })
}

/// Put the sides of a rough outline on the lines drawn on the sheet.
fn fit(rough: &[[f64; 2]], gap: f64, cell: f64, marks: &[&VectorSegment]) -> Vec<[f64; 2]> {
    let plain = simplify(rough, gap * 0.3 + cell);
    if plain.len() < 3 {
        return plain;
    }
    let mut sides: Vec<Side> = Vec::new();
    for i in 0..plain.len() {
        let (a, b) = (plain[i], plain[(i + 1) % plain.len()]);
        let len = (b[0] - a[0]).hypot(b[1] - a[1]);
        let mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
        let ang = normalize_angle_deg(b[0] - a[0], b[1] - a[1]);
        let loose = (gap * 0.5 / len.max(1.0)).atan().to_degrees().clamp(6.0, 22.0);
        let u = [(b[0] - a[0]) / len.max(1e-9), (b[1] - a[1]) / len.max(1e-9)];
        let best = marks
            .iter()
            .filter(|s| len >= gap * 0.8 && angle_diff_deg(s.angle_deg, ang) <= loose)
            .filter_map(|s| {
                let along = |x: f64, y: f64| (x - a[0]) * u[0] + (y - a[1]) * u[1];
                let (p, q) = (along(s.x1, s.y1), along(s.x2, s.y2));
                let over = (p.max(q).min(len) - p.min(q).max(0.0)) / len;
                let d = off_line(mid, [s.x1, s.y1], [s.x2, s.y2]);
                (over >= 0.3 && d <= gap * 0.8 + cell).then_some((d - over * gap * 0.5, s))
            })
            .min_by(|x, y| x.0.total_cmp(&y.0));
        let (p, d, drawn) = match best {
            Some((_, s)) => ([s.x1, s.y1], [(s.x2 - s.x1) / s.length_px, (s.y2 - s.y1) / s.length_px], true),
            None if angle_diff_deg(ang, 0.0) <= loose.min(10.0) => (mid, [1.0, 0.0], false),
            None if angle_diff_deg(ang, 90.0) <= loose.min(10.0) => (mid, [0.0, 1.0], false),
            None => (mid, u, false),
        };
        // Two pieces of one side.
        if let Some(l) = sides.last_mut() {
            if (l.d[0] * d[1] - l.d[1] * d[0]).abs() < 0.07 && off_line(mid, l.p, [l.p[0] + l.d[0], l.p[1] + l.d[1]]) <= gap * 0.3 + cell {
                l.b = b;
                if drawn && !l.drawn {
                    (l.p, l.d, l.drawn) = (p, d, true);
                }
                continue;
            }
        }
        sides.push(Side { p, d, a, b, drawn });
    }
    // Corners the lines of the hatch do not reach.
    loop {
        let n = sides.len();
        if n < 4 {
            break;
        }
        let cut = (0..n).filter(|&i| !sides[i].drawn && sides[i].len() <= gap * 1.7).find(|&i| {
            let (l, r, s) = (&sides[(i + n - 1) % n], &sides[(i + 1) % n], &sides[i]);
            let mid = [(s.a[0] + s.b[0]) * 0.5, (s.a[1] + s.b[1]) * 0.5];
            l.meet(r).is_some_and(|m| (m[0] - mid[0]).hypot(m[1] - mid[1]) <= gap * 1.7)
        });
        match cut {
            Some(i) => drop(sides.remove(i)),
            None => break,
        }
    }
    let n = sides.len();
    let mut out: Vec<[f64; 2]> = Vec::new();
    for i in 0..n {
        let (l, r) = (&sides[i], &sides[(i + 1) % n]);
        match l.meet(r) {
            Some(m) if (m[0] - l.b[0]).hypot(m[1] - l.b[1]).min((m[0] - r.a[0]).hypot(m[1] - r.a[1])) <= gap * 2.2 => out.push(m),
            _ => out.extend([l.foot(l.b), r.foot(r.a)]),
        }
    }
    out.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) < 0.5);
    let ratio = area(&out) / area(&plain);
    if out.len() >= 3 && (0.7..=1.4).contains(&ratio) && !crossed(&out) {
        out
    } else {
        plain
    }
}

/// Direction, distance and place of the lines, all together. The second
/// value is how well they keep step, 0 to 1.
fn pattern(segs: &[&VectorSegment], angle: f64, gap: f64) -> (Lines, f64) {
    let (mut sum, mut n) = (0.0, 0.0);
    let longest = segs.iter().map(|s| s.length_px).fold(0.0, f64::max);
    for s in segs.iter().filter(|s| s.length_px >= longest * 0.4) {
        let d = (s.angle_deg - angle + 90.0).rem_euclid(180.0) - 90.0;
        sum += d * s.length_px;
        n += s.length_px;
    }
    let angle = angle + sum / n.max(1e-9);
    let (sin, cos) = angle.to_radians().sin_cos();
    let total: f64 = segs.iter().map(|s| s.length_px).sum();
    let c = segs.iter().fold([0.0, 0.0], |c, s| {
        let w = s.length_px / total * 0.5;
        [c[0] + (s.x1 + s.x2) * w, c[1] + (s.y1 + s.y2) * w]
    });
    let rows: Vec<(f64, f64)> = segs
        .iter()
        .map(|s| {
            let (x, y) = ((s.x1 + s.x2) * 0.5 - c[0], (s.y1 + s.y2) * 0.5 - c[1]);
            (y * cos - x * sin, s.length_px)
        })
        .collect();
    let step = |g: f64| {
        let (mut re, mut im) = (0.0, 0.0);
        for (r, w) in &rows {
            let (s, c) = (r / g * std::f64::consts::TAU).sin_cos();
            re += c * w;
            im += s * w;
        }
        (re.hypot(im) / total, im.atan2(re))
    };
    let best = (-100..=100)
        .map(|k| gap * (1.0 + k as f64 * 0.001))
        .max_by(|a, b| step(*a).0.total_cmp(&step(*b).0))
        .unwrap();
    let (kept, phase) = step(best);
    let r = phase / std::f64::consts::TAU * best;
    (Lines { angle_deg: angle.rem_euclid(180.0), gap: best, base: [c[0] - sin * r, c[1] + cos * r] }, kept)
}

/// Lines of the hatch that were missed: they are looked for on the sheet, one
/// step beside those found, and end where they meet one of `stops`.
fn seek(g: &mut Group, gray: &GrayImage, stops: &[&VectorSegment]) {
    let (sin, cos) = g.angle.to_radians().sin_cos();
    let light = |x: f64, y: f64| {
        if x < 0.0 || y < 0.0 || x >= gray.w as f64 || y >= gray.h as f64 {
            255
        } else {
            gray.get(x as usize, y as usize)
        }
    };
    let stops: Vec<Seen> = stops.iter().map(|s| Seen::new(s, g.angle)).collect();
    let mut seen: Vec<Seen> = g.segs.iter().map(|s| Seen::new(s, g.angle)).collect();
    let wide = (g.gap * 0.14).max(1.5);
    let mut i = 0;
    while i < seen.len() && seen.len() < 20_000 {
        let me = seen[i];
        i += 1;
        for side in [-1.0, 1.0] {
            let mid = (me.lo + me.hi) * 0.5;
            let row = me.at(mid) + side * g.gap;
            let (mut from, mut to) = (me.lo - g.gap, me.hi + g.gap);
            // It ends at the first line it meets.
            for o in stops.iter().filter(|o| (o.a - row) * (o.b - row) <= 0.0 && (o.a - o.b).abs() > 1e-6) {
                let t = o.lo + (o.hi - o.lo) * (row - o.a) / (o.b - o.a);
                if t > mid {
                    to = to.min(t);
                } else {
                    from = from.max(t);
                }
            }
            let mut run: Option<(f64, f64, usize)> = None;
            let mut runs = Vec::new();
            let mut t = from;
            while t <= to {
                let r = me.at(t) + side * g.gap;
                let at = |o: f64| light(t * cos - (r + o) * sin, t * sin + (r + o) * cos) as i32;
                let steps = (wide * 2.0) as i32;
                let ink = (-steps..=steps).map(|o| at(o as f64 * 0.5)).min().unwrap();
                let paper = at(g.gap * 0.45).max(at(-g.gap * 0.45));
                let had = seen.iter().any(|o| t >= o.lo - 1.0 && t <= o.hi + 1.0 && (o.at(t) - r).abs() <= g.gap * 0.4);
                if ink + 45 <= paper && !had {
                    match &mut run {
                        Some(u) => (u.1, u.2) = (t, u.2 + 1),
                        None => run = Some((t, t, 1)),
                    }
                } else if run.is_some_and(|u| had || t - u.1 > g.gap * 0.2 + 2.0) {
                    runs.extend(run.take());
                }
                t += 1.0;
            }
            runs.extend(run);
            for (lo, hi, n) in runs {
                if hi - lo >= g.gap * 1.6 && n as f64 >= (hi - lo) * 0.85 {
                    let (a, b) = (me.at(lo) + side * g.gap, me.at(hi) + side * g.gap);
                    seen.push(Seen { lo, hi, a, b });
                    let p = |t: f64, r: f64| (t * cos - r * sin, t * sin + r * cos);
                    let ((x1, y1), (x2, y2)) = (p(lo, a), p(hi, b));
                    g.segs.push(VectorSegment {
                        id: String::new(),
                        x1,
                        y1,
                        x2,
                        y2,
                        length_px: hi - lo,
                        angle_deg: normalize_angle_deg(x2 - x1, y2 - y1),
                        layer: "MURI".into(),
                        source: "sought".into(),
                        enabled: true,
                    });
                }
            }
        }
    }
}

/// Squares between the two faces of the walls, openings included. The openings
/// tell how thick a wall is; without them nothing is marked.
fn bodies(grid: &Grid, segs: &[VectorSegment]) -> Vec<bool> {
    // Upright or not, place, start, end, whether of an opening.
    let faces: Vec<(bool, f64, f64, f64, bool)> = segs
        .iter()
        .filter(|s| s.enabled && s.source == "weight" && matches!(s.layer.as_str(), "MURI" | "FINESTRE" | "PORTE"))
        .filter_map(|s| {
            let (dx, dy) = ((s.x2 - s.x1).abs(), (s.y2 - s.y1).abs());
            let open = s.layer != "MURI";
            if dx < 0.5 && dy > 1.0 {
                Some((true, s.x1, s.y1.min(s.y2), s.y1.max(s.y2), open))
            } else if dy < 0.5 && dx > 1.0 {
                Some((false, s.y1, s.x1.min(s.x2), s.x1.max(s.x2), open))
            } else {
                None
            }
        })
        .collect();
    let pairs = || {
        faces.iter().enumerate().flat_map(|(i, a)| faces[i + 1..].iter().map(move |b| (a, b))).filter(|(a, b)| a.0 == b.0)
    };
    // Two openings in line with each other are farther than they are wide.
    let same = |a: &(bool, f64, f64, f64, bool), b: &(bool, f64, f64, f64, bool)| {
        a.4 && b.4 && (a.2 - b.2).abs() < 1.0 && (a.3 - b.3).abs() < 1.0
    };
    let thick = pairs().filter(|(a, b)| same(a, b) && (a.1 - b.1).abs() < a.3 - a.2).map(|(a, b)| (a.1 - b.1).abs()).fold(0.0, f64::max);
    let mut body = vec![false; grid.w * grid.h];
    for (a, b) in pairs() {
        let (lo, hi) = (a.2.max(b.2), a.3.min(b.3));
        if (a.1 - b.1).abs() > thick * 1.15 || hi <= lo {
            continue;
        }
        // The wall goes on beside an opening, even where its faces were lost.
        let more = if same(a, b) { thick * 1.5 } else { 0.0 };
        let step = grid.cell * 0.5;
        let (r0, r1) = (a.1.min(b.1), a.1.max(b.1));
        for i in 0..=((hi - lo + more * 2.0) / step) as usize {
            for j in 0..=((r1 - r0) / step) as usize {
                let (t, r) = (lo - more + i as f64 * step, r0 + j as f64 * step);
                if let Some(c) = if a.0 { grid.at(r, t) } else { grid.at(t, r) } {
                    body[c] = true;
                }
            }
        }
    }
    body
}

/// The areas filled by `groups`. The lines on `segs` bound them; those of
/// the groups that make no area go back to `segs`, on `layer` if given.
pub fn areas(mut groups: Vec<Group>, segs: &mut Vec<VectorSegment>, gray: &GrayImage, layer: Option<&str>) -> Vec<HatchArea> {

    // Lines of a hatch that were not taken with the others.
    let ways: Vec<(f64, f64)> = groups.iter().map(|g| (g.angle, g.gap)).collect();
    let stray = |s: &VectorSegment| {
        s.source != "weight" && ways.iter().any(|w| angle_diff_deg(w.0, s.angle_deg) <= 9.0 && s.length_px <= w.1 * 12.0)
    };
    let (w, h) = (gray.w, gray.h);
    for g in &mut groups {
        let stops: Vec<&VectorSegment> = segs.iter().filter(|s| s.enabled && s.length_px >= g.gap * 1.5 && !stray(s)).collect();
        seek(g, gray, &stops);
    }
    let mut back: Vec<VectorSegment> = Vec::new();
    let Some(least) = groups.iter().map(|g| g.gap).min_by(f64::total_cmp) else {
        return Vec::new();
    };
    let cell = (least / 6.0).clamp(1.0, 6.0);
    let widest = groups.iter().map(|g| g.gap).fold(0.0, f64::max);
    let pad = (widest * 1.2 / cell).ceil() + 3.0;
    let grid = Grid { w: (w as f64 / cell + 2.0 * pad) as usize + 1, h: (h as f64 / cell + 2.0 * pad) as usize + 1, cell, pad };
    // Directions with the same distance may be one crossed hatch.
    let mut sets: Vec<Vec<Group>> = Vec::new();
    for g in groups {
        match sets.iter_mut().find(|s| (s[0].gap / g.gap - 1.0).abs() <= 0.2 && s.iter().all(|o| angle_diff_deg(o.angle, g.angle) > 15.0)) {
            Some(s) => s.push(g),
            None => sets.push(vec![g]),
        }
    }
    let body = bodies(&grid, segs);
    let mut out: Vec<(Vec<usize>, Vec<(f64, f64, Vec<VectorSegment>)>)> = Vec::new();
    for set in sets {
        let gap = set.iter().map(|g| g.gap).fold(0.0, f64::max);
        // What is drawn across the hatch bounds it.
        let mut wall = vec![false; grid.w * grid.h];
        for s in segs.iter().filter(|s| s.enabled && s.length_px >= gap * 2.5 && !stray(s)) {
            grid.draw(&mut wall, s);
        }
        let inks: Vec<Vec<bool>> = set
            .iter()
            .map(|g| {
                let mut ink = vec![false; grid.w * grid.h];
                for s in &g.segs {
                    grid.draw(&mut ink, s);
                }
                ink
            })
            .collect();
        let fill = |ink: &[bool]| {
            let mut full = grid.close(ink, gap * 0.8 / cell);
            for (f, w) in full.iter_mut().zip(&wall) {
                *f &= !w;
            }
            full
        };
        let each: Vec<Vec<bool>> = inks.iter().map(|i| fill(i)).collect();
        // The squares of an area, and the directions drawn all over it.
        let mut parts: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
        let whole = if set.len() > 1 {
            fill(&(0..wall.len()).map(|c| inks.iter().any(|i| i[c])).collect::<Vec<bool>>())
        } else {
            each[0].clone()
        };
        for part in grid.parts(&whole) {
            let share = |d: usize| part.iter().filter(|c| each[d][**c]).count() as f64 / part.len() as f64;
            let first = (0..set.len()).max_by(|a, b| share(*a).total_cmp(&share(*b))).unwrap();
            // Crossed, if what one direction fills the other fills too.
            let both = |d: usize| {
                let on = part.iter().filter(|c| each[d][**c]).count();
                part.iter().filter(|c| each[d][**c] && each[first][**c]).count() * 10 >= on * 7
            };
            let most: Vec<usize> = (0..set.len()).filter(|d| share(*d) >= 0.35 && both(*d)).collect();
            if share(first) >= 0.55 && (0..set.len()).all(|d| share(d) < 0.15 || both(d)) {
                parts.push((part, most));
                continue;
            }
            // Side by side, like a herringbone.
            for d in 0..set.len() {
                let mut own = vec![false; wall.len()];
                for c in part.iter().filter(|c| each[d][**c]) {
                    own[*c] = true;
                }
                parts.extend(grid.parts(&own).into_iter().map(|p| (p, vec![d])));
            }
        }
        // Where the lines of the sheet close an area, it reaches them.
        let mut fence = vec![false; grid.w * grid.h];
        for s in segs.iter().filter(|s| s.enabled && s.length_px >= gap && !stray(s)) {
            grid.draw(&mut fence, s);
        }
        let fence = grid.grow(&fence, 1.0);
        let mut whole: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
        parts.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        for (part, dirs) in parts {
            let of = |w: &Vec<usize>| {
                let has: std::collections::HashSet<&usize> = w.iter().collect();
                part.iter().filter(|c| has.contains(c)).count() * 2 > part.len()
            };
            if whole.iter().any(|w| w.1 == dirs && of(&w.0)) {
                continue;
            }
            let all = if part.len() as f64 * cell * cell >= gap * gap * 5.0 { grid.enclosed(&part, &fence) } else { None };
            let mut all = all.unwrap_or(part);
            // A pavement stops at the wall; a wall may be hatched itself.
            let within = all.iter().filter(|c| body[**c]).count();
            if within > 0 && within * 5 < all.len() * 2 {
                let mut free = vec![false; body.len()];
                for c in all.iter().filter(|c| !body[**c]) {
                    free[*c] = true;
                }
                if let Some(p) = grid.parts(&free).into_iter().max_by_key(|p| p.len()) {
                    all = p;
                }
            }
            whole.push((all, dirs));
        }
        let parts = whole;
        let steps: Vec<(f64, f64)> = set.iter().map(|g| (g.angle, g.gap)).collect();
        let mut left: Vec<Vec<VectorSegment>> = set.into_iter().map(|g| g.segs).collect();
        for (part, dirs) in parts {
            let size = part.len() as f64 * cell * cell;
            let has: std::collections::HashSet<usize> = part.iter().copied().collect();
            let mut lines = Vec::new();
            let mut spare = Vec::new();
            for (d, &(angle, step)) in steps.iter().enumerate() {
                let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut left[d]).into_iter().partition(|s| {
                    let on = (0..=8)
                        .filter(|i| {
                            let f = *i as f64 / 8.0;
                            grid.at(s.x1 + (s.x2 - s.x1) * f, s.y1 + (s.y2 - s.y1) * f).is_some_and(|c| has.contains(&c))
                        })
                        .count();
                    on >= 4
                });
                left[d] = rest;
                let drawn = part.iter().filter(|c| inks[d][**c]).count() as f64 * cell;
                // Between two walls, or beside a few lines, there is no hatch.
                let good = dirs.contains(&d)
                    && size >= gap * gap * 7.0
                    && drawn * step >= size * 0.45
                    && mine.len() >= 4
                    && pattern(&mine.iter().collect::<Vec<_>>(), angle, step).1 >= 0.4;
                if good {
                    lines.push((angle, step, mine));
                } else {
                    spare.push((d, mine));
                }
            }
            if lines.is_empty() {
                for (d, mine) in spare {
                    left[d].extend(mine);
                }
            } else {
                out.push((part, lines));
            }
        }
        back.extend(left.into_iter().flatten().filter(|s| s.source != "sought"));
    }
    if let Some(layer) = layer {
        for s in segs.iter_mut().filter(|s| s.source == "hatch") {
            s.layer = layer.to_string();
        }
    }
    let marks: Vec<&VectorSegment> =
        segs.iter().filter(|s| s.enabled && !(stray(s) && ways.iter().all(|w| s.length_px < w.1 * 2.5))).collect();
    let areas: Vec<HatchArea> = out
        .into_iter()
        .filter_map(|(part, lines)| {
            let gap = lines.iter().map(|l| l.1).fold(0.0, f64::max);
            let near: Vec<&VectorSegment> = marks.iter().filter(|s| s.length_px >= gap * 0.8).copied().collect();
            let rings: Vec<Vec<[f64; 2]>> = grid
                .loops(&part)
                .iter()
                .enumerate()
                .filter(|(i, r)| *i == 0 || area(r).abs() >= gap * gap * 4.0)
                .map(|(_, r)| fit(r, gap, cell, &near))
                .filter(|r| r.len() >= 3)
                .collect();
            let lines = lines.iter().map(|l| pattern(&l.2.iter().collect::<Vec<_>>(), l.0, l.1).0).collect();
            (!rings.is_empty()).then_some(HatchArea { rings, lines })
        })
        .collect();
    for s in &mut back {
        if let Some(layer) = layer {
            s.layer = layer.to_string();
        }
        s.source = "hatch".into();
    }
    segs.extend(back);
    // Scraps of the hatch left among the other lines.
    segs.retain(|s| {
        if s.source == "weight" {
            return true;
        }
        let (x, y) = ((s.x1 + s.x2) * 0.5, (s.y1 + s.y2) * 0.5);
        !areas.iter().any(|a| {
            let gap = a.lines.iter().map(|l| l.gap).fold(0.0, f64::max);
            let of = a.lines.iter().any(|l| angle_diff_deg(l.angle_deg, s.angle_deg) <= 12.0);
            let deep = || {
                a.rings.iter().all(|r| {
                    (0..r.len()).all(|i| {
                        let (p, q) = (r[i], r[(i + 1) % r.len()]);
                        let l = (q[0] - p[0]).hypot(q[1] - p[1]).max(1e-9);
                        let t = (((x - p[0]) * (q[0] - p[0]) + (y - p[1]) * (q[1] - p[1])) / (l * l)).clamp(0.0, 1.0);
                        (x - p[0] - (q[0] - p[0]) * t).hypot(y - p[1] - (q[1] - p[1]) * t) > gap * 0.2
                    })
                })
            };
            (of || (s.length_px <= gap * 1.3 && deep())) && inside(&a.rings[0], x, y) && !a.rings[1..].iter().any(|r| inside(r, x, y))
        })
    });
    areas
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(x1: f64, y1: f64, x2: f64, y2: f64) -> VectorSegment {
        VectorSegment {
            id: String::new(),
            x1,
            y1,
            x2,
            y2,
            length_px: (x2 - x1).hypot(y2 - y1),
            angle_deg: normalize_angle_deg(x2 - x1, y2 - y1),
            layer: "MURI".into(),
            source: String::new(),
            enabled: true,
        }
    }

    /// Lines at `angle` every `gap` inside the rectangle `b`.
    fn fill(b: [f64; 4], angle: f64, gap: f64) -> Vec<VectorSegment> {
        let (s, c) = f64::to_radians(angle).sin_cos();
        let mut out = Vec::new();
        for k in -400..400 {
            let p = [b[0] - s * gap * k as f64, b[1] + c * gap * k as f64];
            let (mut t0, mut t1) = (-1e6f64, 1e6f64);
            for (o, d, lo, hi) in [(p[0], c, b[0], b[2]), (p[1], s, b[1], b[3])] {
                let (u, v) = ((lo - o) / d, (hi - o) / d);
                t0 = t0.max(u.min(v));
                t1 = t1.min(u.max(v));
            }
            if t1 - t0 > 6.0 {
                out.push(seg(p[0] + c * t0, p[1] + s * t0, p[0] + c * t1, p[1] + s * t1));
            }
        }
        out
    }

    #[test]
    fn a_hatch_of_any_size_and_slant_fills_its_outline() {
        for (gap, angle, side) in [(6.0, 45.0, 150.0), (14.0, 30.0, 300.0), (25.0, 120.0, 400.0), (60.0, 60.0, 900.0)] {
            let b = [100.0, 80.0, 100.0 + side, 80.0 + side * 0.6];
            let mut segs = fill(b, angle, gap);
            for (x1, y1, x2, y2) in [(b[0], b[1], b[2], b[1]), (b[2], b[1], b[2], b[3]), (b[2], b[3], b[0], b[3]), (b[0], b[3], b[0], b[1])] {
                segs.push(seg(x1, y1, x2, y2));
            }
            let groups = take(&mut segs);
            let found = areas(groups, &mut segs, &GrayImage::new(1200, 800, 255), None);
            assert_eq!((found.len(), segs.len()), (1, 4), "gap {gap}");
            let (a, ring) = (&found[0], &found[0].rings[0]);
            assert_eq!((a.rings.len(), ring.len(), a.lines.len()), (1, 4, 1), "gap {gap}: {ring:?}");
            for p in ring {
                let d = [(b[0], b[1]), (b[2], b[1]), (b[2], b[3]), (b[0], b[3])].iter().map(|c| (p[0] - c.0).hypot(p[1] - c.1)).fold(1e9, f64::min);
                assert!(d < 1.0, "gap {gap}: {ring:?}");
            }
            assert!((a.lines[0].gap / gap - 1.0).abs() < 0.01 && angle_diff_deg(a.lines[0].angle_deg, angle) < 0.5);
        }
    }

    #[test]
    fn a_pavement_stops_at_the_wall_beside_it() {
        // The hatch runs into an opening of the wall above it.
        let mut segs = fill([100.0, 100.0, 500.0, 220.0], 45.0, 16.0);
        let hatch = segs.len();
        for (layer, x1, x2) in [("MURI", 60.0, 250.0), ("PORTE", 250.0, 330.0), ("MURI", 330.0, 540.0)] {
            for y in [100.0, 122.0] {
                let mut s = seg(x1, y, x2, y);
                s.layer = layer.into();
                s.source = "weight".into();
                segs.push(s);
            }
        }
        for s in &mut segs[..hatch] {
            s.enabled = true;
        }
        let gray = GrayImage::new(700, 400, 255);
        let groups = take(&mut segs);
        let areas = areas(groups, &mut segs, &gray, Some("CARTIGLIO"));
        assert_eq!(areas.len(), 1);
        let ring = &areas[0].rings[0];
        assert!(!inside(ring, 290.0, 111.0) && !inside(ring, 150.0, 111.0), "{ring:?}");
        assert!(inside(ring, 290.0, 170.0));
    }

    #[test]
    fn crossed_lines_are_one_hatch() {
        let b = [100.0, 100.0, 500.0, 300.0];
        let mut segs = fill(b, 45.0, 20.0);
        segs.extend(fill(b, 135.0, 20.0));
        let groups = take(&mut segs);
        let found = areas(groups, &mut segs, &GrayImage::new(800, 600, 255), None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].lines.len(), 2);
        assert!(segs.is_empty());
    }

    #[test]
    fn a_slanted_wall_and_a_few_lines_are_no_hatch() {
        let mut segs = vec![seg(0.0, 0.0, 300.0, 300.0), seg(20.0, 0.0, 320.0, 300.0), seg(100.0, 300.0, 200.0, 180.0)];
        segs.push(seg(90.0, 0.0, 390.0, 300.0));
        assert!(take(&mut segs).is_empty());
        assert_eq!(segs.len(), 4);
    }
}
