// SPDX-License-Identifier: GPL-3.0-only
//! Walls of a sheet drawn with two pens: thick for the walls, thin for the rest.
//!
//! Thinning makes a wall, a pane of glass and the axis of a door the same line.
//! Here each stroke keeps its weight: thick ones are the walls, and the
//! stretches of a wall without them are its windows and doors. A sheet drawn
//! with one pen has nothing to tell apart and is left to the other steps.

use crate::raster2dxf::preprocess::GrayImage;
use crate::raster2dxf::{angle_diff_deg, hatch, normalize_angle_deg, sheet, VectorSegment};

/// How dark each pixel is over the paper round it, 0 to 1.
struct Dark {
    w: usize,
    h: usize,
    d: Vec<f32>,
}

impl Dark {
    fn new(g: &GrayImage) -> Self {
        const T: usize = 48;
        let (tw, th) = (g.w.div_ceil(T), g.h.div_ceil(T));
        let mut paper = vec![255f32; tw * th];
        let mut hist = [0usize; 256];
        for ty in 0..th {
            for tx in 0..tw {
                let mut v = Vec::with_capacity(T * T);
                for y in ty * T..((ty + 1) * T).min(g.h) {
                    for x in tx * T..((tx + 1) * T).min(g.w) {
                        let p = g.get(x, y);
                        v.push(p);
                        hist[p as usize] += 1;
                    }
                }
                v.sort_unstable();
                paper[ty * tw + tx] = v[v.len() * 7 / 10] as f32;
            }
        }
        let (mut black, mut n) = (0usize, 0usize);
        while black < 120 && n + hist[black] < g.w * g.h / 200 {
            n += hist[black];
            black += 1;
        }
        let mut d = vec![0f32; g.w * g.h];
        for y in 0..g.h {
            for x in 0..g.w {
                let p = paper[(y / T) * tw + x / T].max(black as f32 + 60.0);
                d[y * g.w + x] = ((p - g.get(x, y) as f32) / (p - black as f32)).clamp(0.0, 1.0);
            }
        }
        Dark { w: g.w, h: g.h, d }
    }
    fn at(&self, up: bool, t: usize, r: usize) -> f32 {
        let (x, y) = if up { (r, t) } else { (t, r) };
        if x < self.w && y < self.h {
            self.d[y * self.w + x]
        } else {
            0.0
        }
    }
    fn dims(&self, up: bool) -> (usize, usize) {
        if up {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        }
    }
}

const INK: f32 = 0.42;

#[derive(Clone)]
struct Track {
    up: bool,
    pts: Vec<(usize, f64, f64)>,
} // t, pos, weight

/// `widest`: strokes wider than this are filled areas.
fn tracks(k: &Dark, up: bool, widest: usize) -> Vec<Track> {
    let (nt, nr) = k.dims(up);
    let mut live: Vec<Track> = Vec::new();
    let mut done = Vec::new();
    for t in 0..nt {
        let mut nodes = Vec::new();
        let mut r = 0;
        while r < nr {
            if k.at(up, t, r) < INK {
                r += 1;
                continue;
            }
            let a = r;
            while r < nr && k.at(up, t, r) >= INK {
                r += 1;
            }
            if r - a <= widest {
                let (mut m, mut c) = (0.0, 0.0);
                for q in a.saturating_sub(1)..=r {
                    let v = k.at(up, t, q) as f64;
                    m += v;
                    c += v * q as f64;
                }
                nodes.push((c / m, m));
            }
        }
        let mut used = vec![false; nodes.len()];
        for tr in live.iter_mut() {
            let n = tr.pts.len();
            let c = tr.pts[n.saturating_sub(4)..].iter().map(|p| p.1).sum::<f64>() / (n.min(4)) as f64;
            let best = (0..nodes.len())
                .filter(|&i| !used[i] && (nodes[i].0 - c).abs() <= 1.3)
                .min_by(|&i, &j| (nodes[i].0 - c).abs().total_cmp(&(nodes[j].0 - c).abs()));
            if let Some(i) = best {
                used[i] = true;
                tr.pts.push((t, nodes[i].0, nodes[i].1));
            }
        }
        for (i, n) in nodes.iter().enumerate() {
            if !used[i] {
                live.push(Track {
                    up,
                    pts: vec![(t, n.0, n.1)],
                });
            }
        }
        let (keep, end): (Vec<_>, Vec<_>) = live.into_iter().partition(|tr| {
            let (lt, lc, _) = *tr.pts.last().unwrap();
            let hole = t - lt;
            hole <= 2 || (hole <= 12 && k.at(up, t, lc.round() as usize) >= INK)
        });
        live = keep;
        done.extend(end.into_iter().filter(|x| x.pts.len() >= 8));
    }
    done.extend(live.into_iter().filter(|x| x.pts.len() >= 8));
    // Slanted lines, hatches above all, say nothing of the pen of the walls.
    done.retain(|t| {
        let (a, b) = (t.pts[0], t.pts[t.pts.len() - 1]);
        t.pts.len() < 20 || (b.1 - a.1).abs() <= (b.0 - a.0) as f64 * 0.2
    });
    done
}
/// A straight line along the sheet: `pos` across, `lo..hi` along.
#[derive(Clone, Debug)]
struct Bar {
    up: bool,
    pos: f64,
    lo: f64,
    hi: f64,
}
impl Bar {
    fn len(&self) -> f64 {
        self.hi - self.lo
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Weight along a track, without the bumps where something crosses it.
fn smooth(t: &Track) -> Vec<f64> {
    (0..t.pts.len())
        .map(|j| median(t.pts[j.saturating_sub(5)..(j + 6).min(t.pts.len())].iter().map(|p| p.2).collect()))
        .collect()
}

/// Where a set of strokes parts in thin and thick.
#[derive(Clone, Copy, Debug)]
struct Pens {
    thin: f64,
    cut: Option<f64>,
}

/// Steps grow with the weight: what counts is how many times thicker.
fn pens(k: &Dark, all: &[Track], up: Option<bool>) -> Option<Pens> {
    const PER_DOUBLE: f64 = 6.0;
    const N: usize = 36; // 0.25 to 16
    let at = |i: usize| 0.25 * 2f64.powf((i as f64 + 0.5) / PER_DOUBLE);
    let mut h = [0f64; N];
    for t in all.iter().filter(|t| t.pts.len() >= 30 && up.map_or(true, |u| u == t.up)) {
        // The border of the sheet has a pen of its own.
        let page = k.dims(t.up).1 as f64;
        let pos = t.pts[t.pts.len() / 2].1;
        if pos < page * 0.06 || pos > page * 0.94 {
            continue;
        }
        for m in smooth(t) {
            h[(((m / 0.25).log2() * PER_DOUBLE).max(0.0) as usize).min(N - 1)] += 1.0;
        }
    }
    let total: f64 = h.iter().sum();
    if total < 200.0 {
        return None;
    }
    let s: Vec<f64> = (0..N).map(|i| h[i.saturating_sub(1)..(i + 2).min(N)].iter().sum::<f64>()).collect();
    let top = |r: std::ops::Range<usize>| r.max_by(|&i, &j| s[i].total_cmp(&s[j])).unwrap();
    let mut best: Option<(f64, usize, usize)> = None;
    for v in 6..N - 6 {
        let (a, b) = (top(0..v), top(v + 1..N));
        let (la, lb) = (h[..v].iter().sum::<f64>(), h[v..].iter().sum::<f64>());
        if la < total * 0.15 || lb < total * 0.22 {
            continue;
        }
        let depth = s[v] / s[a].min(s[b]);
        // Peaks close to each other may be one pen on uneven paper.
        let most = match b - a {
            0..=4 => continue,
            5 => 0.5,
            _ => 0.62,
        };
        if depth <= most && best.map_or(true, |x| depth < x.0) {
            best = Some((depth, v, a));
        }
    }
    Some(match best {
        Some((_, v, a)) => Pens { thin: at(a), cut: Some(at(v)) },
        None => Pens { thin: at(top(0..N)), cut: None },
    })
}

/// For level and upright strokes: the parting weight, and how much of it a
/// thick stroke keeps where it is faded.
type Cuts = [(f64, f64); 2];

/// The weights that part thin lines from thick ones, `[level, upright]`, if
/// the sheet has both. Copiers print one direction paler than the other.
fn two_pens(k: &Dark, all: &[Track]) -> Option<Cuts> {
    let one = [pens(k, all, Some(false))?, pens(k, all, Some(true))?];
    Some(match (one[0].cut, one[1].cut) {
        (Some(a), Some(b)) => [(a, 1.0), (b, 1.0)],
        // One pen only in a direction, and it is the thick one.
        (Some(a), None) if one[1].thin >= a => [(a, 1.0), (a, FADED)],
        (None, Some(b)) if one[0].thin >= b => [(b, FADED), (b, 1.0)],
        (Some(a), None) => [(a, 1.0), (a * one[1].thin / one[0].thin, FADED)],
        (None, Some(b)) => [(b * one[0].thin / one[1].thin, FADED), (b, 1.0)],
        (None, None) => [(pens(k, all, None)?.cut?, 1.0); 2],
    })
}
/// In a direction that came out paler, thick strokes thin out here and there.
const FADED: f64 = 0.8;

/// Straight strokes, thick or thin, `z` times smaller than on the sheet.
fn bars(all: &[Track], cuts: Cuts, heavy: bool, z: f64) -> Vec<Bar> {
    let mut out = Vec::new();
    for t in all {
        let m = smooth(t);
        let (cut, faded) = cuts[usize::from(t.up)];
        // Faded ink next to a thick stroke is still that stroke.
        let mut strong: Vec<bool> = m.iter().map(|w| *w >= cut).collect();
        for i in 1..m.len() {
            strong[i] |= strong[i - 1] && m[i] >= cut * faded;
        }
        for i in (1..m.len()).rev() {
            strong[i - 1] |= strong[i] && m[i - 1] >= cut * faded;
        }
        let mut runs: Vec<(usize, usize, bool)> = Vec::new();
        for (i, on) in strong.into_iter().enumerate() {
            match runs.last_mut() {
                Some(r) if r.2 == on => r.1 = i,
                _ => runs.push((i, i, on)),
            }
        }
        // A short change of pen in the middle of a line is only worn ink.
        let mut joined: Vec<(usize, usize, bool)> = Vec::new();
        for (k, r) in runs.iter().enumerate() {
            let mut r = *r;
            if k > 0 && k + 1 < runs.len() && ((r.1 - r.0) as f64) < z * if r.2 { 8.0 } else { 10.0 } {
                r.2 = !r.2;
            }
            match joined.last_mut() {
                Some(j) if j.2 == r.2 => j.1 = r.1,
                _ => joined.push(r),
            }
        }
        for (a, b, on) in joined {
            let p = &t.pts[a..=b];
            let (lo, hi) = (p[0].0 as f64, p[p.len() - 1].0 as f64);
            if on != heavy || hi - lo < 6.0 * z {
                continue;
            }
            let q = (p.len() / 4).max(1);
            let end = |s: &[(usize, f64, f64)]| s.iter().map(|x| x.1).sum::<f64>() / s.len() as f64;
            if (end(&p[..q]) - end(&p[p.len() - q..])).abs() > (hi - lo) * 0.2 {
                continue;
            }
            out.push(Bar {
                up: t.up,
                pos: median(p.iter().map(|x| x.1).collect()) / z,
                lo: lo / z,
                hi: hi / z,
            });
        }
    }
    out
}

/// Pieces of one line of wall, also across doors and windows, get one position.
fn align(b: &mut Vec<Bar>) {
    let n = b.len();
    let mut g: Vec<usize> = (0..n).collect();
    fn root(g: &mut Vec<usize>, mut i: usize) -> usize {
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    for i in 0..n {
        for j in 0..n {
            let (x, y) = (&b[i], &b[j]);
            if i == j || x.up != y.up || x.lo > y.lo {
                continue;
            }
            let hole = y.lo - x.hi;
            let off = (x.pos - y.pos).abs();
            if (hole >= -3.0 && hole <= 70.0 && off <= 4.6) || (hole < -3.0 && off <= 2.0) {
                let (a, c) = (root(&mut g, i), root(&mut g, j));
                // Never the two faces of a thin wall, by way of a piece between.
                let of: Vec<usize> = (0..n).map(|q| root(&mut g, q)).collect();
                let faces = a != c
                    && (0..n).filter(|&q| of[q] == a).any(|q| {
                        (0..n).filter(|&r| of[r] == c).any(|r| {
                            b[q].hi.min(b[r].hi) - b[q].lo.max(b[r].lo) > 5.0 && (b[q].pos - b[r].pos).abs() > 3.5
                        })
                    });
                if !faces {
                    g[a] = c;
                }
            }
        }
    }
    let ids: Vec<usize> = (0..n).map(|i| root(&mut g, i)).collect();
    for id in 0..n {
        let of: Vec<usize> = (0..n).filter(|&i| ids[i] == id).collect();
        if of.len() < 2 {
            continue;
        }
        let len: f64 = of.iter().map(|&i| b[i].len()).sum();
        if len <= 0.0 {
            continue;
        }
        let pos = of.iter().map(|&i| b[i].pos * b[i].len()).sum::<f64>() / len;
        for i in of {
            b[i].pos = pos;
        }
    }
    b.sort_by(|x, y| (x.up, x.pos, x.lo).partial_cmp(&(y.up, y.pos, y.lo)).unwrap());
    let mut out: Vec<Bar> = Vec::new();
    for x in b.drain(..) {
        match out.last_mut() {
            Some(l) if l.up == x.up && l.lo <= x.lo && (l.pos - x.pos).abs() < 0.01 && x.lo - l.hi <= 6.0 => l.hi = l.hi.max(x.hi),
            _ => out.push(x),
        }
    }
    *b = out;
}

const CORNER: f64 = 7.5;

/// Every end goes to the line it was drawn to.
fn corners(b: &mut [Bar]) {
    let old = b.to_vec();
    for (i, x) in b.iter_mut().enumerate() {
        let hit = |e: f64, other: f64| {
            old.iter()
                .enumerate()
                .filter(|(j, o)| {
                    *j != i
                        && o.up != x.up
                        && (o.pos - e).abs() <= CORNER
                        && x.pos >= o.lo - CORNER
                        && x.pos <= o.hi + CORNER
                        && (o.pos - other).abs() > 3.0
                })
                .map(|(_, o)| o.pos)
                .min_by(|p, q| (p - e).abs().total_cmp(&(q - e).abs()))
        };
        let (lo, hi) = (x.lo, x.hi);
        if let Some(p) = hit(lo, hi) {
            x.lo = p;
        }
        if let Some(p) = hit(hi, x.lo) {
            x.hi = p;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Wall,
    Window,
    Door,
}

/// A wall: two faces `p` and `q`, and the pieces where both are drawn.
struct Band {
    up: bool,
    p: f64,
    q: f64,
    parts: Vec<(f64, f64)>,
}

/// Whether walls `d` thick are common among `(thickness, length)`.
fn usual(some: &[(f64, f64)], d: f64) -> bool {
    let near = |c: f64| some.iter().filter(|s| (s.0 - c).abs() <= (c * 0.16).max(1.6)).map(|s| s.1).sum::<f64>();
    let most = some.iter().map(|s| near(s.0)).fold(0.0, f64::max);
    near(d) >= most * 0.22
}

/// The dashes of a section line or of an axis: in a row, each on its own.
fn drop_dashes(b: &mut Vec<Bar>) {
    let mut gone = vec![false; b.len()];
    for i in 0..b.len() {
        let mut row: Vec<usize> = (0..b.len())
            .filter(|&j| b[j].up == b[i].up && (b[j].pos - b[i].pos).abs() <= 3.5 && b[j].len() <= 75.0)
            .collect();
        row.sort_by(|&x, &y| b[x].lo.total_cmp(&b[y].lo));
        let mut from = 0;
        for e in 1..=row.len() {
            let goes_on = e < row.len() && (3.0..=75.0).contains(&(b[row[e]].lo - b[row[e - 1]].hi));
            if goes_on {
                continue;
            }
            let run = &row[from..e];
            from = e;
            let alone = |&&j: &&usize| {
                !b.iter().any(|o| {
                    o.up == b[j].up
                        && (5.5..=30.0).contains(&(o.pos - b[j].pos).abs())
                        && o.len() <= b[j].len().max(12.0) * 2.2
                        && o.hi.min(b[j].hi) - o.lo.max(b[j].lo) >= b[j].len() * 0.7
                })
            };
            if run.len() >= 4 && b[run[run.len() - 1]].hi - b[run[0]].lo >= 180.0 && run.iter().filter(alone).count() * 3 >= run.len() * 2 {
                for &j in run {
                    gone[j] = true;
                }
            }
        }
    }
    let mut i = 0;
    b.retain(|_| {
        i += 1;
        !gone[i - 1]
    });
}

/// Length of `lo..hi` at `pos` drawn by the lines of `set`, over the whole.
fn cover(set: &[Bar], up: bool, pos: f64, tol: f64, lo: f64, hi: f64) -> f64 {
    let mut v: Vec<(f64, f64)> = set
        .iter()
        .filter(|o| o.up == up && (o.pos - pos).abs() <= tol && o.hi > lo && o.lo < hi)
        .map(|o| (o.lo.max(lo), o.hi.min(hi)))
        .collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut end, mut sum) = (lo, 0.0);
    for (a, b) in v {
        sum += (b - a.max(end)).max(0.0);
        end = end.max(b);
    }
    sum / (hi - lo).max(1.0)
}

/// Faces of the walls that came out pale: a thin line at the thickness of a
/// wall from a thick one, and thin stretches between two thick ones.
fn mend(walls: &mut Vec<Bar>, thin: &[Bar], cuts: &Cuts) {
    let pale = |up: bool| cuts[usize::from(up)].1 < 1.0;
    let mut some = Vec::new();
    for x in walls.iter() {
        for y in walls.iter() {
            let over = x.hi.min(y.hi) - x.lo.max(y.lo);
            if x.up == y.up && (5.5..=26.0).contains(&(y.pos - x.pos)) && over >= 5.0 {
                some.push((y.pos - x.pos, over));
            }
        }
    }
    let mut more: Vec<Bar> = Vec::new();
    for t in thin.iter().filter(|t| t.len() >= 60.0 && pale(t.up)) {
        // Not between two faces: that is the glass.
        let beside = |side: f64| {
            walls.iter().filter(|w| w.up == t.up && (w.pos - t.pos) * side >= 5.5 && (w.pos - t.pos).abs() <= 26.0).any(|w| {
                t.hi.min(w.hi) - t.lo.max(w.lo) >= t.len() * 0.7 && usual(&some, (w.pos - t.pos).abs())
            })
        };
        let ends = [t.lo, t.hi].iter().filter(|e| {
            walls.iter().any(|w| (w.up != t.up && (w.pos - **e).abs() <= 8.0 && t.pos >= w.lo - 8.0 && t.pos <= w.hi + 8.0)
                || (w.up == t.up && (w.pos - t.pos).abs() <= 3.0 && ((w.hi - **e).abs() <= 12.0 || (w.lo - **e).abs() <= 12.0)))
        }).count();
        if beside(1.0) != beside(-1.0) && ends == 2 {
            more.push(t.clone());
        }
    }
    walls.extend(more);
    let old = walls.clone();
    for i in 0..old.len() {
        let a = &old[i];
        let Some(b) = old
            .iter()
            .filter(|b| b.up == a.up && (b.pos - a.pos).abs() <= 3.0 && b.lo > a.hi)
            .min_by(|x, y| x.lo.total_cmp(&y.lo))
        else {
            continue;
        };
        // The sides of an opening stand there.
        let stop = old.iter().any(|o| {
            o.up != a.up
                && o.len() <= 40.0
                && o.pos >= a.hi - 6.0
                && o.pos <= b.lo + 6.0
                && a.pos >= o.lo - 4.0
                && a.pos <= o.hi + 4.0
        });
        let hole = b.lo - a.hi;
        if pale(a.up) && hole <= 110.0 && !stop && cover(thin, a.up, a.pos, 3.0, a.hi, b.lo) >= 0.75 {
            walls[i].hi = b.lo + 1.0;
        }
    }
}

/// Walls half or all drawn thin: the missing face of a thick line on its own,
/// and pairs of thin lines that run from wall to wall.
fn faint(k: &Dark, walls: &mut Vec<Bar>, thin: &[Bar]) {
    let mut some = Vec::new();
    for x in walls.iter() {
        for y in walls.iter() {
            let over = x.hi.min(y.hi) - x.lo.max(y.lo);
            if x.up == y.up && (5.5..=26.0).contains(&(y.pos - x.pos)) && over >= 5.0 {
                some.push((y.pos - x.pos, over));
            }
        }
    }
    if some.is_empty() {
        return;
    }
    let mut more: Vec<Bar> = Vec::new();
    for w in walls.iter().filter(|w| w.len() >= 55.0) {
        let beside = walls
            .iter()
            .filter(|o| o.up == w.up && (5.5..=26.0).contains(&(o.pos - w.pos).abs()))
            .map(|o| (o.hi.min(w.hi) - o.lo.max(w.lo)).max(0.0))
            .sum::<f64>();
        if beside > w.len() * 0.25 {
            continue;
        }
        // A line in the ink all along it, however pale, with paper beside it.
        let (from, to) = (w.lo.max(0.0) as usize + 2, (w.hi - 2.0) as usize);
        let line = |d: f64| {
            let r = w.pos + d;
            if r < 8.0 {
                return false;
            }
            let ink = |t: usize, r: f64| (-1..=1).map(|e| k.at(w.up, t, (r.round() + e as f64) as usize)).fold(0.0, f32::max);
            let on = (from..to).filter(|t| ink(*t, r) >= 0.22).count();
            let near = (from..to).filter(|t| ink(*t, r - 4.0) >= 0.22 && ink(*t, r + 4.0) >= 0.22).count();
            on * 100 >= (to - from) * 88 && near * 3 <= to - from
        };
        let twin = (11..=52)
            .flat_map(|i| [f64::from(i) * 0.5, f64::from(i) * -0.5])
            .filter(|d| usual(&some, d.abs()) && line(*d))
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .map(|d| Bar { pos: w.pos + d - d.signum(), ..w.clone() });
        if let Some(t) = twin {
            // It ends on something, as a wall does.
            let ends = [w.lo, w.hi].iter().filter(|e| {
                walls.iter().any(|o| o.up != w.up && o.len() >= 25.0 && (o.pos - **e).abs() <= 26.0 && w.pos >= o.lo - 26.0 && w.pos <= o.hi + 26.0)
            }).count();
            if ends >= 1 {
                more.push(Bar { up: w.up, pos: t.pos, lo: w.lo, hi: w.hi });
            }
        }
    }
    walls.extend(more);
    for _ in 0..2 {
        // Lines in a row, windows and all, thick here and thin there.
        let mut rows: Vec<(Bar, Vec<Bar>)> = Vec::new();
        let mut line: Vec<&Bar> = thin.iter().chain(walls.iter()).filter(|t| t.len() >= 14.0).collect();
        line.sort_by(|a, b| a.lo.total_cmp(&b.lo));
        for t in line {
            let near = rows
                .iter_mut()
                .filter(|r| r.0.up == t.up && (r.0.pos - t.pos).abs() <= 3.0 && t.lo - r.0.hi <= 130.0)
                .min_by(|a, b| (a.0.pos - t.pos).abs().total_cmp(&(b.0.pos - t.pos).abs()));
            match near {
                Some(r) => {
                    // The middle of what is in it so far.
                    let long: f64 = r.1.iter().map(Bar::len).sum();
                    r.0.pos = (r.0.pos * long + t.pos * t.len()) / (long + t.len());
                    r.0.hi = r.0.hi.max(t.hi);
                    r.1.push(t.clone());
                }
                None => rows.push((t.clone(), vec![t.clone()])),
            }
        }
        rows.retain(|r| r.0.len() >= 100.0 && cover(&r.1, r.0.up, r.0.pos, 3.0, r.0.lo, r.0.hi) >= 0.55);
        // Where most of it is a wall already, the rest is its openings.
        let pale = |r: &Bar| cover(walls, r.up, r.pos, 4.0, r.lo, r.hi) < 0.6;
        let meets = |r: &Bar, e: f64| {
            walls.iter().any(|o| o.up != r.up && o.len() >= 40.0 && (o.pos - e).abs() <= 9.0 && r.pos >= o.lo - 9.0 && r.pos <= o.hi + 9.0)
        };
        let mut more: Vec<Bar> = Vec::new();
        for a in &rows {
            for b in &rows {
                let d = b.0.pos - a.0.pos;
                let over = a.0.hi.min(b.0.hi) - a.0.lo.max(b.0.lo);
                if a.0.up != b.0.up || !(9.0..=26.0).contains(&d) || !pale(&a.0) || !pale(&b.0) || !usual(&some, d) || over < a.0.len().max(b.0.len()) * 0.75 {
                    continue;
                }
                let n = |r: &Bar| [r.lo, r.hi].iter().filter(|e| meets(r, **e)).count();
                // At a corner two of these may meet each other.
                let turns = |r: &Bar| {
                    [r.lo, r.hi]
                        .iter()
                        .filter(|e| {
                            meets(r, **e)
                                || rows.iter().any(|o| {
                                    o.0.up != r.up
                                        && (o.0.pos - **e).abs() <= 9.0
                                        && [o.0.lo, o.0.hi].iter().any(|c| (c - r.pos).abs() <= 9.0)
                                        && rows.iter().any(|p| p.0.up == o.0.up && (9.0..=26.0).contains(&(p.0.pos - o.0.pos).abs()) && usual(&some, (p.0.pos - o.0.pos).abs()))
                                })
                        })
                        .count()
                };
                let real = n(&a.0) + n(&b.0);
                let (x, y) = (turns(&a.0), turns(&b.0));
                if (n(&a.0).max(n(&b.0)) == 2 && n(&a.0).min(n(&b.0)) >= 1) || (real >= 1 && x + y >= 3 && x.min(y) >= 1) {
                    more.extend(a.1.iter().chain(&b.1).cloned());
                }
            }
        }
        more.retain(|m| cover(walls, m.up, m.pos, 3.0, m.lo, m.hi) < 0.5);
        if more.is_empty() {
            break;
        }
        walls.extend(more);
        align(walls);
    }
}

fn bands(walls: &[Bar]) -> Vec<Band> {
    let mut body: Vec<(bool, f64, f64, f64, f64)> = Vec::new();
    for x in walls {
        for y in walls {
            let d = y.pos - x.pos;
            let (lo, hi) = (x.lo.max(y.lo), x.hi.min(y.hi));
            if x.up != y.up || !(5.5..=26.0).contains(&d) || hi - lo < 5.0 {
                continue;
            }
            body.push((x.up, x.pos, y.pos, lo, hi));
        }
    }
    if body.is_empty() {
        return Vec::new();
    }
    // Thicknesses met often are walls: a face and its glass are closer, but
    // for a short way.
    let some: Vec<(f64, f64)> = body.iter().map(|b| (b.2 - b.1, b.4 - b.3)).collect();
    // A single partition is seldom met, but nothing else runs beside it.
    let alone = |b: &(bool, f64, f64, f64, f64)| {
        b.4 - b.3 >= (b.2 - b.1) * 4.0
            && !walls.iter().any(|w| {
                w.up == b.0
                    && w.pos > b.2 - 32.0
                    && w.pos < b.1 + 32.0
                    && (w.pos - b.1).abs() > 3.5
                    && (w.pos - b.2).abs() > 3.5
                    && w.hi.min(b.4) - w.lo.max(b.3) > (b.4 - b.3) * 0.3
            })
    };
    body.retain(|b| usual(&some, b.2 - b.1) || alone(b));
    body.sort_by(|a, b| a.3.total_cmp(&b.3));
    let mut out: Vec<Band> = Vec::new();
    for b in body {
        match out
            .iter_mut()
            .find(|o| o.up == b.0 && (o.p - b.1).abs() < 5.0 && (o.q - b.2).abs() < 5.0 && b.3 - o.parts.last().unwrap().1 <= 130.0)
        {
            Some(o) => o.parts.push((b.3, b.4)),
            None => out.push(Band {
                up: b.0,
                p: b.1,
                q: b.2,
                parts: vec![(b.3, b.4)],
            }),
        }
    }
    out
}

/// Thick strokes across a wall, from face to face: the sides of an opening.
fn caps(k: &Dark, b: &Band, pen: f64) -> Vec<f64> {
    let (nt, _) = k.dims(b.up);
    let lo = (b.parts[0].0 - 130.0).max(3.0) as usize;
    let hi = ((b.parts.last().unwrap().1 + 130.0) as usize).min(nt.saturating_sub(4));
    let (r0, r1) = ((b.p + 2.5).round() as usize, (b.q - 2.5).round() as usize);
    let dark = |t: usize, a: usize, z: usize| (a..=z).map(|r| k.at(b.up, t, r) as f64).sum::<f64>() / (z + 1 - a) as f64;
    let least = |t: usize| (r0..=r1).map(|r| k.at(b.up, t, r).max(k.at(b.up, t + 1, r))).fold(1.0f32, f32::min);
    let mut out = Vec::new();
    let mut t = lo;
    while t < hi {
        if dark(t, r0, r1) < 0.45 {
            t += 1;
            continue;
        }
        let a = t;
        while t < hi && dark(t, r0, r1) >= 0.45 {
            t += 1;
        }
        let weight: f64 = (a - 1..=t).map(|t| dark(t, r0, r1)).sum();
        let mid = (a + t - 1) / 2;
        let far = (b.p as usize).saturating_sub(12);
        // The leaf of a door starts from its side, thin; a wall that goes on
        // is thick, and an axis goes on both ways.
        let past = [(far, far + 4), (b.q as usize + 8, b.q as usize + 12)];
        let both = past.iter().all(|r| dark(mid, r.0, r.1) >= 0.4);
        let goes_on = both || past.iter().any(|r| (a - 1..=t).map(|t| dark(t, r.0, r.1)).sum::<f64>() >= pen);
        if t - a <= 7 && weight >= pen && least(mid.saturating_sub(1)).max(least(mid)) > 0.3 && !goes_on {
            out.push((a..t).map(|t| t as f64 * dark(t, r0, r1)).sum::<f64>() / (a..t).map(|t| dark(t, r0, r1)).sum::<f64>());
        }
    }
    out
}

/// An open leaf: where it is hinged, which way it closes and opens, how wide.
#[derive(Clone, Debug)]
struct Leaf {
    up: bool,
    hinge: f64,
    into: f64,
    face: f64,
    out: f64,
    r: f64,
    kind: Kind,
}

/// The quarter circles drawn by the leaves of an opening: one as wide as the
/// opening, or two half as wide.
fn arcs(k: &Dark, b: &Band, lo: f64, hi: f64) -> Vec<Leaf> {
    let ink = |t: f64, r: f64| {
        (-1..=1).any(|d| (-1..=1).any(|e| {
            let (t, r) = (t.round() + d as f64, r.round() + e as f64);
            t >= 0.0 && r >= 0.0 && k.at(b.up, t as usize, r as usize) >= 0.3
        }))
    };
    let wide = hi - lo;
    for leaf in [1.0, 0.5] {
        let mut found = Vec::new();
        for (hinge, into) in [(lo, 1.0), (hi, -1.0)] {
            let one = [(b.p, -1.0), (b.q, 1.0), (b.p, 1.0), (b.q, -1.0)].iter().find_map(|&(face, out)| {
                (-3..=4).find_map(|grow| {
                    let r = wide * leaf + grow as f64 * 1.5;
                    let on = |r: f64| {
                        (0..=14)
                            .filter(|i| {
                                let (s, c) = (12.0 + *i as f64 * 66.0 / 14.0).to_radians().sin_cos();
                                ink(hinge + into * r * c, face + out * r * s)
                            })
                            .count()
                    };
                    // Not in the middle of a hatch, where there is ink all over.
                    // And the leaf itself, open.
                    let leaf = || {
                        (-3..=5).any(|o| {
                            (0..=12).filter(|i| ink(hinge + into * o as f64, face + out * r * (0.15 + *i as f64 * 0.06))).count() >= 11
                        })
                    };
                    (r >= 10.0 && on(r) >= 12 && on(r - 5.0) + on(r + 5.0) <= 11 && leaf())
                        .then_some(Leaf { up: b.up, hinge, into, face, out, r, kind: Kind::Door })
                })
            });
            found.extend(one);
        }
        if found.len() >= if leaf < 1.0 { 2 } else { 1 } {
            return found;
        }
    }
    Vec::new()
}

/// The leaves of an opening already found, wherever they fit best: the hinge
/// may stand a little inside it, and the leaf be narrower.
fn leaves_at(k: &Dark, b: &Band, lo: f64, hi: f64, glass: &[f64]) -> Vec<Leaf> {
    let ink = |t: f64, r: f64| {
        (-1..=1).any(|d| (-1..=1).any(|e| {
            let (t, r) = (t.round() + d as f64, r.round() + e as f64);
            t >= 0.0 && r >= 0.0 && k.at(b.up, t as usize, r as usize) >= 0.3
        }))
    };
    let wide = hi - lo;
    for part in [1.0, 0.5] {
        let mut found: Vec<(f64, Leaf)> = Vec::new();
        for (side, into) in [(lo, 1.0), (hi, -1.0)] {
            let mut best: Option<(f64, Leaf)> = None;
            // The leaves of a window may hang from its glass.
            let ways = [(b.p, -1.0), (b.q, 1.0), (b.p, 1.0), (b.q, -1.0)].into_iter().chain(glass.iter().flat_map(|g| [(*g, 1.0), (*g, -1.0)]));
            for (face, out) in ways {
                let past = if out > 0.0 { b.q - face } else { face - b.p };
                for shift in -5..=5 {
                    let hinge = side + into * shift as f64 * 2.0;
                    let (from, to) = (wide * part * 0.72, wide * part * 1.2 + 3.0);
                    // Across its own wall, it must come out on the other side.
                    let own = (face == b.p) == (out > 0.0);
                    let least = if face == b.p || face == b.q { (b.q - b.p) * if own { 1.8 } else { 0.9 } } else { past + 9.0 };
                    let mut r = from.max(10.0).max(least);
                    while r <= to {
                        let on = |r: f64| {
                            (0..=14)
                                .filter(|i| {
                                    let (s, c) = (8.0 + *i as f64 * 74.0 / 14.0).to_radians().sin_cos();
                                    ink(hinge + into * r * c, face + out * r * s)
                                })
                                .count() as f64
                        };
                        let arc = on(r);
                        if arc >= 12.0 {
                            let beside = on(r - 6.0) + on(r + 6.0);
                            let leaf = (0..=12).filter(|i| ink(hinge, face + out * r * (0.12 + *i as f64 * 0.065))).count() as f64;
                            let score = arc + leaf - beside * 0.5;
                            // Nothing much inside: in a hatch there are arcs everywhere.
                            let full = || {
                                [0.3, 0.45, 0.6, 0.78]
                                    .iter()
                                    .flat_map(|q| (0..7).map(move |i| (r * q, (15.0 + i as f64 * 10.0).to_radians().sin_cos())))
                                    .filter(|(r, (s, c))| ink(hinge + into * r * c, face + out * r * s))
                                    .count()
                            };
                            if leaf >= 10.0 && beside <= 11.0 && best.as_ref().map_or(true, |b| score > b.0) && full() <= 9 {
                                best = Some((score, Leaf { up: b.up, hinge, into, face, out, r, kind: Kind::Door }));
                            }
                        }
                        r += 1.0;
                    }
                }
            }
            found.extend(best);
        }
        if part == 1.0 && !found.is_empty() {
            found.sort_by(|a, b| b.0.total_cmp(&a.0));
            return vec![found.remove(0).1];
        }
        if part < 1.0 && found.len() == 2 {
            return found.into_iter().map(|f| f.1).collect();
        }
    }
    Vec::new()
}

/// Doors whose sill is drawn as strong as the wall: only a clear leaf with
/// its whole arc, and the axis across, tell them.
fn swings(k: &Dark, b: &Band, axes: &[Bar], walls: &[Bar]) -> Vec<(f64, f64)> {
    let thick = b.q - b.p;
    let ink = |t: f64, r: f64| {
        (-1..=1).any(|d| {
            let (t, r) = (t.round(), r.round() + d as f64);
            t >= 0.0 && r >= 0.0 && k.at(b.up, t as usize, r as usize) >= 0.3
        })
    };
    let (mut first, mut last) = (b.parts[0].0, b.parts[b.parts.len() - 1].1);
    // The last door of a wall may leave only a stub up to the next one.
    let stops = |o: &&Bar| o.up != b.up && o.len() >= 40.0 && o.lo <= b.p + 3.0 && o.hi >= b.q - 3.0;
    let (a, z) = (first, last);
    first = walls.iter().filter(stops).map(|o| o.pos).filter(|p| *p < a && *p > a - 100.0).fold(a, f64::min);
    last = walls.iter().filter(stops).map(|o| o.pos).filter(|p| *p > z && *p < z + 100.0).fold(z, f64::max);
    let mut all: Vec<(f64, f64, f64)> = Vec::new();
    for t in first.max(0.0) as usize..=last as usize {
        let hinge = t as f64;
        for (face, out) in [(b.p, -1.0), (b.q, 1.0)] {
            // How far the leaf goes.
            let mut end = 6.0;
            let mut miss = 0;
            while end < 100.0 && miss < 3 {
                miss = if ink(hinge, face + out * end) { 0 } else { miss + 1 };
                end += 1.0;
            }
            let end = end - f64::from(miss);
            if end < (thick * 2.2).max(24.0) || end > 96.0 {
                continue;
            }
            for into in [1.0, -1.0] {
                for off in -3..=1 {
                    let r = end + f64::from(off);
                    let on = |r: f64| {
                        (0..=20)
                            .filter(|i| {
                                let (s, c) = (6.0 + *i as f64 * 3.9).to_radians().sin_cos();
                                ink(hinge + into * r * c, face + out * r * s)
                            })
                            .count()
                    };
                    let arc = on(r);
                    if arc < 18 || on(r - 6.0) + on(r + 6.0) > 9 {
                        continue;
                    }
                    let (lo, hi) = if into > 0.0 { (hinge, hinge + r) } else { (hinge - r, hinge) };
                    if lo >= first - 4.0 && hi <= last + 4.0 && axis(k, b, axes, lo, hi) {
                        all.push((arc as f64 - on(r - 6.0) as f64 * 0.5, lo, hi));
                    }
                }
            }
        }
    }
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (_, lo, hi) in all {
        if out.iter().all(|o| hi < o.0 + 4.0 || lo > o.1 - 4.0) {
            out.push((lo, hi));
        }
    }
    out
}

/// The axis of a door crosses it and goes on past both faces.
fn axis(k: &Dark, b: &Band, axes: &[Bar], lo: f64, hi: f64) -> bool {
    let (m, r) = ((lo + hi) * 0.5, (hi - lo) * 0.2);
    (((m - r) as usize)..=((m + r) as usize)).any(|t| {
        let on = |a: f64| {
            (0..14)
                .filter(|d| (0..3).any(|o| k.at(b.up, t + o, (a + *d as f64).max(0.0) as usize) >= 0.3))
                .count()
        };
        let (x, y) = (on(b.p - 18.0), on(b.q + 5.0));
        x.min(y) >= 3 && x + y >= 10
    }) || axes.iter().any(|o| o.up != b.up && (o.pos - m).abs() <= r && o.lo <= b.p + 2.0 && o.hi >= b.q - 2.0)
}

/// The narrowest opening in a wall this thick.
fn least(b: &Band) -> f64 {
    (b.q - b.p).max(14.0)
}

/// Openings read on the ink along the two faces: stretches where the thick
/// strokes stop, with a pane of glass, a leaf or an axis there. Also the
/// pieces of wall past the last ones known.
fn gaps(k: &Dark, b: &Band, caps: &[f64], axes: &[Bar], walls: &[Bar]) -> (Vec<(f64, f64)>, Vec<(f64, f64)>) {
    let (nt, nr) = k.dims(b.up);
    let mass = |f: f64, t: usize| -> f64 {
        let f = f.round() as usize;
        (f.saturating_sub(2)..=(f + 2).min(nr - 1)).map(|r| k.at(b.up, t, r) as f64).sum()
    };
    let known: Vec<usize> = b.parts.iter().flat_map(|p| (p.0.max(0.0) as usize)..(p.1 as usize).min(nt)).collect();
    if known.len() < 12 {
        return (Vec::new(), Vec::new());
    }
    // Of the thick stretches: some of the known ones may be pale.
    let usual = [b.p, b.q].map(|f| {
        let mut m: Vec<f64> = known.iter().map(|t| mass(f, *t)).collect();
        m.sort_by(f64::total_cmp);
        m[m.len() * 7 / 10]
    });
    if usual[0].min(usual[1]) < 0.8 {
        return (Vec::new(), Vec::new());
    }
    let (first, last) = (b.parts[0].0, b.parts[b.parts.len() - 1].1);
    let from = (first - 160.0).max(2.0) as usize;
    let to = ((last + 160.0) as usize).min(nt.saturating_sub(3));
    let raw: Vec<[f64; 2]> = (from..to).map(|t| [mass(b.p, t) / usual[0], mass(b.q, t) / usual[1]]).collect();
    let weight: Vec<[f64; 2]> = (0..raw.len())
        .map(|i| {
            let near = &raw[i.saturating_sub(2)..(i + 3).min(raw.len())];
            [0, 1].map(|j| median(near.iter().map(|w| w[j]).collect()))
        })
        .collect();
    let mut runs: Vec<(usize, usize, bool)> = Vec::new();
    let merge = |v: Vec<(usize, usize, bool)>| {
        let mut out: Vec<(usize, usize, bool)> = Vec::new();
        for r in v {
            match out.last_mut() {
                Some(l) if l.2 == r.2 => l.1 = r.1,
                _ => out.push(r),
            }
        }
        out
    };
    for (i, w) in weight.iter().enumerate() {
        runs.push((from + i, from + i + 1, w[0].min(w[1]) >= 0.62));
    }
    runs = merge(runs);
    // An opening may end right on another wall.
    let crossed = |r: &(usize, usize, bool)| {
        walls.iter().any(|o| {
            o.up != b.up && o.len() >= 90.0 && o.lo <= b.p + 3.0 && o.hi >= b.q - 3.0 && o.pos >= r.0 as f64 - 2.0 && o.pos <= r.1 as f64 + 2.0
        })
    };
    // Specks in a face, then axes and leaves across an opening.
    for (solid, short) in [(false, 6), (true, 9)] {
        let n = runs.len();
        for (i, r) in runs.iter_mut().enumerate() {
            if r.2 == solid && r.1 - r.0 < short && i > 0 && i + 1 < n && !(solid && crossed(r)) {
                r.2 = !solid;
            }
        }
        runs = merge(runs);
    }
    let edge = ((b.q - b.p) * 0.22).max(2.6);
    // A line along the middle, from side to side.
    let pane = |a: usize, z: usize, part: f64| {
        z > a + 8
            && ((b.p + edge).ceil() as usize..=(b.q - edge).floor() as usize).any(|x| {
                let on = (a + 2..z - 2).filter(|t| (x - 1..=x + 1).any(|x| k.at(b.up, *t, x) >= 0.3)).count();
                on as f64 >= (z - a - 4) as f64 * part
            })
    };
    // A section line across a window parts it only in looks.
    for i in 1..runs.len().saturating_sub(1) {
        let r = runs[i];
        if r.2 && r.1 - r.0 <= 16 && !crossed(&r) && pane(runs[i - 1].0, runs[i + 1].1, 0.92) {
            runs[i].2 = false;
        }
    }
    let runs = merge(runs);
    let (mut found, mut more) = (Vec::new(), Vec::new());
    for i in 1..runs.len().saturating_sub(1) {
        let r = runs[i];
        if r.2 {
            continue;
        }
        let side = |e: f64| caps.iter().copied().filter(|c| (c - e).abs() <= 7.0).min_by(|x, y| (x - e).abs().total_cmp(&(y - e).abs())).unwrap_or(e);
        let (lo, hi) = (side(r.0 as f64), side(r.1 as f64));
        if hi - lo < least(b) || hi - lo > 130.0 {
            continue;
        }
        let part = &weight[r.0 - from..r.1 - from];
        let faint = |j: usize| part.iter().filter(|w| w[j] < 0.62).count() as f64 / part.len() as f64;
        if faint(0).min(faint(1)) < 0.4 {
            continue;
        }
        let glass = pane(r.0, r.1, 0.8);
        // Not among dots, where there is ink everywhere.
        let filled = (r.0..r.1)
            .map(|t| ((b.p + edge) as usize..=(b.q - edge) as usize).filter(|x| k.at(b.up, t, *x) >= 0.3).count())
            .sum::<usize>() as f64
            / ((r.1 - r.0) as f64 * (b.q - b.p - edge * 2.0).max(1.0));
        let glass = glass && filled <= 0.75;
        let inside = r.0 as f64 >= first - 6.0 && r.1 as f64 <= last + 6.0;
        let moves = || !arcs(k, b, lo, hi).is_empty();
        if !(glass || moves() || (inside && axis(k, b, axes, lo, hi))) {
            continue;
        }
        let next = [runs[i - 1], runs[i + 1]];
        // Past the ends only a wall goes on, not a pillar.
        if !inside && (known.len() < 40 || next.iter().any(|n| n.1 - n.0 < 10 && !crossed(n))) {
            continue;
        }
        for n in next {
            let (a, z) = (n.0 as f64, n.1 as f64);
            if (a < first - 6.0 || z > last + 6.0) && n.0 > from && n.1 < to {
                more.push((a, z));
            }
        }
        found.push((lo, hi));
    }
    (found, more)
}
/// Doors along a wall by their leaf alone: an open leaf square to the wall and
/// the quarter circle from its tip to the other side, `(lo, hi)` each.
fn doors(k: &Dark, b: &Band, walls: &[Bar], thin: &[Bar]) -> Vec<(f64, f64)> {
    let ink = |t: f64, r: f64, wide: i32| {
        (-wide..=wide).any(|d| {
            (-wide..=wide).any(|e| {
                let (t, r) = (t.round() + d as f64, r.round() + e as f64);
                t >= 0.0 && r >= 0.0 && k.at(b.up, t as usize, r as usize) >= 0.3
            })
        })
    };
    let (from, to) = (b.parts[0].0 - 80.0, b.parts.last().unwrap().1 + 80.0);
    let mut found: Vec<(f64, f64, f64)> = Vec::new();
    for (face, out) in [(b.p, -1.0), (b.q, 1.0)] {
        // The leaf: ink all the way out from the wall.
        let mut hinge = from.max(1.0);
        while hinge <= to {
            let at = |d: f64| ink(hinge, face + out * d, 0);
            let mut long = 3.0;
            while long < 80.0 && (at(long) || at(long + 1.0) || at(long + 2.0)) {
                long += 1.0;
            }
            if (14.0..80.0).contains(&long) {
                for into in [1.0, -1.0] {
                    for grow in -3..=2 {
                        let r = long + grow as f64;
                        let on = |r: f64| {
                            (1..=15)
                                .filter(|i| {
                                    let (s, c) = (*i as f64 * 5.5).to_radians().sin_cos();
                                    ink(hinge + into * r * c, face + out * r * s, 1)
                                })
                                .count()
                        };
                        // Nothing but the leaf and the axis inside the arc.
                        let clear = on(r * 0.8) + on(r * 0.62);
                        let n = on(r);
                        if n < 14 || clear > 11 || on(r + 5.0) > 7 {
                            continue;
                        }
                        let (lo, hi) = (hinge.min(hinge + into * r), hinge.max(hinge + into * r));
                        // A wall stands on both sides, thick on one at least.
                        let runs = |set: &[Bar], a: f64, z: f64| {
                            [b.p, b.q].iter().map(|f| cover(set, b.up, *f, 3.0, a, z)).fold(0.0, f64::max)
                        };
                        let side = |a: f64, z: f64| (runs(walls, a, z), runs(walls, a, z).max(runs(thin, a, z)));
                        let (l, m) = (side(lo - 12.0, lo - 2.0), side(hi + 2.0, hi + 12.0));
                        if l.0.max(m.0) >= 0.6 && l.1.min(m.1) >= 0.5 {
                            found.push((n as f64 - clear as f64 * 0.3, lo, hi));
                        }
                    }
                }
            }
            hinge += 1.0;
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (_, lo, hi) in found {
        if out.iter().all(|o| hi < o.0 + 4.0 || lo > o.1 - 4.0) {
            out.push((lo, hi));
        }
    }
    // Two leaves that meet belong to one opening.
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut one: Vec<(f64, f64)> = Vec::new();
    for d in out {
        match one.last_mut() {
            Some(l) if d.0 - l.1 <= 9.0 => l.1 = d.1,
            _ => one.push(d),
        }
    }
    one
}
/// Windows and doors: the stretches of a wall between two strokes across it
/// where a face is missing or thin. Thick lines drawn there leave the walls.
fn openings(k: &Dark, walls: &mut Vec<Bar>, thin: &[Bar], axes: &[Bar], pen: f64, moving: &mut Vec<Leaf>) -> Vec<(Kind, Bar)> {
    let mut out = Vec::new();
    let mut worn: Vec<Bar> = Vec::new();
    let mut all = bands(walls);
    // A pane of glass and its sill, drawn thick, are no wall of their own: one
    // of the two lies inside a longer wall that passes there.
    let long = |b: &Band| b.parts.iter().map(|p| p.1 - p.0).sum::<f64>();
    let of: Vec<(bool, f64, f64, f64, f64)> = all.iter().map(|b| (b.up, b.p, b.q, b.parts[0].0, b.parts.last().unwrap().1)).collect();
    all.retain(|b| {
        long(b) > 130.0
            || !of.iter().any(|o| {
                let edge = ((o.2 - o.1) * 0.22).max(2.6);
                let (lo, hi) = (b.parts[0].0, b.parts.last().unwrap().1);
                let within = |f: f64| f > o.1 + edge && f < o.2 - edge;
                o.0 == b.up
                    && within(b.p) != within(b.q)
                    && b.p >= o.1 - 12.0
                    && b.q <= o.2 + 12.0
                    && ((o.3 <= lo - 8.0 && o.4 >= lo - 25.0) || (o.4 >= hi + 8.0 && o.3 <= hi + 25.0))
                    && o.4 - o.3 > long(b) * 2.0
            })
    });
    for b in all {
        let mut cap = caps(k, &b, pen);
        // Dots and scribbles between the faces, not the sides of openings.
        if cap.len() >= 7 && (cap[cap.len() - 1] - cap[0]) / (cap.len() as f64) < 24.0 {
            cap.clear();
        }
        let mut cuts: Vec<(f64, bool)> = cap.iter().map(|c| (*c, true)).collect();
        for e in b.parts.iter().flat_map(|p| [p.0, p.1]) {
            if !cap.iter().any(|c| (c - e).abs() <= 6.0) {
                cuts.push((e, false));
            }
        }
        // What is this close to a face is the face itself, not quite level.
        let edge = ((b.q - b.p) * 0.22).max(2.6);
        // A pane of glass starts and ends with its window.
        for o in thin.iter().chain(walls.iter()).filter(|o| {
            o.up == b.up && o.pos > b.p + 2.6 && o.pos < b.q - 2.6 && (15.0..=130.0).contains(&o.len())
        }) {
            let inside = b.parts[0].0 - 6.0 <= o.lo && o.hi <= b.parts.last().unwrap().1 + 6.0;
            // Its sides are drawn already.
            let mid = (o.lo + o.hi) * 0.5;
            let before = cap.iter().copied().filter(|c| *c <= mid).fold(f64::MIN, f64::max);
            let after = cap.iter().copied().filter(|c| *c > mid).fold(f64::MAX, f64::min);
            if inside && o.pos - b.p >= edge && b.q - o.pos >= edge && after - before > 130.0 {
                for e in [o.lo, o.hi] {
                    match cuts.iter_mut().find(|c| (c.0 - e).abs() <= 6.0) {
                        Some(c) => c.1 = true,
                        None => cuts.push((e, true)),
                    }
                }
            }
        }
        // Dots and scribbles again.
        let sure = cuts.iter().filter(|c| c.1).count();
        let ends = cuts.iter().fold((f64::MAX, f64::MIN), |e, c| (e.0.min(c.0), e.1.max(c.0)));
        if sure >= 9 && (ends.1 - ends.0) / (sure as f64) < 28.0 {
            cuts.retain(|c| !c.1);
        }
        // A grating: its bars are no sides either.
        let at: Vec<f64> = cuts.iter().map(|c| c.0).collect();
        cuts.retain(|c| at.iter().filter(|a| (**a - c.0).abs() <= 45.0).count() <= 5);
        // Doors drawn on a wall whose faces go on, seen by their leaf.
        let (seen, more) = gaps(k, &b, &cap, axes, walls);
        let mut leaves = doors(k, &b, walls, thin);
        leaves.retain(|d| seen.iter().all(|s| d.1 < s.0 + 4.0 || d.0 > s.1 - 4.0));
        leaves.extend(&seen);
        for s in swings(k, &b, axes, walls) {
            if leaves.iter().all(|d| s.1 < d.0 + 4.0 || s.0 > d.1 - 4.0) {
                leaves.push(s);
            }
        }
        for (mut lo, mut hi) in more {
            // Up to the wall it ends on, not across it.
            for o in walls.iter().filter(|o| o.up != b.up && o.len() >= 30.0 && o.lo <= b.q + 3.0 && o.hi >= b.p - 3.0) {
                if (lo..lo + 9.0).contains(&o.pos) {
                    lo = o.pos;
                }
                if (hi - 9.0..hi).contains(&o.pos) {
                    hi = o.pos;
                }
            }
            for f in [b.p, b.q] {
                if self::cover(walls, b.up, f, 3.0, lo, hi) < 0.8 {
                    worn.push(Bar { up: b.up, pos: f, lo, hi });
                }
            }
        }
        for d in &leaves {
            cuts.retain(|c| c.0 < d.0 - 6.0 || c.0 > d.1 + 6.0);
            cuts.extend([(d.0, true), (d.1, true)]);
        }
        cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (first, last) = (b.parts[0].0 - 6.0, b.parts.last().unwrap().1 + 6.0);
        let cover = |set: &[Bar], f: f64, tol: f64, lo: f64, hi: f64| -> f64 {
            set.iter()
                .filter(|o| o.up == b.up && (o.pos - f).abs() <= tol)
                .map(|o| (o.hi.min(hi) - o.lo.max(lo)).max(0.0))
                .sum::<f64>()
                / (hi - lo)
        };
        for w in cuts.windows(2) {
            let ((lo, c0), (hi, c1)) = (w[0], w[1]);
            if hi - lo < least(&b) || hi - lo > 130.0 {
                continue;
            }
            // What is left beside an opening is its frame.
            if hi - lo < 30.0 && !seen.contains(&(lo, hi)) && seen.iter().any(|s| (s.0 - hi).abs() <= 8.0 || (s.1 - lo).abs() <= 8.0) {
                continue;
            }
            let faces = [cover(walls, b.p, 3.0, lo, hi), cover(walls, b.q, 3.0, lo, hi)];
            let mut glass: Vec<f64> = thin
                .iter()
                .chain(walls.iter())
                .filter(|o| o.up == b.up && o.pos > b.p + edge && o.pos < b.q - edge && o.hi.min(hi) - o.lo.max(lo) > (hi - lo) * 0.3)
                .map(|o| o.pos)
                .collect();
            glass.sort_by(f64::total_cmp);
            glass.dedup_by(|x, y| (*x - *y).abs() < 2.0);
            glass.retain(|g| cover(thin, *g, 2.0, lo, hi) + cover(walls, *g, 2.0, lo, hi) >= 0.6);
            let inside = lo >= first && hi <= last;
            let leaf = leaves.contains(&(lo, hi));
            let open = if leaf {
                true
            } else if c0 && c1 {
                faces[0].min(faces[1]) < 0.55 || !glass.is_empty()
            } else {
                inside && faces[0].max(faces[1]) < 0.45
            };
            if !open {
                continue;
            }
            // Without its sides, something must be drawn there: two walls that
            // end one before the other are not the sides of a door.
            let sure = arcs(k, &b, lo, hi);
            let mut turn = leaves_at(k, &b, lo, hi, &glass);
            // A leaf hangs from a side of its opening; what stands in the
            // middle is the axis.
            turn.retain(|l| (l.hinge - lo).abs().min((l.hinge - hi).abs()) <= 14.0 && l.r <= hi - lo + 14.0);
            if turn.is_empty() {
                turn = sure.clone();
            }
            let by_ink = seen.contains(&(lo, hi));
            let swings = (leaf && !by_ink) || !sure.is_empty();
            if !swings && !by_ink && !(c0 && c1) && glass.is_empty() && cover(thin, b.p, 5.0, lo, hi).max(cover(thin, b.q, 5.0, lo, hi)) < 0.4 {
                continue;
            }
            if !inside && glass.is_empty() && cover(thin, b.p, 5.0, lo, hi).max(cover(thin, b.q, 5.0, lo, hi)) < 0.5 {
                continue;
            }
            // No wall starts from inside an opening, and none is found twice.
            let met = walls
                .iter()
                .any(|o| o.up != b.up && o.len() > 30.0 && o.pos > lo + 7.0 && o.pos < hi - 7.0 && o.lo <= b.q + 4.0 && o.hi >= b.p - 4.0);
            let twice = out.iter().any(|(_, o): &(Kind, Bar)| {
                o.up == b.up && o.pos >= b.p - 6.0 && o.pos <= b.q + 6.0 && o.hi.min(hi) - o.lo.max(lo) > 0.3 * (hi - lo).min(o.len())
            });
            if (met && !by_ink) || twice {
                continue;
            }
            // A wall goes on past each side, or another one stands there:
            // the leaf of a door has two faces too, but ends in the open.
            let held = |e: f64, side: f64| {
                b.parts.iter().any(|p| if side > 0.0 { p.1 >= e + 5.0 } else { p.0 <= e - 5.0 })
                    || walls.iter().any(|o| {
                        o.up != b.up && (o.pos - e).abs() <= 7.0 && o.len() >= b.q - b.p + 8.0 && o.lo <= b.q + 3.0 && o.hi >= b.p - 3.0
                    })
            };
            if !leaf && (!held(lo, -1.0) || !held(hi, 1.0)) {
                continue;
            }
            // Both faces go on, only paler: worn ink.
            let drawn = |f: f64| cover(thin, f, 3.0, lo, hi) + cover(walls, f, 3.0, lo, hi);
            if !(c0 && c1) && glass.is_empty() && drawn(b.p).min(drawn(b.q)) >= 0.8 && !swings {
                for f in [b.p, b.q] {
                    worn.push(Bar { up: b.up, pos: f, lo: lo - 1.0, hi: hi + 1.0 });
                }
                continue;
            }
            let axis = axis(k, &b, axes, lo, hi);
            let bare = glass.is_empty() && cover(thin, b.p, 3.0, lo, hi).max(cover(thin, b.q, 3.0, lo, hi)) < 0.3;
            // The leaves of a window open too, over its glass.
            // One leaf as wide as a person is a door, whatever its sill.
            let single = turn.len() == 1 && (hi - lo >= (b.q - b.p) * 2.2 || turn[0].r >= (hi - lo) * 0.75);
            let pair = (leaf || turn.len() == 2) && !single && !glass.is_empty() && b.q - b.p >= 9.0;
            let kind = if (axis && glass.is_empty()) || bare || (swings && !pair) || (single && turn[0].r >= (b.q - b.p) * 1.6) { Kind::Door } else { Kind::Window };
            moving.extend(turn.into_iter().map(|l| Leaf { kind, ..l }));
            // Take the thick lines out of the opening.
            let mut left = Vec::new();
            for o in walls.drain(..) {
                if o.up != b.up || o.pos < b.p - 4.0 || o.pos > b.q + 4.0 || o.hi <= lo + 1.0 || o.lo >= hi - 1.0 {
                    left.push(o);
                    continue;
                }
                if o.lo < lo - 2.0 {
                    left.push(Bar { hi: lo, ..o.clone() });
                }
                if o.hi > hi + 2.0 {
                    left.push(Bar { lo: hi, ..o });
                }
            }
            *walls = left;
            for f in [b.p, b.q].into_iter().chain(glass) {
                out.push((kind, Bar { up: b.up, pos: f, lo, hi }));
            }
            // Nor does anything stand across it.
            walls.retain(|o| o.up == b.up || o.pos <= lo + 3.0 || o.pos >= hi - 3.0 || o.lo < b.p - 5.0 || o.hi > b.q + 5.0);
            for e in [lo, hi] {
                walls.retain(|o| !(o.up != b.up && (o.pos - e).abs() <= 4.0 && o.lo >= b.p - 4.0 && o.hi <= b.q + 4.0));
                walls.push(Bar {
                    up: !b.up,
                    pos: e,
                    lo: b.p,
                    hi: b.q,
                });
                for f in [b.p, b.q] {
                    for o in walls.iter_mut().filter(|o| o.up == b.up && (o.pos - f).abs() <= 3.0) {
                        if (o.lo - e).abs() <= 6.0 {
                            o.lo = e;
                        }
                        if (o.hi - e).abs() <= 6.0 {
                            o.hi = e;
                        }
                    }
                }
            }
        }
    }
    // Between an opening and the wall it is cut in, one face may be lost.
    for (i, (_, h)) in out.iter().enumerate() {
        let Some(far) = out
            .iter()
            .enumerate()
            .filter(|(j, (_, o))| *j != i && o.up == h.up && (o.lo - h.lo).abs() < 1.0 && (o.hi - h.hi).abs() < 1.0 && (o.pos - h.pos).abs() <= 27.0)
            .map(|(_, (_, o))| o.pos)
            .max_by(|a, b| (a - h.pos).abs().total_cmp(&(b - h.pos).abs()))
        else {
            continue;
        };
        let on = |pos: f64, e: f64| walls.iter().any(|o| o.up == h.up && (o.pos - pos).abs() <= 3.0 && o.lo <= e && o.hi >= e);
        for (e, side) in [(h.lo, -1.0), (h.hi, 1.0)] {
            if on(h.pos, e + side * 4.0) {
                continue;
            }
            let next = walls
                .iter()
                .filter(|o| o.up == h.up && (o.pos - h.pos).abs() <= 3.0)
                .map(|o| if side > 0.0 { o.lo } else { o.hi })
                .filter(|n| (3.0..=48.0).contains(&((n - e) * side)))
                .min_by(|a, b| (a - e).abs().total_cmp(&(b - e).abs()));
            let Some(n) = next else { continue };
            let (a, z) = (e.min(n), e.max(n));
            let other = out.iter().any(|(_, o)| o.up == h.up && (o.pos - h.pos).abs() <= 27.0 && o.lo < z - 4.0 && o.hi > a + 4.0);
            if !other && cover(walls, h.up, far, 3.0, a, z) >= 0.8 {
                worn.push(Bar { up: h.up, pos: h.pos, lo: a, hi: z });
            }
        }
    }
    if !worn.is_empty() {
        walls.extend(worn);
        align(walls);
    }
    out
}

/// Short strokes that end in the open, on their own: leaves of doors, steps.
fn drop_strays(b: &mut Vec<Bar>, holes: &[(Kind, Bar)]) {
    loop {
        let old = b.clone();
        b.retain(|x| {
            if x.len() > 75.0 {
                return true;
            }
            let joined = |e: f64| {
                old.iter().chain(holes.iter().map(|h| &h.1)).any(|o| {
                    (o.up != x.up && (o.pos - e).abs() <= 3.0 && x.pos >= o.lo - 3.0 && x.pos <= o.hi + 3.0)
                        || (o.up == x.up && (o.pos - x.pos).abs() <= 3.0 && ((o.lo - e).abs() <= 3.0 || (o.hi - e).abs() <= 3.0) && (o.lo, o.hi) != (x.lo, x.hi))
                })
            };
            let twin = old.iter().any(|o| {
                o.up == x.up
                    && (5.5..=30.0).contains(&(o.pos - x.pos).abs())
                    && o.hi.min(x.hi) - o.lo.max(x.lo) >= x.len() * 0.6
                    && o.len() >= x.len() * 0.6
            });
            // A comb of strokes comes from dots along a line.
            let comb = x.len() <= 25.0
                && old
                    .iter()
                    .filter(|o| o.up == x.up && o.len() <= 25.0 && (o.pos - x.pos).abs() <= 40.0 && o.hi.min(x.hi) - o.lo.max(x.lo) >= x.len().min(o.len()) * 0.4)
                    .count()
                    >= 6;
            (joined(x.lo) && joined(x.hi)) || (twin && !comb)
        });
        if b.len() == old.len() {
            break;
        }
    }
}

/// Drop what is not a building: letters, arrows, specks.
fn sound(b: Vec<Bar>, holes: &mut Vec<(Kind, Bar)>) -> Vec<Bar> {
    let real = b.len();
    let mut b = b;
    b.extend(holes.iter().map(|h| h.1.clone()));
    let n = b.len();
    let ends = |x: &Bar| [(x.lo, x.pos), (x.hi, x.pos)];
    let mut some = Vec::new();
    for x in &b[..real] {
        for y in &b[..real] {
            let over = x.hi.min(y.hi) - x.lo.max(y.lo);
            if x.up == y.up && (5.5..=26.0).contains(&(y.pos - x.pos)) && over >= 5.0 {
                some.push((y.pos - x.pos, over));
            }
        }
    }
    let touch = |x: &Bar, y: &Bar| -> bool {
        if x.up == y.up {
            // The two faces of a wall hold together.
            let (d, over) = ((x.pos - y.pos).abs(), x.hi.min(y.hi) - x.lo.max(y.lo));
            return (5.5..=26.0).contains(&d) && over >= 40.0 && usual(&some, d);
        }
        y.pos >= x.lo - 1.5 && y.pos <= x.hi + 1.5 && x.pos >= y.lo - 1.5 && x.pos <= y.hi + 1.5
    };
    let mut id = vec![usize::MAX; n];
    let mut keep = vec![false; n];
    let mut small: Vec<Vec<usize>> = Vec::new();
    for s in 0..n {
        if id[s] != usize::MAX {
            continue;
        }
        let mut set = vec![s];
        id[s] = s;
        let mut k = 0;
        while k < set.len() {
            let i = set[k];
            k += 1;
            for j in 0..n {
                if id[j] == usize::MAX && touch(&b[i], &b[j]) {
                    id[j] = s;
                    set.push(j);
                }
            }
        }
        let size = |up: bool| {
            let v: Vec<f64> = set
                .iter()
                .flat_map(|&i| if b[i].up == up { vec![b[i].lo, b[i].hi] } else { vec![b[i].pos] })
                .collect();
            v.iter().cloned().fold(f64::MIN, f64::max) - v.iter().cloned().fold(f64::MAX, f64::min)
        };
        let closed = set.len() >= 4
            && set
                .iter()
                .filter(|&&i| {
                    ends(&b[i])
                        .iter()
                        .all(|e| set.iter().any(|&j| b[j].up != b[i].up && (b[j].pos - e.0).abs() < 1.5))
                })
                .count()
                >= 4
            && size(true).min(size(false)) >= 14.0;
        let big = size(true).max(size(false)) >= 60.0;
        for &i in &set {
            // A lone line, or one with a tick at its end, is no wall.
            keep[i] = closed || (big && set.len() >= 3);
        }
        if !closed && !big && size(true).max(size(false)) >= 18.0 {
            small.push(set);
        }
    }
    // Tables and notes far from the house have strokes in pairs too.
    let mut groups: std::collections::HashMap<usize, [f64; 5]> = std::collections::HashMap::new();
    for i in (0..n).filter(|&i| keep[i]) {
        let x = &b[i];
        let a = if x.up { [x.pos, x.lo, x.pos, x.hi] } else { [x.lo, x.pos, x.hi, x.pos] };
        let g = groups.entry(id[i]).or_insert([f64::MAX, f64::MAX, f64::MIN, f64::MIN, 0.0]);
        *g = [g[0].min(a[0]), g[1].min(a[1]), g[2].max(a[2]), g[3].max(a[3]), g[4] + x.len()];
    }
    if let Some(main) = groups.values().copied().max_by(|a, b| a[4].total_cmp(&b[4])) {
        let far = (main[2] - main[0]).max(main[3] - main[1]) * 0.35;
        for i in 0..n {
            let Some(g) = groups.get(&id[i]).filter(|_| keep[i]) else { continue };
            let away = (g[0] - main[2]).max(main[0] - g[2]).max(g[1] - main[3]).max(main[1] - g[3]);
            if (g[4] < main[4] * 0.12 && away > far) || (g[4] < main[4] * 0.3 && away > far * 1.6) {
                keep[i] = false;
            }
        }
    }
    // A short piece near the house belongs to it.
    let house = keep.clone();
    let area = |x: &Bar| {
        if x.up {
            [x.pos, x.lo, x.pos, x.hi]
        } else {
            [x.lo, x.pos, x.hi, x.pos]
        }
    };
    for set in small {
        let near = set.iter().any(|&i| {
            let a = area(&b[i]);
            (0..n).any(|j| {
                house[j] && {
                    let c = area(&b[j]);
                    (a[0] - c[2])
                        .max(c[0] - a[2])
                        .max(0.0)
                        .hypot((a[1] - c[3]).max(c[1] - a[3]).max(0.0))
                        <= 25.0
                }
            })
        });
        for i in set {
            keep[i] = near;
        }
    }
    let mut i = real;
    holes.retain(|_| {
        i += 1;
        keep[i - 1]
    });
    b.truncate(real);
    b.into_iter().zip(keep).filter(|x| x.1).map(|x| x.0).collect()
}

/// How many times larger than usual the walls of this sheet are drawn. The
/// steps that follow expect them some 6 to 26 pixels thick.
fn size(walls: &[Bar]) -> f64 {
    // From each thick line to the next one beside it: `(distance, length)`.
    let mut by: Vec<(f64, f64)> = Vec::new();
    for x in walls.iter().filter(|x| x.len() >= 20.0) {
        let next = walls
            .iter()
            .filter(|y| y.up == x.up && y.pos - x.pos > 4.0 && y.hi.min(x.hi) - y.lo.max(x.lo) >= (y.pos - x.pos) * 1.2)
            .min_by(|a, b| a.pos.total_cmp(&b.pos));
        if let Some(y) = next {
            by.push((y.pos - x.pos, y.hi.min(x.hi) - y.lo.max(x.lo)));
        }
    }
    let near = |d: f64| by.iter().filter(|b| (b.0 / d - 1.0).abs() <= 0.12).map(|b| b.1).sum::<f64>();
    let most = by.iter().filter(|b| b.0 <= 160.0).map(|b| near(b.0)).fold(0.0, f64::max);
    let common = |b: &&(f64, f64)| near(b.0) >= most * 0.3;
    let Some(least) = by.iter().filter(common).map(|b| b.0).min_by(f64::total_cmp) else {
        return 1.0;
    };
    // A house may have few partitions: long and alone, they count all the same.
    let most_common = by.iter().filter(common).map(|b| b.0).fold(least, f64::max);
    let least = by
        .iter()
        .filter(|b| b.0 >= most_common / 3.6 && b.1 >= b.0 * 5.0 && near(b.0) >= most * 0.1)
        .map(|b| b.0)
        .fold(least, f64::min);
    // Outer walls are up to some three times as thick as the partitions.
    let top = by.iter().filter(common).map(|b| b.0).filter(|d| *d <= least * 3.6).fold(least, f64::max);
    let mid = (least * top).sqrt();
    if (8.0..=17.0).contains(&mid) && least >= 6.0 && top <= 25.0 {
        1.0
    } else {
        (mid / 12.0).clamp(0.4, 12.0)
    }
}

/// The sheet `z` times smaller, each pixel the mean of those it covers.
fn shrink(g: &GrayImage, z: f64) -> GrayImage {
    let (w, h) = ((g.w as f64 / z).ceil() as usize, (g.h as f64 / z).ceil() as usize);
    let mut out = GrayImage::new(w, h, 255);
    let of = |i: usize, n: usize| {
        let a = ((i as f64 * z).round() as usize).min(n - 1);
        (a, (((i + 1) as f64 * z).round() as usize).clamp(a + 1, n))
    };
    for y in 0..h {
        let (y0, y1) = of(y, g.h);
        for x in 0..w {
            let (x0, x1) = of(x, g.w);
            let mut sum = 0usize;
            for v in y0..y1 {
                for u in x0..x1 {
                    sum += g.get(u, v) as usize;
                }
            }
            out.set(x, y, (sum / ((y1 - y0) * (x1 - x0))) as u8);
        }
    }
    out
}

/// Walls and openings found, the parting weights and the size of the sheet.
/// The last tells a sheet with one pen.
type Built = (Cuts, f64, Vec<(Kind, Bar)>, Vec<Leaf>, bool);

/// An opening: the hole in a wall between two sides, with its glass if it is
/// a window.
#[derive(Clone, Debug)]
struct Pane {
    up: bool,
    p: f64,
    q: f64,
    lo: f64,
    hi: f64,
    glass: Vec<f64>,
}

/// Cut the known openings in the walls.
fn glaze(k: &Dark, walls: &mut Vec<Bar>, panes: &[Pane], moving: &mut Vec<Leaf>) -> Vec<(Kind, Bar)> {
    let mut holes = Vec::new();
    for w in panes {
        let kind = if w.glass.is_empty() { Kind::Door } else { Kind::Window };
        if kind == Kind::Door {
            let b = Band { up: w.up, p: w.p, q: w.q, parts: vec![(w.lo - 9.0, w.lo), (w.hi, w.hi + 9.0)] };
            moving.extend(leaves_at(k, &b, w.lo, w.hi, &[]).into_iter().filter(|l| (l.hinge - w.lo).abs().min((l.hinge - w.hi).abs()) <= 8.0));
        }
        let mut left = Vec::new();
        for o in walls.drain(..) {
            if o.up != w.up || o.pos < w.p - 4.0 || o.pos > w.q + 4.0 || o.hi <= w.lo + 1.0 || o.lo >= w.hi - 1.0 {
                left.push(o);
                continue;
            }
            if o.lo < w.lo - 2.0 {
                left.push(Bar { hi: w.lo, ..o.clone() });
            }
            if o.hi > w.hi + 2.0 {
                left.push(Bar { lo: w.hi, ..o });
            }
        }
        *walls = left;
        // Scraps of its axis.
        walls.retain(|o| !(o.up != w.up && o.pos > w.lo + 8.0 && o.pos < w.hi - 8.0 && o.lo >= w.p - 6.0 && o.hi <= w.q + 6.0));
        // On the faces of the wall it is cut in.
        let face = |f: f64| {
            walls
                .iter()
                .filter(|o| o.up == w.up && (o.pos - f).abs() <= 4.0 && ((o.hi - w.lo).abs() <= 6.0 || (o.lo - w.hi).abs() <= 6.0))
                .map(|o| o.pos)
                .min_by(|a, b| (a - f).abs().total_cmp(&(b - f).abs()))
                .unwrap_or(f)
        };
        let (p, q) = (face(w.p), face(w.q));
        for e in [w.lo, w.hi] {
            walls.retain(|o| !(o.up != w.up && (o.pos - e).abs() <= 4.0 && o.lo >= p - 4.0 && o.hi <= q + 4.0));
            walls.push(Bar { up: !w.up, pos: e, lo: p, hi: q });
        }
        for f in [p, q].into_iter().chain(w.glass.iter().copied()) {
            holes.push((kind, Bar { up: w.up, pos: f, lo: w.lo, hi: w.hi }));
        }
    }
    holes
}

/// The walls of a sheet drawn with one pen, told by their shape: two lines
/// side by side, as far from each other as walls are here, closed at the ends.
/// Returns the strokes of the walls, all the others and the windows.
fn outlined(all: &[Bar]) -> Option<(Vec<Bar>, Vec<Bar>, Vec<Pane>)> {
    // One stroke broken by a speck is one line.
    let mut lines: Vec<Bar> = Vec::new();
    let mut order: Vec<&Bar> = all.iter().collect();
    order.sort_by(|a, b| a.lo.total_cmp(&b.lo));
    for b in order {
        match lines.iter_mut().find(|l| l.up == b.up && (l.pos - b.pos).abs() <= 3.6 && b.lo - l.hi <= 7.0) {
            Some(l) => {
                let (m, n) = (l.len(), b.len());
                l.pos = (l.pos * m + b.pos * n) / (m + n).max(1.0);
                l.hi = l.hi.max(b.hi);
            }
            None => lines.push(b.clone()),
        }
    }
    const TOL: f64 = 5.0;
    // Lines across, from one face to the other and no further.
    let across = |up: bool, p: f64, q: f64, lo: f64, hi: f64| -> Vec<f64> {
        let mut v: Vec<f64> = lines
            .iter()
            .filter(|o| o.up != up && o.pos >= lo - TOL && o.pos <= hi + TOL && o.lo <= p + TOL && o.hi >= q - TOL)
            .filter(|o| o.lo >= p - TOL || o.hi <= q + TOL)
            .map(|o| o.pos)
            .collect();
        v.sort_by(f64::total_cmp);
        v.dedup_by(|a, b| (*a - *b).abs() < 4.0);
        v
    };
    // An axis goes on past both faces, and is short.
    let axis = |up: bool, p: f64, q: f64, lo: f64, hi: f64| {
        lines.iter().any(|o| {
            let d = q - p;
            o.up != up
                && o.lo < p - d * 0.4
                && o.hi > q + d * 0.4
                && o.len() <= d * 8.0
                && (o.pos - (lo + hi) * 0.5).abs() <= (hi - lo) * 0.2
        })
    };
    let ends_on = |l: &Bar, e: f64, tol: f64| lines.iter().any(|o| o.up != l.up && (o.pos - e).abs() <= tol && l.pos >= o.lo - TOL && l.pos <= o.hi + TOL);
    struct Piece {
        i: usize,
        j: usize,
        d: f64,
        lo: f64,
        hi: f64,
        caps: usize,
        shut: bool,
    }
    let mut pieces: Vec<Piece> = Vec::new();
    for (i, x) in lines.iter().enumerate() {
        for (j, y) in lines.iter().enumerate() {
            let d = y.pos - x.pos;
            let (lo, hi) = (x.lo.max(y.lo), x.hi.min(y.hi));
            if x.up != y.up || !(4.0..=90.0).contains(&d) || hi - lo < 6.0 {
                continue;
            }
            let caps = across(x.up, x.pos, y.pos, lo, hi);
            let mut cuts = vec![lo];
            cuts.extend(caps.iter().copied().filter(|c| *c > lo + TOL && *c < hi - TOL));
            cuts.push(hi);
            for w in cuts.windows(2) {
                let (a, z) = (w[0], w[1]);
                // Paper all along between the two.
                let edge = (d * 0.18).max(2.5);
                let full = lines.iter().any(|o| {
                    o.up == x.up && o.pos > x.pos + edge && o.pos < y.pos - edge && o.hi.min(z) - o.lo.max(a) > (z - a) * 0.3
                });
                if full || z - a < d * 0.55 || axis(x.up, x.pos, y.pos, a, z) {
                    continue;
                }
                // Again and again at the same step: treads, tiles, a hatch.
                let again = [x.pos - 2.0 * d, x.pos - d, y.pos + d, y.pos + 2.0 * d]
                    .iter()
                    .filter(|p| cover(&lines, x.up, **p, (d * 0.16).max(3.0), a, z) >= 0.5)
                    .count();
                if again >= 2 {
                    continue;
                }
                let cap = |e: f64| caps.iter().any(|c| (c - e).abs() <= TOL);
                // Between two sides, with a third line just past a face: the
                // sill of a window and its glass.
                let sill = lines.iter().any(|o| {
                    let past = (x.pos - o.pos).max(o.pos - y.pos);
                    o.up == x.up && past > 3.6 && past <= d * 0.55 && o.hi.min(z) - o.lo.max(a) >= (z - a) * 0.7 && {
                        // Not the edge of a floor of tiles.
                        let from = |t: &&Bar| t.up != o.up && t.pos > a && t.pos < z && (t.lo - o.pos).abs().min((t.hi - o.pos).abs()) <= TOL;
                        lines.iter().filter(from).count() < 3
                    }
                });
                if sill && cap(a) && cap(z) && z - a >= d * 1.2 {
                    continue;
                }
                let shut = |e: f64, way: f64| {
                    let goes = |l: &Bar| if way > 0.0 { l.hi > e + d * 0.4 } else { l.lo < e - d * 0.4 };
                    cap(e) || (!(goes(x) && goes(y)) && [x, y].iter().all(|l| goes(l) || ends_on(l, if way > 0.0 { l.hi } else { l.lo }, (d * 0.4).max(TOL))))
                };
                // Or both faces stop together, in the open.
                let stop = |e: f64, way: f64| {
                    let end = |l: &Bar| if way > 0.0 { l.hi } else { l.lo };
                    z - a >= d * 2.0 && (end(x) - e).abs().max((end(y) - e).abs()) <= d * 1.1
                };
                let (s0, s1) = (shut(a, -1.0), shut(z, 1.0));
                if (s0 && s1) || (s0 && stop(z, 1.0)) || (s1 && stop(a, -1.0)) {
                    pieces.push(Piece { i, j, d, lo: a, hi: z, caps: if s0 && s1 { usize::from(cap(a)) + usize::from(cap(z)) } else { 0 }, shut: s0 && s1 });
                }
            }
        }
    }
    // The thickness of the walls: the one met along most of the drawing.
    let some: Vec<(f64, f64)> = pieces.iter().filter(|p| p.hi - p.lo >= p.d * 1.5).map(|p| (p.d, p.hi - p.lo)).collect();
    let near = |d: f64| some.iter().filter(|s| (s.0 / d - 1.0).abs() <= 0.16).map(|s| s.1).sum::<f64>();
    let main = some.iter().filter(|s| s.0 >= 8.0).map(|s| s.0).max_by(|a, b| (near(*a) / a.powf(0.3)).total_cmp(&(near(*b) / b.powf(0.3))))?;
    let most = near(main);
    let wall = |d: f64| d >= main / 3.6 && d <= main * 1.6 && near(d) >= most * 0.22;
    let mut keep: Vec<bool> = pieces.iter().map(|p| {
        // Closed and long, it needs no others as thick.
        let own = p.shut && p.d >= main * 0.3 && p.d <= main * 1.3 && p.hi - p.lo >= p.d * 4.0;
        own || (wall(p.d) && (p.hi - p.lo >= p.d * 1.5 || p.caps >= 1))
    }).collect();
    // Both directions, several pieces, a fair length: or it is no building.
    let long = |up: bool| pieces.iter().zip(&keep).filter(|(p, k)| **k && lines[p.i].up == up).map(|(p, _)| p.hi - p.lo).sum::<f64>();
    let count = keep.iter().filter(|k| **k).count();
    if count < 6 || long(true).min(long(false)) < main * 10.0 || long(true) + long(false) < main * 40.0 {
        return None;
    }
    // The glass of a window and the face beside it are no wall.
    let thick: Vec<[f64; 5]> = pieces
        .iter()
        .zip(&keep)
        .filter(|(p, k)| **k && p.d >= main * 0.6)
        .map(|(p, _)| [f64::from(u8::from(lines[p.i].up)), lines[p.i].pos, lines[p.j].pos, p.lo, p.hi])
        .collect();
    for (p, k) in pieces.iter().zip(keep.iter_mut()).filter(|(p, _)| p.d < main * 0.6) {
        let (x, y) = (&lines[p.i], &lines[p.j]);
        let tol = main * 0.35;
        let row = |lo: f64, hi: f64| thick.iter().any(|t| (t[0] > 0.5) == x.up && x.pos > t[1] - tol && y.pos < t[2] + tol && t[3] < hi && t[4] > lo);
        let mid = (p.lo + p.hi) * 0.5;
        *k &= !(row(mid - 1.0, mid + 1.0) || (row(p.lo - main * 0.5, p.lo) && row(p.hi, p.hi + main * 0.5)));
    }
    // The sill and the glass of a window look like a wall set off by a little
    // from the one it is cut in, which is the longer of the two.
    let of = |n: usize| (&lines[pieces[n].i], &lines[pieces[n].j]);
    let along: Vec<f64> = (0..pieces.len())
        .map(|n| {
            let (x, y) = of(n);
            (0..pieces.len())
                .filter(|m| {
                    let (u, v) = of(*m);
                    keep[*m] && u.up == x.up && (u.pos - x.pos).abs() <= 5.0 && (v.pos - y.pos).abs() <= 5.0
                })
                .map(|m| pieces[m].hi - pieces[m].lo)
                .sum()
        })
        .collect();
    let off: Vec<bool> = (0..pieces.len())
        .map(|n| {
            let (x, y) = of(n);
            let p = &pieces[n];
            keep[n] && {
                let beside: Vec<usize> = (0..pieces.len())
                    .filter(|m| {
                        let (u, v) = of(*m);
                        let (a, b) = (u.pos - x.pos, v.pos - y.pos);
                        keep[*m] && u.up == x.up && a * b > 0.0 && a.abs().min(b.abs()) > 3.6 && a.abs().max(b.abs()) <= p.d * 0.5 && along[*m] > along[n]
                    })
                    .collect();
                let next = |e: f64| beside.iter().any(|m| (pieces[*m].lo - e).abs().min((pieces[*m].hi - e).abs()) <= TOL * 1.6);
                next(p.lo) && next(p.hi) && !beside.iter().any(|m| pieces[*m].hi.min(p.hi) - pieces[*m].lo.max(p.lo) > (p.hi - p.lo) * 0.2)
            }
        })
        .collect();
    for (k, o) in keep.iter_mut().zip(off) {
        *k &= !o;
    }
    // Thin partitions run from wall to wall, away from the openings.
    let faces: Vec<Bar> = pieces
        .iter()
        .zip(&keep)
        .filter(|(_, k)| **k)
        .flat_map(|(p, _)| [p.i, p.j].map(|n| Bar { up: lines[n].up, pos: lines[n].pos, lo: p.lo, hi: p.hi }))
        .collect();
    for (n, p) in pieces.iter().enumerate() {
        if keep[n] || p.d > main * 0.75 || p.hi - p.lo < main * 3.0 {
            continue;
        }
        let (x, y) = (&lines[p.i], &lines[p.j]);
        let on = |e: f64| faces.iter().any(|f| f.up != x.up && (f.pos - e).abs() <= main * 0.4 && f.lo <= y.pos + main && f.hi >= x.pos - main);
        let beside = faces.iter().any(|f| f.up == x.up && f.pos > x.pos - main * 1.3 && f.pos < y.pos + main * 1.3 && f.lo < p.hi + main && f.hi > p.lo - main);
        keep[n] = on(p.lo) && on(p.hi) && !beside;
    }
    // Stretches of each line that are walls, through the corners and past the
    // walls that join them.
    let mut walls: Vec<Bar> = Vec::new();
    let mut rest: Vec<Bar> = Vec::new();
    for (n, l) in lines.iter().enumerate() {
        let mut on: Vec<(f64, f64)> = pieces.iter().zip(&keep).filter(|(p, k)| **k && (p.i == n || p.j == n)).map(|(p, _)| (p.lo, p.hi)).collect();
        on.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut runs: Vec<(f64, f64)> = Vec::new();
        for (a, z) in on {
            match runs.last_mut() {
                Some(r) if a - r.1 <= main * 1.35 => r.1 = r.1.max(z),
                _ => runs.push((a, z)),
            }
        }
        for r in &mut runs {
            if r.0 - l.lo <= main * 1.35 {
                r.0 = l.lo;
            }
            if l.hi - r.1 <= main * 1.35 {
                r.1 = l.hi;
            }
        }
        let mut from = l.lo;
        for (a, z) in &runs {
            if a - from >= 6.0 {
                rest.push(Bar { lo: from, hi: *a, ..l.clone() });
            }
            walls.push(Bar { lo: *a, hi: *z, ..l.clone() });
            from = *z;
        }
        if l.hi - from >= 6.0 {
            rest.push(Bar { lo: from, ..l.clone() });
        }
    }
    // What closes a wall belongs to it.
    let mut sides: Vec<Bar> = Vec::new();
    for (p, _) in pieces.iter().zip(&keep).filter(|(_, k)| **k) {
        let (x, y) = (&lines[p.i], &lines[p.j]);
        for e in [p.lo, p.hi] {
            for o in rest.iter().filter(|o| o.up != x.up && (o.pos - e).abs() <= TOL && o.lo <= x.pos + TOL && o.hi >= y.pos - TOL) {
                sides.push(Bar { lo: o.lo.max(x.pos), hi: o.hi.min(y.pos), ..o.clone() });
            }
        }
    }
    rest.retain(|o| !sides.iter().any(|s| s.up == o.up && (s.pos - o.pos).abs() < 0.01 && o.lo >= s.lo - TOL && o.hi <= s.hi + TOL));
    walls.extend(sides);
    // Specks inside a wall.
    rest.retain(|o| {
        !pieces.iter().zip(&keep).any(|(p, k)| {
            let (x, y) = (&lines[p.i], &lines[p.j]);
            *k && o.up == x.up && o.pos > x.pos + 2.5 && o.pos < y.pos - 2.5 && o.lo >= p.lo - TOL && o.hi <= p.hi + TOL
        })
    });
    // The openings are the holes between two pieces of one wall, or between a
    // piece and the wall it would reach.
    let set: Vec<(&Piece, f64, f64, bool)> =
        pieces.iter().zip(&keep).filter(|(_, k)| **k).map(|(p, _)| (p, lines[p.i].pos, lines[p.j].pos, lines[p.i].up)).collect();
    let mut one: Vec<Pane> = Vec::new();
    for (n, (a, p, q, up)) in set.iter().enumerate() {
        let (d, up) = (a.d, *up);
        let next = set
            .iter()
            .enumerate()
            .filter(|(m, b)| *m != n && b.3 == up && (b.1 - p).abs() <= 5.0 && (b.2 - q).abs() <= 5.0 && b.0.lo > a.hi - TOL)
            .min_by(|x, y| x.1 .0.lo.total_cmp(&y.1 .0.lo))
            .map(|(_, b)| b.0.lo);
        let before = set.iter().enumerate().any(|(m, b)| m != n && b.3 == up && (b.1 - p).abs() <= 5.0 && (b.2 - q).abs() <= 5.0 && b.0.hi < a.lo + TOL && a.lo - b.0.hi <= d * 9.0);
        // Walls square to this one, with the ink that crosses it.
        let square = |lo: f64, hi: f64| -> Vec<(f64, f64)> {
            set.iter()
                .filter(|b| b.3 != up && b.1 >= lo - TOL && b.2 <= hi + TOL && b.0.lo <= q + d * 0.5 && b.0.hi >= p - d * 0.5)
                .map(|b| (b.1, b.2))
                .collect()
        };
        let mut holes: Vec<(f64, f64, bool)> = Vec::new();
        if let Some(to) = next {
            holes.push((a.hi, to, true));
        }
        if next.map_or(true, |t| t - a.hi > d * 9.0) {
            if let Some(w) = square(a.hi + d * 0.5, a.hi + d * 7.0).iter().map(|w| w.0).min_by(f64::total_cmp) {
                holes.push((a.hi, w, false));
            }
        }
        if !before {
            if let Some(w) = square(a.lo - d * 7.0, a.lo - d * 0.5).iter().map(|w| w.1).max_by(f64::total_cmp) {
                holes.push((w, a.lo, false));
            }
        }
        // A line across the whole wall stands there.
        let stands = |e: f64| lines.iter().any(|o| o.up != up && (o.pos - e).abs() <= TOL && o.lo <= p + TOL && o.hi >= q - TOL);
        // At a corner one face goes on to the side of the opening.
        let reach = |e: f64, way: f64| {
            let end = |l: &Bar| if way > 0.0 { l.hi } else { l.lo };
            lines
                .iter()
                .filter(|l| l.up == up && (l.pos - p).abs().min((l.pos - q).abs()) <= TOL && l.lo <= e + TOL && l.hi >= e - TOL)
                .map(end)
                .filter(|n| (n - e) * way > TOL && (n - e) * way <= main * 1.5 && stands(*n))
                .max_by(|a, b| (a * way).total_cmp(&(b * way)))
                .unwrap_or(e)
        };
        for (lo, hi, both) in holes {
            let (near, far) = (reach(lo, 1.0), reach(hi, -1.0));
            let (lo, hi) = if far - near >= (hi - lo) * 0.55 { (near, far) } else { (lo, hi) };
            let taken = set.iter().any(|b| {
                // A narrower one is the glass and a face.
                b.3 == up && b.0.d > d - 2.0 && b.2.min(*q) - b.1.max(*p) >= d * 0.4 && b.0.hi.min(hi) - b.0.lo.max(lo) >= (hi - lo) * 0.4
            });
            if taken {
                continue;
            }
            let wide = hi - lo;
            if !(main * 0.9..=main * 9.0).contains(&wide) || square(lo, hi).iter().any(|w| w.0 > lo + TOL && w.1 < hi - TOL || wide <= main * 1.5) {
                continue;
            }
            let cap = stands;
            let mut glass: Vec<f64> = lines
                .iter()
                .filter(|o| o.up == up && o.pos > p + d * 0.14 && o.pos < q - d * 0.14 && o.lo >= lo - d && o.hi <= hi + d)
                .filter(|o| cover(&lines, up, o.pos, 2.0, lo, hi) >= 0.6)
                .map(|o| o.pos)
                .collect();
            glass.sort_by(f64::total_cmp);
            glass.dedup_by(|a, b| (*a - *b).abs() < 4.0);
            let sure = axis(up, *p, *q, lo, hi) || (1..=3).contains(&glass.len());
            if !(sure && (both || cap(lo) || cap(hi)) || both && cap(lo) && cap(hi) && wide <= main * 5.0) {
                continue;
            }
            // The sill stands out of the wall.
            if !glass.is_empty() {
                let sill = |o: &&Bar| {
                    let past = (p - o.pos).max(o.pos - q);
                    o.up == up && past > 3.6 && past <= d * 0.55 && o.lo >= lo - d * 0.6 && o.hi <= hi + d * 0.6 && o.len() >= wide * 0.7
                };
                glass.extend(lines.iter().filter(sill).map(|o| o.pos));
            }
            if one.iter().all(|o| o.up != up || o.q < *p || o.p > *q || o.hi < lo + 5.0 || o.lo > hi - 5.0) {
                one.push(Pane { up, p: *p, q: *q, lo, hi, glass });
            }
        }
    }
    Some((walls, rest, one))
}

/// `build` for a sheet with one pen.
/// `drawn`: the level and upright lines already traced on the sheet.
fn build_one(k: &Dark, axes: &[Bar], drawn: &[Bar], aside: &[Bar], texts: &[[f64; 4]]) -> Option<Built> {
    // The darkest point across each stroke: pale ink is brought up to full.
    let peak: Vec<f64> = drawn
        .iter()
        .filter(|b| b.len() >= 40.0)
        .map(|b| {
            let across = |t: usize| (-2..=2).map(|d| f64::from(k.at(b.up, t, (b.pos + f64::from(d)).round().max(0.0) as usize))).fold(0.0, f64::max);
            median((b.lo.max(0.0) as usize..b.hi as usize).step_by(4).map(across).collect())
        })
        .collect();
    if peak.len() < 12 {
        return None;
    }
    let gain = (0.95 / median(peak).max(0.05)).clamp(1.0, 2.2) as f32;
    let k = &Dark { w: k.w, h: k.h, d: k.d.iter().map(|d| (d * gain).min(1.0)).collect() };
    let gray = &GrayImage { w: k.w, h: k.h, data: k.d.iter().map(|d| (255.0 - d * 235.0) as u8).collect() };
    let all = strokes(k, texts, 9);
    let pen = median(all.iter().filter(|t| t.pts.len() >= 30).map(|t| median(t.pts.iter().map(|p| p.2).collect())).chain([0.0]).collect());
    let mut lines = bars(&all, [(0.0, 1.0); 2], true, 1.0);
    lines.retain(|b| cover(aside, b.up, b.pos, 4.0, b.lo, b.hi) < 0.6);
    lines.extend_from_slice(drawn);
    let (walls, thin, panes) = outlined(&lines)?;
    let z = size(&walls);
    let panes: Vec<Pane> = panes
        .into_iter()
        .map(|w| Pane { p: w.p / z, q: w.q / z, lo: w.lo / z, hi: w.hi / z, glass: w.glass.iter().map(|g| g / z).collect(), ..w })
        .collect();
    let less = |v: Vec<Bar>| v.into_iter().map(|b| Bar { up: b.up, pos: b.pos / z, lo: b.lo / z, hi: b.hi / z }).collect::<Vec<_>>();
    finish(gray, k, axes, less(walls), less(thin), [(pen * 0.5, 1.0); 2], z, Some(&panes))
}
fn build(gray: &GrayImage, k: &Dark, axes: &[Bar], drawn: &[Bar], aside: &[Bar], texts: &[[f64; 4]]) -> Option<Built> {
    // As wide as the pens of this sheet: a small filled square is no stroke.
    let wide = [tracks(k, false, 18), tracks(k, true, 18)].concat();
    let widest = two_pens(k, &wide).map_or(7, |cuts| {
        let cut = cuts[0].0.max(cuts[1].0);
        let thick: Vec<f64> = wide
            .iter()
            .filter(|t| t.pts.len() >= 30)
            .map(|t| median(t.pts.iter().map(|p| p.2).collect()))
            .filter(|m| *m >= cut)
            .collect();
        if thick.is_empty() { 7 } else { ((median(thick) * 1.7) as usize).clamp(7, 18) }
    });
    build_with(gray, k, axes, texts, widest).or_else(|| build_with(gray, k, axes, texts, if widest > 7 { 7 } else { 18 })).or_else(|| build_one(k, axes, drawn, aside, texts))
}

/// The strokes of the sheet but those of its words.
fn strokes(k: &Dark, texts: &[[f64; 4]], widest: usize) -> Vec<Track> {
    let mut all = tracks(k, false, widest);
    all.extend(tracks(k, true, widest));
    // Letters are made of strokes too.
    all.retain(|t| {
        let (a, b, r) = (t.pts[0].0 as f64, t.pts[t.pts.len() - 1].0 as f64, t.pts[t.pts.len() / 2].1);
        !texts.iter().any(|x| {
            let [t0, r0, t1, r1] = if t.up { [x[1], x[0], x[3], x[2]] } else { *x };
            a >= t0 - 4.0 && b <= t1 + 4.0 && r >= r0 - 4.0 && r <= r1 + 4.0
        })
    });
    all
}

fn build_with(gray: &GrayImage, k: &Dark, axes: &[Bar], texts: &[[f64; 4]], widest: usize) -> Option<Built> {
    let all = strokes(k, texts, widest);
    let cut = two_pens(k, &all)?;
    let z = size(&bars(&all, cut, true, 1.0));
    finish(gray, k, axes, bars(&all, cut, true, z), bars(&all, cut, false, z), cut, z, None)
}

/// From the strokes of the walls to the walls with their openings. `panes`: the
/// windows of a sheet with one pen; with two, thin strokes may be faded walls.
#[allow(clippy::too_many_arguments)]
fn finish(gray: &GrayImage, k: &Dark, axes: &[Bar], mut walls: Vec<Bar>, thin: Vec<Bar>, cut: Cuts, z: f64, panes: Option<&[Pane]>) -> Option<Built> {
    let pens = panes.is_none();
    let small;
    let k = if z == 1.0 {
        k
    } else {
        small = Dark::new(&shrink(gray, z));
        &small
    };
    let axes: Vec<Bar> = axes.iter().map(|b| Bar { up: b.up, pos: b.pos / z, lo: b.lo / z, hi: b.hi / z }).collect();
    // A side of an opening is drawn with the pen of the walls.
    let pen = (cut[0].0.min(cut[1].0) / z * 0.9).min(1.7);
    drop_dashes(&mut walls);
    align(&mut walls);
    if pens {
        mend(&mut walls, &thin, &cut);
        faint(k, &mut walls, &thin);
        align(&mut walls);
    }
    corners(&mut walls);
    walls.retain(|b| b.len() >= 4.0);
    let mut moving = Vec::new();
    let mut holes = match panes {
        Some(panes) => glaze(k, &mut walls, panes, &mut moving),
        None => openings(k, &mut walls, &thin, &axes, pen, &mut moving),
    };
    // An open leaf is no wall.
    walls.retain(|w| {
        !moving.iter().any(|l| {
            let along = (w.pos - l.hinge) * l.into;
            let (a, b) = ((w.lo - l.face) * l.out, (w.hi - l.face) * l.out);
            w.up != l.up && (-4.0..=9.0).contains(&along) && a.min(b) >= -5.0 && a.max(b) <= l.r + 6.0 && w.len() >= l.r * 0.4
        })
    });
    drop_strays(&mut walls, &holes);
    let walls = sound(walls, &mut holes);

    let mut out: Vec<(Kind, Bar)> = walls.into_iter().map(|b| (Kind::Wall, b)).collect();
    if out.iter().map(|o| o.1.len()).sum::<f64>() < 400.0 {
        return None;
    }
    out.extend(holes);
    for (_, b) in &mut out {
        (b.pos, b.lo, b.hi) = (b.pos * z, b.lo * z, b.hi * z);
    }
    for l in &mut moving {
        (l.hinge, l.face, l.r) = (l.hinge * z, l.face * z, l.r * z);
    }
    Some((cut, z, out, moving, !pens))
}

/// A floor of tiles: many lines side by side, crossed by as many. They go with
/// the hatches, and what was taken for a wall among them goes.
fn tiles(segs: &mut [VectorSegment], found: &mut Vec<(Kind, Bar)>, z: f64) {
    let bar = |s: &VectorSegment| {
        let up = angle_diff_deg(s.angle_deg, 90.0) <= 4.0;
        if !s.enabled || s.length_px < 12.0 || (!up && angle_diff_deg(s.angle_deg, 0.0) > 4.0) {
            return None;
        }
        let (a, b, pos) = if up { (s.y1, s.y2, (s.x1 + s.x2) * 0.5) } else { (s.x1, s.x2, (s.y1 + s.y2) * 0.5) };
        Some(Bar { up, pos, lo: a.min(b), hi: a.max(b) })
    };
    let all: Vec<Option<Bar>> = segs.iter().map(bar).collect();
    // How many lines stand beside this one, close by and even.
    let row = |b: &Bar| {
        let mut v: Vec<f64> = all
            .iter()
            .flatten()
            .filter(|o| o.up == b.up && (o.pos - b.pos).abs() <= 70.0 * z && o.hi.min(b.hi) - o.lo.max(b.lo) >= b.len().min(o.len()) * 0.5)
            .map(|o| o.pos)
            .collect();
        v.sort_by(f64::total_cmp);
        v.dedup_by(|a, b| (*a - *b).abs() <= 5.0);
        v.len() >= 5 && {
            let d: Vec<f64> = v.windows(2).map(|w| w[1] - w[0]).collect();
            let mid = median(d.clone());
            mid <= 34.0 * z && d.iter().filter(|x| (*x / mid - 1.0).abs() <= 0.25).count() * 3 >= d.len() * 2
        }
    };
    let rows: Vec<bool> = all.iter().map(|b| b.as_ref().is_some_and(&row)).collect();
    let crossed: Vec<usize> = (0..all.len())
        .filter(|i| {
            rows[*i] && {
                let b = all[*i].as_ref().unwrap();
                let across = |o: &Bar| o.up != b.up && o.pos >= b.lo - 4.0 && o.pos <= b.hi + 4.0 && b.pos >= o.lo - 4.0 && b.pos <= o.hi + 4.0;
                (0..all.len()).filter(|j| rows[*j] && across(all[*j].as_ref().unwrap())).count() >= 3
            }
        })
        .collect();
    // A flight of stairs has many treads, but few lines along it.
    let lines = |up: bool| {
        let mut v: Vec<f64> = crossed.iter().filter_map(|i| all[*i].as_ref()).filter(|b| b.up == up).map(|b| b.pos).collect();
        v.sort_by(f64::total_cmp);
        v.dedup_by(|a, b| (*a - *b).abs() <= 5.0);
        v.len()
    };
    if lines(true).min(lines(false)) < 4 || lines(true) + lines(false) < 13 {
        return;
    }
    let mut area = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for i in &crossed {
        let s = &segs[*i];
        area = [area[0].min(s.x1.min(s.x2)), area[1].min(s.y1.min(s.y2)), area[2].max(s.x1.max(s.x2)), area[3].max(s.y1.max(s.y2))];
    }
    let within = |b: &Bar, tol: f64| {
        let [t0, r0, t1, r1] = if b.up { [area[1], area[0], area[3], area[2]] } else { area };
        b.lo >= t0 - 9.0 && b.hi <= t1 + 9.0 && b.pos >= r0 - tol && b.pos <= r1 + tol
    };
    for (s, b) in segs.iter_mut().zip(&all) {
        if b.as_ref().is_some_and(|b| within(b, 3.0)) {
            s.layer = hatch::LAYER.to_string();
            s.source = "tile".into();
        }
    }
    found.retain(|(_, b)| !within(b, -6.0 * z));
}

/// The treads of a flight of stairs: lines as long as each other, one step
/// apart. Which of `b` they are, and the box of each flight, with 1 if its
/// treads are upright.
fn flights(b: &[Bar], z: f64) -> (Vec<bool>, Vec<[f64; 5]>) {
    // The line along the middle of the stairs cuts the treads: whole again.
    let mut order: Vec<usize> = (0..b.len()).filter(|i| b[*i].len() <= 140.0 * z).collect();
    order.sort_by(|x, y| b[*x].lo.total_cmp(&b[*y].lo));
    let mut rows: Vec<(Bar, Vec<usize>)> = Vec::new();
    for i in order {
        let o = &b[i];
        match rows.iter_mut().find(|r| r.0.up == o.up && (r.0.pos - o.pos).abs() <= 1.5 * z && o.lo - r.0.hi <= 4.0 * z) {
            Some(r) => {
                r.0.hi = r.0.hi.max(o.hi);
                r.1.push(i);
            }
            None => rows.push((o.clone(), vec![i])),
        }
    }
    let mut all = b.to_vec();
    rows.retain(|r| r.1.len() > 1);
    all.extend(rows.iter().map(|r| r.0.clone()));
    let (mut tread, boxes) = steps(&all, z);
    for (n, r) in rows.iter().enumerate() {
        if tread[b.len() + n] {
            for i in &r.1 {
                tread[*i] = true;
            }
        }
    }
    tread.truncate(b.len());
    (tread, boxes)
}

/// `flights` of lines that are whole.
fn steps(b: &[Bar], z: f64) -> (Vec<bool>, Vec<[f64; 5]>) {
    let mut tread = vec![false; b.len()];
    let mut boxes = Vec::new();
    let mut order: Vec<usize> = (0..b.len()).filter(|i| (30.0 * z..=140.0 * z).contains(&b[*i].len())).collect();
    order.sort_by(|x, y| b[*x].pos.total_cmp(&b[*y].pos));
    for &i in &order {
        if tread[i] {
            continue;
        }
        let row: Vec<usize> = order
            .iter()
            .copied()
            .filter(|&j| {
                b[j].up == b[i].up && b[j].pos >= b[i].pos && (b[j].lo - b[i].lo).abs() <= 7.0 * z && (b[j].hi - b[i].hi).abs() <= 7.0 * z
            })
            .collect();
        for &j in row.iter().skip(1) {
            let step = b[j].pos - b[i].pos;
            if !(9.0 * z..=34.0 * z).contains(&step) || b[i].len() < step * 1.6 {
                continue;
            }
            let (mut set, mut at, mut seen) = (vec![i], b[i].pos, 1);
            for &n in &row {
                let d = b[n].pos - at;
                if d < step * 0.8 {
                    if d.abs() <= 3.0 * z && n != i {
                        set.push(n);
                    }
                    continue;
                }
                let k = (d / step).round();
                if k > 3.0 {
                    break;
                }
                if (d - k * step).abs() <= step * 0.16 * k.sqrt() {
                    set.push(n);
                    at = b[n].pos;
                    seen += 1;
                }
            }
            // Mostly without holes in the row.
            if seen >= 5 && (at - b[i].pos) / step <= seen as f64 * 1.6 {
                let (lo, hi) = (set.iter().map(|s| b[*s].lo).fold(f64::MAX, f64::min), set.iter().map(|s| b[*s].hi).fold(f64::MIN, f64::max));
                // One more step on either side, even drawn short.
                let (mut from, mut to) = (b[i].pos, at);
                for way in [-1.0, 1.0] {
                    loop {
                        let next = if way < 0.0 { from } else { to } + way * step;
                        let more: Vec<usize> = (0..b.len())
                            .filter(|n| {
                                let o = &b[*n];
                                o.up == b[i].up
                                    && (o.pos - next).abs() <= step * 0.16
                                    && o.lo >= lo - 7.0 * z
                                    && o.hi <= hi + 7.0 * z
                                    && o.len() >= (hi - lo) * 0.6
                            })
                            .collect();
                        let Some(n) = more.first() else { break };
                        if way < 0.0 {
                            from = b[*n].pos;
                        } else {
                            to = b[*n].pos;
                        }
                        set.extend(more);
                    }
                }
                boxes.push(if b[i].up { [from, lo, to, hi, 1.0] } else { [lo, from, hi, to, 0.0] });
                for s in set {
                    tread[s] = true;
                }
                break;
            }
        }
    }
    (tread, boxes)
}

/// Weight of the ink across a line, pixel by pixel along it.
fn weights(k: &Dark, s: &VectorSegment, z: f64) -> Vec<f64> {
    let n = s.length_px.ceil().max(1.0) as usize;
    let (ux, uy) = ((s.x2 - s.x1) / s.length_px, (s.y2 - s.y1) / s.length_px);
    let raw: Vec<f64> = (0..=n)
        .map(|i| {
            let f = i as f64 / n as f64;
            let (x, y) = (s.x1 + (s.x2 - s.x1) * f, s.y1 + (s.y2 - s.y1) * f);
            let far = (6.0 * z) as i32;
            (-far..=far)
                .map(|d| {
                    let d = d as f64 * 0.5;
                    k.at(
                        false,
                        (x - uy * d).round().max(0.0) as usize,
                        (y + ux * d).round().max(0.0) as usize,
                    ) as f64
                        * 0.5
                })
                .sum()
        })
        .collect();
    (0..=n)
        .map(|j| median(raw[j.saturating_sub(3)..(j + 4).min(n + 1)].to_vec()))
        .collect()
}

/// Put the walls, windows and doors found by the weight of the strokes in the
/// place of those found by shape. What was a wall and is thin leaves them.
/// Returns the usual thickness of the walls, or `None` if the sheet has one pen.
pub fn rebuild(segs: &mut Vec<VectorSegment>, gray: &GrayImage, texts: &[[f64; 4]]) -> Option<f64> {
    let k = Dark::new(gray);
    // Lines already found across a wall may be the axis of a door.
    let axes: Vec<Bar> = segs
        .iter()
        .filter(|s| s.enabled && s.length_px <= 400.0)
        .filter_map(|s| {
            let up = angle_diff_deg(s.angle_deg, 90.0) <= 8.0;
            if !up && angle_diff_deg(s.angle_deg, 0.0) > 8.0 {
                return None;
            }
            let (a, b, pos) = if up { (s.y1, s.y2, (s.x1 + s.x2) * 0.5) } else { (s.x1, s.x2, (s.y1 + s.y2) * 0.5) };
            Some(Bar { up, pos, lo: a.min(b), hi: a.max(b) })
        })
        .collect();
    let drawn: Vec<Bar> = segs
        .iter()
        .filter(|s| s.enabled && s.length_px >= 8.0 && s.layer != sheet::LAYER && s.layer != "QUOTE_DISEGNATE" && s.source != "hatch")
        .filter_map(|s| {
            let up = angle_diff_deg(s.angle_deg, 90.0) <= 2.5;
            if !up && angle_diff_deg(s.angle_deg, 0.0) > 2.5 {
                return None;
            }
            let (a, b, pos) = if up { (s.y1, s.y2, (s.x1 + s.x2) * 0.5) } else { (s.x1, s.x2, (s.y1 + s.y2) * 0.5) };
            Some(Bar { up, pos, lo: a.min(b), hi: a.max(b) })
        })
        .collect();
    // What is known to be the frame, a title or a dimension.
    let aside: Vec<Bar> = segs
        .iter()
        .filter(|s| s.enabled && (s.layer == sheet::LAYER || s.layer == "QUOTE_DISEGNATE") && s.length_px >= 20.0)
        .filter_map(|s| {
            let up = angle_diff_deg(s.angle_deg, 90.0) <= 2.5;
            if !up && angle_diff_deg(s.angle_deg, 0.0) > 2.5 {
                return None;
            }
            let (a, b, pos) = if up { (s.y1, s.y2, (s.x1 + s.x2) * 0.5) } else { (s.x1, s.x2, (s.y1 + s.y2) * 0.5) };
            Some(Bar { up, pos, lo: a.min(b), hi: a.max(b) })
        })
        .collect();
    let (cuts, z, mut found, leaves, one_pen) = build(gray, &k, &axes, &drawn, &aside, texts)?;
    let z1 = z.max(1.0);
    // Where the shapes already told most of the openings, they know better.
    if one_pen {
        let known = segs.iter().filter(|s| s.enabled && matches!(s.layer.as_str(), "FINESTRE" | "PORTE")).count();
        if known * 4 >= found.iter().filter(|f| f.0 != Kind::Wall).count() {
            return None;
        }
    }
    if one_pen {
        tiles(segs, &mut found, z1);
    }
    // Treads, whatever they were taken for. The first and the last of a
    // flight may be the walls it ends on.
    let level: Vec<Option<Bar>> = segs
        .iter()
        .map(|s| {
            let up = angle_diff_deg(s.angle_deg, 90.0) <= 4.0;
            if !s.enabled || s.source == "hatch" || s.source == "tile" || (!up && angle_diff_deg(s.angle_deg, 0.0) > 4.0) {
                return None;
            }
            let (a, b, pos) = if up { (s.y1, s.y2, (s.x1 + s.x2) * 0.5) } else { (s.x1, s.x2, (s.y1 + s.y2) * 0.5) };
            Some(Bar { up, pos, lo: a.min(b), hi: a.max(b) })
        })
        .collect();
    let all: Vec<Bar> = level.iter().flatten().chain(found.iter().filter(|f| f.0 == Kind::Wall).map(|f| &f.1)).cloned().collect();
    let (tread, climbs) = flights(&all, z1);
    let mut n = 0;
    for (s, b) in segs.iter_mut().zip(&level) {
        if b.is_some() {
            if tread[n] {
                s.layer = "SCALE".to_string();
            }
            n += 1;
        }
    }
    let faces: Vec<Bar> = found.iter().filter(|f| f.0 == Kind::Wall).map(|f| f.1.clone()).collect();
    found.retain(|(kind, b)| {
        if *kind != Kind::Wall {
            return true;
        }
        // Also those that came out shorter than their step.
        !climbs.iter().any(|c| {
            let (a, z, lo, hi) = if b.up { (c[0], c[2], c[1], c[3]) } else { (c[1], c[3], c[0], c[2]) };
            // At its ends, a wall has its other face outside.
            let ends = |out: f64| {
                faces.iter().any(|o| {
                    o.up == b.up && (4.0..=27.0).contains(&((o.pos - b.pos) * out)) && o.hi.min(b.hi) - o.lo.max(b.lo) >= b.len() * 0.6
                })
            };
            let edge = if b.pos <= a + 4.0 { ends(-1.0) } else { b.pos >= z - 4.0 && ends(1.0) };
            b.up == (c[4] > 0.5) && !edge && b.pos > a - 4.0 && b.pos < z + 4.0 && b.lo >= lo - 5.0 && b.hi <= hi + 5.0
        })
    });
    let cut = (cuts[0].0 * cuts[1].0).sqrt();
    let near = |x: f64, y: f64, tol: f64, up: Option<bool>| {
        found.iter().any(|(_, b)| {
            let (t, r) = if b.up { (y, x) } else { (x, y) };
            up.map_or(true, |u| u == b.up) && (r - b.pos).abs() <= tol && t >= b.lo - tol && t <= b.hi + tol
        })
    };
    let covered = |s: &VectorSegment, tol: f64, up: Option<bool>| {
        let n = (s.length_px / 2.0).ceil().max(2.0) as usize;
        let on = (0..=n)
            .filter(|&i| {
                let f = i as f64 / n as f64;
                near(s.x1 + (s.x2 - s.x1) * f, s.y1 + (s.y2 - s.y1) * f, tol, up)
            })
            .count();
        on as f64 >= (n + 1) as f64 * 0.8
    };
    let stairs: Vec<[f64; 4]> = segs
        .iter()
        .filter(|s| s.enabled && s.layer == "SCALE")
        .map(|s| [s.x1.min(s.x2), s.y1.min(s.y2), s.x1.max(s.x2), s.y1.max(s.y2)])
        .collect();
    let by_stairs = |s: &VectorSegment| {
        [[s.x1, s.y1], [s.x2, s.y2]].iter().all(|p| {
            stairs
                .iter()
                .any(|c| p[0] >= c[0] - 5.0 && p[0] <= c[2] + 5.0 && p[1] >= c[1] - 12.0 && p[1] <= c[3] + 12.0)
        })
    };
    // Slanted lines side by side are a hatch.
    let slanted = |s: &VectorSegment| angle_diff_deg(s.angle_deg, 90.0) > 8.0 && angle_diff_deg(s.angle_deg, 0.0) > 8.0;
    let leaning: Vec<VectorSegment> = segs.iter().filter(|s| s.enabled && s.length_px >= 6.0 && slanted(s)).cloned().collect();
    let hatch = |s: &VectorSegment| {
        let (x, y) = ((s.x1 + s.x2) * 0.5, (s.y1 + s.y2) * 0.5);
        let mut rows: Vec<i32> = leaning
            .iter()
            .filter(|o| angle_diff_deg(o.angle_deg, s.angle_deg) <= 7.0)
            .filter_map(|o| {
                let (dx, dy) = ((o.x1 + o.x2) * 0.5 - x, (o.y1 + o.y2) * 0.5 - y);
                let a = s.angle_deg.to_radians();
                let off = dx * a.sin() - dy * a.cos();
                (dx.hypot(dy) <= 130.0 && off.abs() >= 6.0).then_some((off / 8.0).round() as i32)
            })
            .collect();
        rows.sort_unstable();
        rows.dedup();
        rows.len() >= 4
    };
    // A slanted wall has two faces, or is the side of an opening in one.
    let faced = |s: &VectorSegment| {
        let a = s.angle_deg.to_radians();
        leaning.iter().any(|o| {
            let (dx, dy) = ((o.x1 + o.x2 - s.x1 - s.x2) * 0.5, (o.y1 + o.y2 - s.y1 - s.y2) * 0.5);
            angle_diff_deg(o.angle_deg, s.angle_deg) <= 8.0
                && (5.0 * z..=32.0 * z).contains(&(dx * a.sin() - dy * a.cos()).abs())
                && (dx * a.cos() + dy * a.sin()).abs() <= (s.length_px + o.length_px) * 0.5
                && s.length_px.max(o.length_px) >= 25.0
        })
    };
    let two_faced: Vec<VectorSegment> = leaning.iter().filter(|s| faced(s)).cloned().collect();
    let slanted_wall = |s: &VectorSegment| {
        faced(s)
            || two_faced.iter().any(|o| {
                let near = |x: f64, y: f64| (x - o.x1).hypot(y - o.y1).min((x - o.x2).hypot(y - o.y2)) <= 8.0;
                near(s.x1, s.y1) || near(s.x2, s.y2)
            })
    };
    // The leaf of a door or window and the quarter circle it draws.
    let moves = |s: &VectorSegment| {
        leaves.iter().any(|l| {
            [0.0, 0.25, 0.5, 0.75, 1.0].iter().all(|f| {
                let (x, y) = (s.x1 + (s.x2 - s.x1) * f, s.y1 + (s.y2 - s.y1) * f);
                let (t, r) = if l.up { (y, x) } else { (x, y) };
                let (t, r) = ((t - l.hinge) * l.into, (r - l.face) * l.out);
                let tol = 5.5 * z1;
                let arc = t >= -tol && r >= -tol && (t.hypot(r) - l.r).abs() <= tol;
                let leaf = (-tol..=tol * 1.6).contains(&t) && r >= -tol && r <= l.r + tol;
                arc || leaf
            })
        })
    };
    // Scraps of a leaf: all in the square it sweeps.
    let swept = |s: &VectorSegment| {
        leaves.iter().any(|l| {
            [(s.x1, s.y1), (s.x2, s.y2)].iter().all(|(x, y)| {
                let (t, r) = if l.up { (*y, *x) } else { (*x, *y) };
                let (t, r) = ((t - l.hinge) * l.into, (r - l.face) * l.out);
                let tol = 7.0 * z1;
                (-tol..=l.r + tol).contains(&t) && (-tol..=l.r + tol).contains(&r)
            })
        })
    };
    // Between the faces of an opening, or just past them: its axis and sill.
    let within = |s: &VectorSegment| {
        found.windows(2).any(|p| {
            let (a, b) = (&p[0], &p[1]);
            a.0 != Kind::Wall && b.0 == a.0 && a.1.up == b.1.up && (a.1.lo - b.1.lo).abs() < 1.0 && {
                let (r0, r1) = (a.1.pos.min(b.1.pos) - 25.0 * z1, a.1.pos.max(b.1.pos) + 25.0 * z1);
                [(s.x1, s.y1), (s.x2, s.y2)].iter().all(|(x, y)| {
                    let (t, r) = if a.1.up { (*y, *x) } else { (*x, *y) };
                    t >= a.1.lo - 8.0 * z1 && t <= a.1.hi + 8.0 * z1 && r >= r0 && r <= r1
                })
            }
        })
    };
    // With one pen nothing but its place tells a wall from another line: what
    // was drawn from wall to wall stays one.
    let mut stays: Vec<bool> = vec![false; segs.len()];
    if one_pen {
        let old = |s: &VectorSegment| s.enabled && s.length_px >= 6.0 && matches!(s.layer.as_str(), "MURI" | "FINESTRE" | "PORTE");
        let on = |x: f64, y: f64, s: &VectorSegment| {
            let (dx, dy) = (s.x2 - s.x1, s.y2 - s.y1);
            let t = (((x - s.x1) * dx + (y - s.y1) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
            (x - s.x1 - dx * t).hypot(y - s.y1 - dy * t) <= 5.0
        };
        // Side by side many times over: tiles.
        let tiles = |s: &VectorSegment| {
            let a = s.angle_deg.to_radians();
            let mut rows: Vec<i32> = segs
                .iter()
                .filter(|o| o.enabled && angle_diff_deg(o.angle_deg, s.angle_deg) <= 4.0 && o.length_px >= s.length_px * 0.4)
                .filter_map(|o| {
                    let (dx, dy) = ((o.x1 + o.x2 - s.x1 - s.x2) * 0.5, (o.y1 + o.y2 - s.y1 - s.y2) * 0.5);
                    let (off, along) = (dx * a.sin() - dy * a.cos(), dx * a.cos() + dy * a.sin());
                    (off.abs() >= 6.0 && off.abs() <= 60.0 * z1 && along.abs() <= (s.length_px + o.length_px) * 0.35).then_some((off / 6.0).round() as i32)
                })
                .collect();
            rows.sort_unstable();
            rows.dedup_by(|a, b| (*a - *b).abs() <= 1);
            rows.len() >= 4
        };
        let may: Vec<bool> = segs.iter().map(|s| old(s) && !tiles(s)).collect();
        loop {
            let more: Vec<usize> = (0..segs.len())
                .filter(|i| may[*i] && !stays[*i])
                .filter(|i| {
                    let s = &segs[*i];
                    [(s.x1, s.y1), (s.x2, s.y2)]
                        .iter()
                        .all(|(x, y)| near(*x, *y, 5.0, None) || (0..segs.len()).any(|j| stays[j] && on(*x, *y, &segs[j])))
                })
                .collect();
            if more.is_empty() {
                break;
            }
            for i in more {
                stays[i] = true;
            }
        }
    }
    let mut stays = stays.into_iter();
    let mut out = Vec::new();
    for mut s in segs.drain(..) {
        let stay = stays.next().unwrap_or(false);
        // Leaves and arcs are drawn anew, whole.
        if s.enabled && (moves(&s) || (s.layer != "SCALE" && swept(&s))) {
            continue;
        }
        if s.enabled && !matches!(s.layer.as_str(), "MURI" | "FINESTRE" | "PORTE") {
            if s.layer == "SCALE" && within(&s) {
                s.layer = sheet::LAYER.to_string();
            }
        }
        let old = matches!(s.layer.as_str(), "MURI" | "FINESTRE" | "PORTE");
        if !s.enabled || s.length_px < 0.5 {
            continue;
        }
        if old && slanted(&s) && s.length_px >= 12.0 && climbs.iter().any(|c| {
            [0.2, 0.5, 0.8].iter().filter(|f| {
                let (x, y) = (s.x1 + (s.x2 - s.x1) * **f, s.y1 + (s.y2 - s.y1) * **f);
                x >= c[0] - 3.0 && x <= c[2] + 3.0 && y >= c[1] - 3.0 && y <= c[3] + 3.0
            }).count() >= 2
        }) {
            s.layer = "SCALE".to_string();
            out.push(s);
            continue;
        }
        // The line that cuts a flight of stairs.
        if old && slanted(&s) && s.length_px >= 40.0 {
            let on = (1..10)
                .filter(|i| {
                    let f = *i as f64 / 10.0;
                    let (x, y) = (s.x1 + (s.x2 - s.x1) * f, s.y1 + (s.y2 - s.y1) * f);
                    let by = |side: f64| {
                        stairs.iter().any(|c| x >= c[0] - 3.0 && x <= c[2] + 3.0 && (c[1] - y) * side >= 0.0 && (c[1] - y).abs() <= 35.0 && c[3] - c[1] <= 4.0)
                    };
                    by(1.0) && by(-1.0)
                })
                .count();
            if on >= 3 {
                s.layer = "SCALE".to_string();
                out.push(s);
                continue;
            }
        }
        if slanted(&s) && (s.source == "hatch" || hatch(&s)) {
            s.layer = sheet::LAYER.to_string();
            s.source = "hatch".into();
            out.push(s);
            continue;
        }
        if !old {
            if !covered(&s, 2.5 * z1, None) {
                out.push(s);
            }
            continue;
        }
        let up = if angle_diff_deg(s.angle_deg, 90.0) <= 8.0 {
            Some(true)
        } else if angle_diff_deg(s.angle_deg, 0.0) <= 8.0 {
            Some(false)
        } else {
            None
        };
        if covered(&s, 6.0 * z1.min(3.0), up) || (s.length_px <= 14.0 * z1 && covered(&s, 6.0 * z1.min(3.0), None)) {
            continue;
        }
        if up.is_none() && s.length_px >= 10.0 && !by_stairs(&s) && slanted_wall(&s) {
            // A slanted wall, with its opening in the middle.
            let w = weights(&k, &s, z1);
            let mut runs: Vec<(usize, usize, bool)> = Vec::new();
            for (i, w) in w.iter().enumerate() {
                match runs.last_mut() {
                    Some(r) if r.2 == (*w >= cut) => r.1 = i,
                    _ => runs.push((i, i, *w >= cut)),
                }
            }
            let heavy: usize = runs.iter().filter(|r| r.2).map(|r| r.1 - r.0 + 1).sum();
            if runs.iter().any(|r| r.2 && r.1 - r.0 >= 6) && heavy * 4 >= w.len() {
                let n = (w.len() - 1) as f64;
                for (i, r) in runs.iter().enumerate() {
                    let (a, b) = (r.0 as f64 / n, (r.1 as f64 + 1.0).min(n) / n);
                    if (b - a) * s.length_px < 3.0 {
                        continue;
                    }
                    let mut c = s.clone();
                    (c.x1, c.y1) = (s.x1 + (s.x2 - s.x1) * a, s.y1 + (s.y2 - s.y1) * a);
                    (c.x2, c.y2) = (s.x1 + (s.x2 - s.x1) * b, s.y1 + (s.y2 - s.y1) * b);
                    c.length_px = (c.x2 - c.x1).hypot(c.y2 - c.y1);
                    c.id = format!("{}_{i}", s.id);
                    c.layer = if r.2 {
                        "MURI"
                    } else if i > 0 && i + 1 < runs.len() {
                        "PORTE"
                    } else {
                        sheet::LAYER
                    }
                    .to_string();
                    out.push(c);
                }
                continue;
            }
        }
        s.layer = if by_stairs(&s) {
            "SCALE"
        } else if one_pen && up.is_some_and(|u| {
            let (lo, hi, pos) = if u { (s.y1.min(s.y2), s.y1.max(s.y2), s.x1) } else { (s.x1.min(s.x2), s.x1.max(s.x2), s.y1) };
            found.iter().any(|f| {
                f.0 == Kind::Window && f.1.up == u && (f.1.pos - pos).abs() <= 6.0 * z1 && hi.min(f.1.hi) - lo.max(f.1.lo) >= (hi - lo) * 0.8
            })
        }) {
            "FINESTRE"
        } else if stay && !within(&s) {
            "MURI"
        } else {
            sheet::LAYER
        }
        .to_string();
        out.push(s);
    }
    // The thin line that carries on a slanted wall is its opening.
    let thick: Vec<VectorSegment> = out.iter().filter(|s| s.layer == "MURI" && slanted(s)).cloned().collect();
    for s in out.iter_mut().filter(|s| s.layer == sheet::LAYER && s.source != "hatch" && slanted(s) && s.length_px >= 15.0) {
        let meets = thick.iter().any(|t| {
            angle_diff_deg(s.angle_deg, t.angle_deg) <= 10.0
                && [[s.x1, s.y1], [s.x2, s.y2]].iter().any(|p| (p[0] - t.x1).hypot(p[1] - t.y1).min((p[0] - t.x2).hypot(p[1] - t.y2)) <= 5.0)
        });
        if meets {
            s.layer = "PORTE".to_string();
        }
    }
    // The lines of one opening carry its number, and so do its leaves.
    let mut holes: Vec<(Kind, Bar, f64, f64)> = Vec::new();
    let mut of: Vec<Option<usize>> = Vec::new();
    for (kind, b) in &found {
        if *kind == Kind::Wall {
            of.push(None);
            continue;
        }
        let same = holes.iter().position(|h| {
            h.0 == *kind && h.1.up == b.up && (h.1.lo - b.lo).abs() <= 1.0 && (h.1.hi - b.hi).abs() <= 1.0 && (h.1.pos - b.pos).abs() <= 40.0 * z1
        });
        of.push(Some(match same {
            Some(i) => {
                (holes[i].2, holes[i].3) = (holes[i].2.min(b.pos), holes[i].3.max(b.pos));
                i
            }
            None => {
                holes.push((*kind, b.clone(), b.pos, b.pos));
                holes.len() - 1
            }
        }));
    }
    for (i, (kind, b)) in found.iter().enumerate() {
        let [x1, y1, x2, y2] = if b.up {
            [b.pos, b.lo, b.pos, b.hi]
        } else {
            [b.lo, b.pos, b.hi, b.pos]
        };
        out.push(VectorSegment {
            id: of[i].map_or(format!("tratto_grosso_{i}"), |g| format!("apertura_{g}_{i}")),
            x1,
            y1,
            x2,
            y2,
            length_px: b.len(),
            angle_deg: normalize_angle_deg(x2 - x1, y2 - y1),
            layer: match kind {
                Kind::Wall => "MURI",
                Kind::Window => "FINESTRE",
                Kind::Door => "PORTE",
            }
            .to_string(),
            source: "weight".into(),
            enabled: true,
        });
    }
    for (i, l) in leaves.iter().enumerate() {
        let hole = holes.iter().position(|(_, b, p, q)| {
            let tol = 7.0 * z1;
            b.up == l.up && l.hinge >= b.lo - tol && l.hinge <= b.hi + tol && l.face >= p - tol && l.face <= q + tol
        });
        let name = hole.map_or(format!("battente_{i}"), |g| format!("anta_{g}_{i}"));
        let at = |t: f64, r: f64| {
            let (t, r) = (l.hinge + l.into * t, l.face + l.out * r);
            if l.up { [r, t] } else { [t, r] }
        };
        let mut path = vec![at(0.0, 0.0), at(0.0, l.r)];
        path.extend((1..=8).map(|i| {
            let (s, c) = (90.0 - i as f64 * 11.25).to_radians().sin_cos();
            at(l.r * c, l.r * s)
        }));
        for (j, p) in path.windows(2).enumerate() {
            let (dx, dy) = (p[1][0] - p[0][0], p[1][1] - p[0][1]);
            out.push(VectorSegment {
                id: format!("{name}_{j}"),
                x1: p[0][0],
                y1: p[0][1],
                x2: p[1][0],
                y2: p[1][1],
                length_px: dx.hypot(dy),
                angle_deg: normalize_angle_deg(dx, dy),
                layer: if l.kind == Kind::Window { "FINESTRE" } else { "PORTE" }.to_string(),
                source: "leaf".into(),
                enabled: true,
            });
        }
    }
    crate::raster2dxf::joints::close(&mut out, gray, z1);
    *segs = out;
    let faces: Vec<Bar> = found.iter().filter(|f| f.0 == Kind::Wall).map(|f| f.1.clone()).collect();
    let faces: Vec<Bar> = faces.iter().map(|b| Bar { up: b.up, pos: b.pos / z, lo: b.lo / z, hi: b.hi / z }).collect();
    let mut by: Vec<(f64, f64)> =
        bands(&faces).iter().map(|b| (b.q - b.p, b.parts.iter().map(|p| p.1 - p.0).sum::<f64>())).collect();
    by.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = by.iter().map(|b| b.1).sum::<f64>() * 0.5;
    let mut sum = 0.0;
    let mid = by.iter().find(|b| {
        sum += b.1;
        sum >= half
    });
    Some(mid.map_or(0.0, |b| b.0 * z))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(g: &mut GrayImage, up: bool, pos: usize, lo: usize, hi: usize, wide: usize) {
        for t in lo..=hi {
            for r in pos..pos + wide {
                if up {
                    g.set(r, t, 20)
                } else {
                    g.set(t, r, 20)
                }
            }
        }
    }

    /// A room of 400 by 200 with walls 12 thick, a window and a door above.
    fn room(pen: usize, thin: usize) -> GrayImage {
        let mut g = GrayImage::new(600, 400, 255);
        for (pos, a, b) in [(100, 100, 500), (112, 112, 488), (288, 112, 488), (300, 100, 500)] {
            if pos < 200 {
                for (lo, hi) in [(a, 180), (230, 340), (380, b)] {
                    stroke(&mut g, false, pos, lo, hi, pen);
                }
            } else {
                stroke(&mut g, false, pos, a, b, pen);
            }
        }
        for (pos, a, b) in [(100, 100, 300), (112, 112, 288), (488, 112, 288), (500, 100, 300)] {
            stroke(&mut g, true, pos, a, b, pen);
        }
        for t in [180, 230, 340, 380] {
            stroke(&mut g, true, t, 100, 112, pen);
        }
        for pos in [100, 107, 112] {
            stroke(&mut g, false, pos, 184, 229, thin);
        }
        for pos in [100, 112] {
            stroke(&mut g, false, pos, 344, 379, thin);
        }
        stroke(&mut g, true, 361, 80, 134, thin);
        // Dimension lines, thin.
        stroke(&mut g, false, 40, 60, 540, thin);
        stroke(&mut g, false, 360, 60, 540, thin);
        g
    }

    #[test]
    fn treads_are_told_by_their_step() {
        let mut b: Vec<Bar> = (0..8).map(|i| Bar { up: false, pos: 100.0 + i as f64 * 18.0, lo: 50.0, hi: 120.0 }).collect();
        // Shelves at no regular distance, and a wall.
        b.extend([300.0, 311.0, 345.0, 352.0, 390.0].map(|p| Bar { up: false, pos: p, lo: 50.0, hi: 120.0 }));
        b.push(Bar { up: true, pos: 50.0, lo: 0.0, hi: 400.0 });
        let (tread, boxes) = flights(&b, 1.0);
        assert!(tread[..8].iter().all(|t| *t));
        assert!(!tread[8..].iter().any(|t| *t));
        assert_eq!(boxes.len(), 1);
        // The first one is drawn short.
        b[0].lo = 65.0;
        let (tread, boxes) = flights(&b, 1.0);
        assert!(tread[0]);
        assert_eq!(boxes[0][1], 100.0);
        // The others are cut in two.
        for i in [2, 3, 4, 6] {
            b[i].hi = 80.0;
            let rest = Bar { lo: 80.0, hi: 120.0, ..b[i].clone() };
            b.push(rest);
        }
        let (tread, boxes) = flights(&b, 1.0);
        assert!(tread[..8].iter().chain(&tread[14..]).all(|t| *t));
        assert_eq!((boxes[0][1], boxes[0][3]), (100.0, 226.0));
    }

    #[test]
    fn a_pale_face_is_found_beside_the_thick_one() {
        let mut g = GrayImage::new(600, 400, 255);
        // The face at 112 is grey.
        for t in 100..500 {
            for r in 111..114 {
                g.set(t, r, 150);
            }
        }
        let k = Dark::new(&g);
        let bar = |up, pos, lo, hi| Bar { up, pos, lo, hi };
        let mut walls = vec![
            bar(false, 100.0, 100.0, 500.0),
            bar(true, 100.0, 100.0, 300.0),
            bar(true, 112.0, 112.0, 300.0),
        ];
        faint(&k, &mut walls, &[]);
        assert!(walls.iter().any(|w| !w.up && (w.pos - 112.0).abs() <= 2.0 && w.len() > 380.0));
    }

    fn count(s: &[VectorSegment], layer: &str) -> usize {
        s.iter().filter(|s| s.layer == layer).count()
    }

    #[test]
    fn thick_strokes_are_walls_and_the_gaps_are_openings() {
        let mut segs = Vec::new();
        assert!(rebuild(&mut segs, &room(4, 1), &[]).is_some());
        assert_eq!((count(&segs, "FINESTRE"), count(&segs, "PORTE")), (3, 2), "{segs:#?}");
        // Two faces in three pieces above, two below, four upright, four sides.
        assert_eq!(count(&segs, "MURI"), 16, "{segs:#?}");
        let door = segs.iter().find(|s| s.layer == "PORTE").unwrap();
        assert!((door.x1 - 341.5).abs() < 1.5 && (door.x2 - 381.5).abs() < 1.5, "{door:?}");
    }

    #[test]
    fn a_hatch_is_not_a_wall() {
        let mut g = room(4, 1);
        let mut segs = Vec::new();
        for k in 0..8 {
            let x = 180 + k * 20;
            for t in 0..=60 {
                g.set(x + t, 180 + t, 20);
            }
            let (x1, x2) = (x as f64, x as f64 + 60.0);
            segs.push(VectorSegment {
                id: String::new(),
                x1,
                y1: 180.0,
                x2,
                y2: 240.0,
                length_px: 60.0 * 2f64.sqrt(),
                angle_deg: 45.0,
                layer: "MURI".into(),
                source: String::new(),
                enabled: true,
            });
        }
        assert!(rebuild(&mut segs, &g, &[]).is_some());
        assert_eq!(count(&segs, "MURI"), 16, "{segs:#?}");
        assert_eq!(segs.iter().filter(|s| s.source == "hatch" && s.layer == sheet::LAYER).count(), 8);
    }

    #[test]
    fn walls_of_one_pen_are_told_by_their_shape() {
        let h = |y: f64, lo: f64, hi: f64| Bar { up: false, pos: y, lo, hi };
        let v = |x: f64, lo: f64, hi: f64| Bar { up: true, pos: x, lo, hi };
        let mut all = Vec::new();
        // Pieces of wall closed all round: [x0, y0, x1, y1].
        for b in [
            [100.0, 100.0, 250.0, 128.0],
            [350.0, 100.0, 700.0, 128.0],
            [100.0, 128.0, 128.0, 500.0],
            [500.0, 128.0, 528.0, 500.0],
            [672.0, 128.0, 700.0, 500.0],
            [100.0, 500.0, 350.0, 528.0],
            [450.0, 500.0, 700.0, 528.0],
        ] {
            all.extend([h(b[1], b[0], b[2]), h(b[3], b[0], b[2]), v(b[0], b[1], b[3]), v(b[2], b[1], b[3])]);
        }
        // A window in the top wall, with its glass, and the axis of a door below.
        all.extend([h(100.0, 250.0, 350.0), h(114.0, 250.0, 350.0), h(128.0, 250.0, 350.0), v(400.0, 470.0, 558.0)]);
        // A line that is no wall.
        all.push(h(760.0, 100.0, 700.0));
        let (walls, rest, panes) = outlined(&all).unwrap();
        assert!(rest.iter().any(|b| b.pos == 760.0) && !walls.iter().any(|b| b.pos == 760.0));
        let found = |glass: bool, lo: f64, hi: f64| {
            panes.iter().filter(|p| !p.up && p.glass.is_empty() != glass && (p.lo - lo).abs() < 3.0 && (p.hi - hi).abs() < 3.0).count()
        };
        assert_eq!((panes.len(), found(true, 250.0, 350.0), found(false, 350.0, 450.0)), (2, 1, 1));
    }

    #[test]
    fn a_sheet_with_one_pen_is_left_alone() {
        for pen in [1, 2, 4] {
            let mut segs = Vec::new();
            assert!(rebuild(&mut segs, &room(pen, pen), &[]).is_none(), "{pen}");
            assert!(segs.is_empty());
        }
    }
}
