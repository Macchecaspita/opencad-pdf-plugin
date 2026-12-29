// SPDX-License-Identifier: GPL-3.0-only
//! Walls of a sheet drawn with two pens: thick for the walls, thin for the rest.
//!
//! Thinning makes a wall, a pane of glass and the axis of a door the same line.
//! Here each stroke keeps its weight: thick ones are the walls, and the
//! stretches of a wall without them are its windows and doors. A sheet drawn
//! with one pen has nothing to tell apart and is left to the other steps.

use crate::raster2dxf::preprocess::GrayImage;
use crate::raster2dxf::{angle_diff_deg, normalize_angle_deg, sheet, VectorSegment};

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

fn tracks(k: &Dark, up: bool) -> Vec<Track> {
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
            if r - a <= 7 {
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
        (Some(a), None) if one[1].thin >= a => [(a, 1.0); 2],
        (None, Some(b)) if one[0].thin >= b => [(b, 1.0); 2],
        (Some(a), None) => [(a, 1.0), (a * one[1].thin / one[0].thin, FADED)],
        (None, Some(b)) => [(b * one[0].thin / one[1].thin, FADED), (b, 1.0)],
        (None, None) => [(pens(k, all, None)?.cut?, 1.0); 2],
    })
}
/// In a direction that came out paler, thick strokes thin out here and there.
const FADED: f64 = 0.8;

fn bars(all: &[Track], cuts: Cuts, heavy: bool) -> Vec<Bar> {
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
            if k > 0 && k + 1 < runs.len() && r.1 - r.0 < if r.2 { 8 } else { 10 } {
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
            if on != heavy || hi - lo < 6.0 {
                continue;
            }
            let q = (p.len() / 4).max(1);
            let end = |s: &[(usize, f64, f64)]| s.iter().map(|x| x.1).sum::<f64>() / s.len() as f64;
            if (end(&p[..q]) - end(&p[p.len() - q..])).abs() > (hi - lo) * 0.2 {
                continue;
            }
            out.push(Bar {
                up: t.up,
                pos: median(p.iter().map(|x| x.1).collect()),
                lo,
                hi,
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
                        && (o.lo - b[j].lo).abs() <= 12.0
                        && (o.hi - b[j].hi).abs() <= 12.0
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
    body.retain(|b| usual(&some, b.2 - b.1));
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
fn caps(k: &Dark, b: &Band) -> Vec<f64> {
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
        let out_side = dark(mid, far, far + 4).max(dark(mid, b.q as usize + 8, b.q as usize + 12));
        if t - a <= 7 && weight >= 1.7 && least(mid.saturating_sub(1)).max(least(mid)) > 0.3 && out_side < 0.4 {
            out.push((a..t).map(|t| t as f64 * dark(t, r0, r1)).sum::<f64>() / (a..t).map(|t| dark(t, r0, r1)).sum::<f64>());
        }
    }
    out
}

/// Windows and doors: the stretches of a wall between two strokes across it
/// where a face is missing or thin. Thick lines drawn there leave the walls.
fn openings(k: &Dark, walls: &mut Vec<Bar>, thin: &[Bar], axes: &[Bar]) -> Vec<(Kind, Bar)> {
    let mut out = Vec::new();
    for b in bands(walls) {
        let cap = caps(k, &b);
        let mut cuts: Vec<(f64, bool)> = cap.iter().map(|c| (*c, true)).collect();
        for e in b.parts.iter().flat_map(|p| [p.0, p.1]) {
            if !cap.iter().any(|c| (c - e).abs() <= 6.0) {
                cuts.push((e, false));
            }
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
            if hi - lo < 8.0 || hi - lo > 130.0 {
                continue;
            }
            let faces = [cover(walls, b.p, 3.0, lo, hi), cover(walls, b.q, 3.0, lo, hi)];
            let mut glass: Vec<f64> = thin
                .iter()
                .chain(walls.iter())
                .filter(|o| o.up == b.up && o.pos > b.p + 2.6 && o.pos < b.q - 2.6 && o.hi.min(hi) - o.lo.max(lo) > (hi - lo) * 0.3)
                .map(|o| o.pos)
                .collect();
            glass.sort_by(f64::total_cmp);
            glass.dedup_by(|x, y| (*x - *y).abs() < 2.0);
            glass.retain(|g| cover(thin, *g, 2.0, lo, hi) + cover(walls, *g, 2.0, lo, hi) >= 0.6);
            let inside = lo >= first && hi <= last;
            let open = if c0 && c1 {
                faces[0].min(faces[1]) < 0.55 || !glass.is_empty()
            } else {
                inside && faces[0].max(faces[1]) < 0.45
            };
            if !open {
                continue;
            }
            // Without its sides, something must be drawn there: two walls that
            // end one before the other are not the sides of a door.
            if !(c0 && c1) && glass.is_empty() && cover(thin, b.p, 5.0, lo, hi).max(cover(thin, b.q, 5.0, lo, hi)) < 0.4 {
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
            if met || twice {
                continue;
            }
            // The axis of a door crosses it and goes on past both faces.
            let axis = {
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
            };
            let kind = if axis && glass.is_empty() { Kind::Door } else { Kind::Window };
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
            (joined(x.lo) && joined(x.hi)) || twin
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
    let touch = |x: &Bar, y: &Bar| -> bool {
        if x.up == y.up {
            return false;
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

fn build(k: &Dark, axes: &[Bar], texts: &[[f64; 4]]) -> Option<(Cuts, Vec<(Kind, Bar)>)> {
    let mut all = tracks(k, false);
    all.extend(tracks(k, true));
    // Letters are made of strokes too.
    all.retain(|t| {
        let (a, b, r) = (t.pts[0].0 as f64, t.pts[t.pts.len() - 1].0 as f64, t.pts[t.pts.len() / 2].1);
        !texts.iter().any(|x| {
            let [t0, r0, t1, r1] = if t.up { [x[1], x[0], x[3], x[2]] } else { *x };
            a >= t0 - 4.0 && b <= t1 + 4.0 && r >= r0 - 4.0 && r <= r1 + 4.0
        })
    });
    let cut = two_pens(k, &all)?;
    let mut walls = bars(&all, cut, true);
    let thin = bars(&all, cut, false);
    drop_dashes(&mut walls);
    align(&mut walls);
    mend(&mut walls, &thin, &cut);
    align(&mut walls);
    corners(&mut walls);
    walls.retain(|b| b.len() >= 4.0);
    let mut holes = openings(k, &mut walls, &thin, axes);
    drop_strays(&mut walls, &holes);
    let walls = sound(walls, &mut holes);
    let mut out: Vec<(Kind, Bar)> = walls.into_iter().map(|b| (Kind::Wall, b)).collect();
    if out.iter().map(|o| o.1.len()).sum::<f64>() < 400.0 {
        return None;
    }
    out.extend(holes);
    Some((cut, out))
}

/// Weight of the ink across a line, pixel by pixel along it.
fn weights(k: &Dark, s: &VectorSegment) -> Vec<f64> {
    let n = s.length_px.ceil().max(1.0) as usize;
    let (ux, uy) = ((s.x2 - s.x1) / s.length_px, (s.y2 - s.y1) / s.length_px);
    let raw: Vec<f64> = (0..=n)
        .map(|i| {
            let f = i as f64 / n as f64;
            let (x, y) = (s.x1 + (s.x2 - s.x1) * f, s.y1 + (s.y2 - s.y1) * f);
            (-6..=6)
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
        .filter(|s| s.enabled && s.length_px <= 120.0)
        .filter_map(|s| {
            let up = angle_diff_deg(s.angle_deg, 90.0) <= 8.0;
            if !up && angle_diff_deg(s.angle_deg, 0.0) > 8.0 {
                return None;
            }
            let (a, b, pos) = if up { (s.y1, s.y2, (s.x1 + s.x2) * 0.5) } else { (s.x1, s.x2, (s.y1 + s.y2) * 0.5) };
            Some(Bar { up, pos, lo: a.min(b), hi: a.max(b) })
        })
        .collect();
    let (cuts, found) = build(&k, &axes, texts)?;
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
                && (5.0..=32.0).contains(&(dx * a.sin() - dy * a.cos()).abs())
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
    let mut out = Vec::new();
    for mut s in segs.drain(..) {
        let old = matches!(s.layer.as_str(), "MURI" | "FINESTRE" | "PORTE");
        if !s.enabled || s.length_px < 0.5 {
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
            if on >= 4 {
                s.layer = "SCALE".to_string();
                out.push(s);
                continue;
            }
        }
        if slanted(&s) && hatch(&s) {
            s.layer = sheet::LAYER.to_string();
            s.source = "hatch".into();
            out.push(s);
            continue;
        }
        if !old {
            if !covered(&s, 2.5, None) {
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
        if covered(&s, 6.0, up) || (s.length_px <= 14.0 && covered(&s, 6.0, None)) {
            continue;
        }
        if up.is_none() && s.length_px >= 10.0 && !by_stairs(&s) && slanted_wall(&s) {
            // A slanted wall, with its opening in the middle.
            let w = weights(&k, &s);
            let mut runs: Vec<(usize, usize, bool)> = Vec::new();
            for (i, w) in w.iter().enumerate() {
                match runs.last_mut() {
                    Some(r) if r.2 == (*w >= cut) => r.1 = i,
                    _ => runs.push((i, i, *w >= cut)),
                }
            }
            if runs.iter().any(|r| r.2 && r.1 - r.0 >= 6) {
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
        s.layer = if by_stairs(&s) { "SCALE" } else { sheet::LAYER }.to_string();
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
    for (i, (kind, b)) in found.iter().enumerate() {
        let [x1, y1, x2, y2] = if b.up {
            [b.pos, b.lo, b.pos, b.hi]
        } else {
            [b.lo, b.pos, b.hi, b.pos]
        };
        out.push(VectorSegment {
            id: format!("tratto_grosso_{i}"),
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
    *segs = out;
    let faces: Vec<Bar> = found.iter().filter(|f| f.0 == Kind::Wall).map(|f| f.1.clone()).collect();
    let mut by: Vec<(f64, f64)> =
        bands(&faces).iter().map(|b| (b.q - b.p, b.parts.iter().map(|p| p.1 - p.0).sum::<f64>())).collect();
    by.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = by.iter().map(|b| b.1).sum::<f64>() * 0.5;
    let mut sum = 0.0;
    let mid = by.iter().find(|b| {
        sum += b.1;
        sum >= half
    });
    Some(mid.map_or(0.0, |b| b.0))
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
    fn a_sheet_with_one_pen_is_left_alone() {
        for pen in [1, 2, 4] {
            let mut segs = Vec::new();
            assert!(rebuild(&mut segs, &room(pen, pen), &[]).is_none(), "{pen}");
            assert!(segs.is_empty());
        }
    }
}
