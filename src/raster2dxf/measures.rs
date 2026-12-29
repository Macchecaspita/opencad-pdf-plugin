// SPDX-License-Identifier: GPL-3.0-only
//! Walls put where the written measures say.
//!
//! A chain of dimensions is believed when its numbers add up: to the overall
//! number written on another line, or to the length the drawing has there. The
//! faces of the walls standing at its ticks then go exactly to those measures
//! and what lies between them follows. A chain that does not add up moves
//! nothing.

use std::collections::HashMap;

use crate::raster2dxf::chains::{DERIVED, MEASURED};
use crate::raster2dxf::hatch::HatchArea;
use crate::raster2dxf::{angle_diff_deg, normalize_angle_deg, DetectedText, DimensionConstraint, ResolvedUnit, VectorCircle, VectorSegment};

/// How far a tick may be from its measure, in pixels.
const TICK: f64 = 10.0;
/// How far it usually is.
const BLOT: f64 = 2.5;
/// How different the scales of two chains of one sheet may be.
const SCALES: f64 = 0.013;
/// How far the face of a wall may be from the tick that measures it.
const FACE: f64 = 5.5;
/// How close the ends of two dimensions on different lines must be to be the same.
const SAME: f64 = 8.0;

/// A stretch of a dimension line, in pixels, with its number in millimetres.
#[derive(Debug, Clone)]
struct Part {
    /// `None` where the ticks leave a stretch that has no dimension.
    dim: Option<usize>,
    a: f64,
    b: f64,
    read: Option<i64>,
    /// Between two ticks drawn close: a thin wall, or one blot.
    gap: bool,
}

/// Stretches of one line that follow each other.
#[derive(Debug, Clone)]
struct Run {
    upright: bool,
    pos: f64,
    parts: Vec<Part>,
}

impl Run {
    fn a(&self) -> f64 {
        self.parts[0].a
    }
    fn b(&self) -> f64 {
        self.parts[self.parts.len() - 1].b
    }
}

/// A chain that adds up: millimetres from its first tick to each of the others.
#[derive(Debug, Clone)]
struct Closed {
    run: usize,
    at: Vec<i64>,
}

/// What was done to the drawing.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub chains: usize,
    pub faces: usize,
    /// Numbers that could not be read, or were misread, known from the sum.
    pub filled: usize,
    /// Numbers that disagree with the chains.
    pub wrong: usize,
    pub m_per_px: f64,
    /// Whether the numbers of the sheet go by five centimetres.
    pub fives: bool,
    /// Positions written on the sheet, in pixels: `[across, down]`.
    pub fixed: [Vec<f64>; 2],
}

/// Cost of a tick `px` away from its measure.
fn stray(px: f64) -> f64 {
    let x = px.abs() / BLOT;
    if x <= 1.0 { x * x } else { 2.0 * x - 1.0 }
}

fn mm(metres: f64) -> i64 {
    (metres * 1000.0).round() as i64
}

/// `sums`: with the totals that were not read but added up.
fn runs(dims: &[DimensionConstraint], sums: bool) -> Vec<Run> {
    let mut lines: Vec<Run> = Vec::new();
    for (i, d) in dims.iter().enumerate().filter(|(_, d)| d.enabled && !d.is_outlier && d.is_chain_dim) {
        let Some((p, q)) = d.p1.zip(d.p2) else { continue };
        let upright = (45.0..=135.0).contains(&d.orientation_deg);
        let k = usize::from(upright);
        let (a, b, pos) = (p[k].min(q[k]), p[k].max(q[k]), (p[1 - k] + q[1 - k]) * 0.5);
        if b - a < 3.0 {
            continue;
        }
        let read = (d.raw_text != MEASURED && d.value_meters > 0.0 && (sums || d.confidence > DERIVED)).then(|| mm(d.value_meters));
        let part = Part { dim: Some(i), a, b, read, gap: false };
        match lines.iter_mut().find(|l| l.upright == upright && (l.pos - pos).abs() <= 6.0) {
            Some(l) => l.parts.push(part),
            None => lines.push(Run { upright, pos, parts: vec![part] }),
        }
    }
    let mut out: Vec<Run> = Vec::new();
    for mut l in lines {
        l.parts.sort_by(|x, y| x.a.total_cmp(&y.a));
        let mut now: Vec<Part> = Vec::new();
        for p in l.parts {
            match now.last() {
                Some(q) if p.a < q.b - 6.0 => continue,
                Some(q) if p.a > q.b + 4.0 && p.a <= q.b + 25.0 => {
                    let gap = Part { dim: None, a: q.b, b: p.a, read: None, gap: true };
                    now.push(gap);
                }
                Some(q) if p.a > q.b + 10.0 => out.push(Run { upright: l.upright, pos: l.pos, parts: std::mem::take(&mut now) }),
                _ => {}
            }
            now.push(p);
        }
        if !now.is_empty() {
            out.push(Run { upright: l.upright, pos: l.pos, parts: now });
        }
    }
    out
}

/// Numbers read beside a stretch that did not fit when they were first tried,
/// and those that come back on the whole sheet.
struct Hints {
    near: Vec<(bool, f64, f64, i64)>,
    usual: Vec<i64>,
}

impl Hints {
    fn new(dims: &[DimensionConstraint], all: &[Run]) -> Self {
        let near: Vec<(bool, f64, f64, i64)> = dims
            .iter()
            .filter(|d| !d.enabled && d.value_meters > 0.0)
            .map(|d| {
                let up = (45.0..=135.0).contains(&d.orientation_deg);
                (up, if up { d.cy } else { d.cx }, if up { d.cx } else { d.cy }, mm(d.value_meters))
            })
            // Beside a dimension line: elsewhere they are the numbers of the rooms.
            .filter(|n| all.iter().any(|r| r.upright == n.0 && (r.pos - n.2).abs() <= 36.0 && n.1 >= r.a() - 40.0 && n.1 <= r.b() + 40.0))
            .collect();
        // Thicknesses read on a chain, or tried more than once.
        let mut usual: Vec<i64> = all.iter().flat_map(|r| r.parts.iter().filter_map(|p| p.read)).filter(|v| (50..=600).contains(v)).collect();
        usual.sort_unstable();
        usual.dedup();
        for n in &near {
            if n.3 <= 600 && near.iter().filter(|o| o.3 == n.3).count() >= 2 && !usual.contains(&n.3) {
                usual.push(n.3);
            }
        }
        Self { near, usual }
    }

    fn cost(&self, run: &Run, p: &Part, v: i64) -> f64 {
        let mid = (p.a + p.b) * 0.5;
        // Where there is no room for it, the number is written to one side.
        let away = self
            .near
            .iter()
            .filter(|n| n.0 == run.upright && n.3 == v && (n.2 - run.pos).abs() <= 36.0)
            .map(|n| (n.1 - mid).abs())
            .fold(f64::MAX, f64::min);
        if away <= 16.0 {
            0.0
        } else if away <= 30.0 {
            0.5
        } else if self.usual.is_empty() || self.usual.contains(&v) {
            1.5
        } else if self.usual.len() == 1 {
            // One is not enough to tell what walls there are.
            2.5
        } else {
            5.0
        }
    }
}

/// Millimetres at each tick of a run that is `total` long, or `None` when its
/// numbers do not add up to that.
fn add_up(run: &Run, total: i64, grid: i64, hints: &Hints) -> Option<(Vec<i64>, f64)> {
    let per_px = total as f64 / (run.b() - run.a());
    // Only the thickness of a wall can be told from the sum, not a room.
    if run.parts.iter().any(|p| p.read.is_none() && (p.b - p.a) * per_px > 600.0) {
        return None;
    }
    // For each sum reached so far: its cost, how much of it is for odd
    // numbers, and the sums before it.
    let mut at: HashMap<i64, (f64, f64, Vec<i64>)> = HashMap::from([(0, (0.0, 0.0, vec![0]))]);
    for (i, p) in run.parts.iter().enumerate() {
        let options: Vec<(i64, f64)> = match p.read {
            Some(v) => {
                // On a sheet that goes by five, 203 is a 200 with a tick on it.
                let low = v.div_euclid(grid) * grid;
                if low == v {
                    vec![(v, 0.0)]
                } else {
                    [(low, 0.5), (low + grid, 0.5), (v, 1.0)].into_iter().filter(|o| (o.0 - v).abs() <= 30 && o.0 > 0).collect()
                }
            }
            None => {
                let m = (p.b - p.a) * per_px;
                let (lo, hi) = (((m - 200.0) / grid as f64).ceil() as i64, ((m + 200.0) / grid as f64).floor() as i64);
                let blot = (p.gap && p.b - p.a <= 12.0).then_some((0, 0.0));
                (lo..=hi).map(|k| k * grid).filter(|v| *v >= 50).map(|v| (v, hints.cost(run, p, v))).chain(blot).collect()
            }
        };
        // A tick is a blot: it lies between the end of one stretch and the start of the next.
        let (lo, hi) = match run.parts.get(i + 1) {
            Some(n) if n.gap && n.b - n.a <= 12.0 => (p.b, n.b),
            Some(n) => (p.b.min(n.a), p.b.max(n.a)),
            None => (p.b, p.b),
        };
        let mut next: HashMap<i64, (f64, f64, Vec<i64>)> = HashMap::new();
        for (sum, (cost, odd, path)) in &at {
            for (v, extra) in &options {
                let s = sum + v;
                let px = run.a() + s as f64 / per_px;
                let lo = if p.gap && *v == 0 { lo.min(p.a) } else { lo };
                let off = (lo - px).max(px - hi).max(0.0);
                if off > TICK {
                    continue;
                }
                let c = cost + extra + stray(off);
                if next.get(&s).map_or(true, |o| c < o.0) {
                    let mut path = path.clone();
                    path.push(s);
                    next.insert(s, (c, odd + extra, path));
                }
            }
        }
        at = next;
    }
    // Reached only with thicknesses found nowhere else: it does not add up.
    let n = run.parts.iter().filter(|p| !p.gap).count() as f64;
    at.remove(&total).filter(|(c, odd, _)| *odd <= n * 0.8 && *c <= n * 2.2).map(|(c, _, p)| (p, c))
}

/// How much of a run was read: numbers, and share of its length.
fn known(run: &Run) -> (usize, f64) {
    let on: f64 = run.parts.iter().filter(|p| p.read.is_some()).map(|p| p.b - p.a).sum();
    (run.parts.iter().filter(|p| p.read.is_some()).count(), on / (run.b() - run.a()))
}

/// The run adds up to a length close to the one drawn, not written anywhere.
fn add_up_alone(run: &Run, least: usize, per_px: f64, within: f64, grid: i64, hints: &Hints) -> Option<(Vec<i64>, f64)> {
    let (n, share) = known(run);
    let all = n == run.parts.len();
    if n < least || share < 0.6 || (grid < 50 && !all) {
        return None;
    }
    let len = (run.b() - run.a()) * per_px;
    let (lo, hi) = ((len * (1.0 - within) / grid as f64).ceil() as i64, (len * (1.0 + within) / grid as f64).floor() as i64);
    let mut ways: Vec<(Vec<i64>, f64)> = (lo..=hi)
        .filter_map(|k| {
            let (at, cost) = add_up(run, k * grid, grid, hints)?;
            let off = (len - (k * grid) as f64) / per_px;
            Some((at, cost + stray(off)))
        })
        .collect();
    ways.sort_by(|a, b| a.1.total_cmp(&b.1));
    // Two sums as good as each other tell nothing.
    if ways.len() >= 2 && ways[1].1 - ways[0].1 < 2.5 {
        return None;
    }
    ways.into_iter().next()
}

/// Overall numbers between the ends of a run, written on other lines.
fn totals(run: &Run, all: &[Run]) -> Vec<i64> {
    let mut out = Vec::new();
    for o in all.iter().filter(|o| o.upright == run.upright && (o.pos - run.pos).abs() > 6.0) {
        for i in 0..o.parts.len() {
            if (o.parts[i].a - run.a()).abs() > SAME {
                continue;
            }
            let mut sum = 0;
            for p in &o.parts[i..] {
                let Some(v) = p.read else { break };
                sum += v;
                if (p.b - run.b()).abs() <= SAME && !out.contains(&sum) {
                    out.push(sum);
                }
            }
        }
    }
    out
}

/// Runs with the walls at their ends, where an overall dimension starts or
/// stops a wall further than they do.
fn reach(all: &mut [Run]) {
    let spans: Vec<(bool, f64, f64, f64)> =
        all.iter().filter(|r| r.parts.iter().all(|p| p.read.is_some())).map(|r| (r.upright, r.pos, r.a(), r.b())).collect();
    for r in all.iter_mut().filter(|r| r.parts.iter().filter(|p| p.read.is_some()).count() >= 2) {
        let (a, b) = (r.a(), r.b());
        let Some(s) = spans.iter().find(|s| {
            let (left, right) = (a - s.2, s.3 - b);
            s.0 == r.upright && (s.1 - r.pos).abs() > 6.0 && (-SAME..=30.0).contains(&left) && (-SAME..=30.0).contains(&right) && left.max(right) > SAME
        }) else {
            continue;
        };
        let end = |a: f64, b: f64| Part { dim: None, a, b, read: None, gap: false };
        if a - s.2 > SAME {
            r.parts.insert(0, end(s.2, a));
        }
        if s.3 - b > SAME {
            r.parts.push(end(b, s.3));
        }
    }
}

fn close(all: &[Run], grid: i64, m_per_px: f64, hints: &Hints) -> Vec<Closed> {
    let guess = m_per_px * 1000.0;
    let mut done: Vec<Closed> = Vec::new();
    let long: Vec<usize> = (0..all.len()).filter(|&i| all[i].parts.len() >= 2).collect();
    let close_to = |total: i64, run: &Run, per_px: f64, within: f64| (total as f64 / ((run.b() - run.a()) * per_px) - 1.0).abs() <= within;
    // Against the overall number of another line.
    let mut found: Vec<(Closed, f64, f64)> = Vec::new();
    for &i in &long {
        let (n, share) = known(&all[i]);
        if n < 2 || share < 0.6 {
            continue;
        }
        let best = totals(&all[i], all)
            .into_iter()
            .filter(|t| close_to(*t, &all[i], guess, 0.045))
            .filter_map(|t| add_up(&all[i], t, grid, hints))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((at, cost)) = best {
            let per_px = at[at.len() - 1] as f64 / (all[i].b() - all[i].a());
            found.push((Closed { run: i, at }, per_px, cost / all[i].parts.len() as f64));
        }
    }
    // A sheet has one scale: the one of the chain that adds up best.
    if let Some(best) = found.iter().min_by(|a, b| a.2.total_cmp(&b.2)).map(|f| f.1) {
        done.extend(found.into_iter().filter(|f| (f.1 / best - 1.0).abs() <= SCALES).map(|f| f.0));
    }
    // Two chains on opposite sides that come to the same sum.
    {
        let first = done.first().map(|d| d.at[d.at.len() - 1] as f64 / (all[d.run].b() - all[d.run].a()));
        let (per_px, within) = first.map_or((guess, 0.03), |s| (s, SCALES));
        for (k, &i) in long.iter().enumerate() {
            for &j in &long[k + 1..] {
                let (a, b) = (&all[i], &all[j]);
                if done.iter().any(|d| d.run == i || d.run == j) {
                    continue;
                }
                if a.upright != b.upright || (a.pos - b.pos).abs() <= 6.0 || (a.a() - b.a()).abs() > SAME || (a.b() - b.b()).abs() > SAME {
                    continue;
                }
                // With two numbers and no scale, a thin wall between them may be missed.
                let doubt = |r: &Run| first.is_none() && known(r).0 < 3 && r.parts.iter().any(|p| p.gap);
                if doubt(a) || doubt(b) {
                    continue;
                }
                let one = add_up_alone(a, 2, per_px, within, grid, hints).zip(add_up_alone(b, 2, per_px, within, grid, hints));
                if let Some((x, y)) = one.filter(|(x, y)| x.0.last() == y.0.last()) {
                    for (run, (at, _)) in [(i, x), (j, y)] {
                        if done.iter().all(|d| d.run != run) {
                            done.push(Closed { run, at });
                        }
                    }
                }
            }
        }
    }
    // The others against the scale found this way, best on their own side.
    for side in [true, false] {
        if done.is_empty() {
            break;
        }
        for &i in &long {
            if done.iter().any(|d| d.run == i) {
                continue;
            }
            let longest = |same: bool| {
                done.iter()
                    .filter(|d| !same || all[d.run].upright == all[i].upright)
                    .max_by(|a, b| (all[a.run].b() - all[a.run].a()).total_cmp(&(all[b.run].b() - all[b.run].a())))
                    .map(|d| d.at[d.at.len() - 1] as f64 / (all[d.run].b() - all[d.run].a()))
            };
            let Some(per_px) = longest(side) else { continue };
            // An overall number that may well be right, and is not reached.
            if known(&all[i]).0 >= 2 && totals(&all[i], all).into_iter().any(|t| close_to(t, &all[i], per_px, SCALES * 0.5)) {
                continue;
            }
            if let Some((at, _)) = add_up_alone(&all[i], if side { 2 } else { 3 }, per_px, SCALES, grid, hints) {
                done.push(Closed { run: i, at });
            }
        }
    }
    done
}

/// The chains of a sheet drawn by hand. Lengths are a few hundredths off from
/// one line to the next, so no two chains agree; but when all their numbers
/// were read, are round and nearly fit the scale, they are right as they are.
fn by_hand(all: &[Run], m_per_px: f64) -> Vec<Closed> {
    // A tick drawn thick is not a stretch without its number.
    let told = |p: &Part| p.read.is_some() || (p.gap && p.b - p.a <= 12.0);
    let whole: Vec<usize> = (0..all.len()).filter(|&i| all[i].parts.iter().all(told)).collect();
    let sum = |i: usize| all[i].parts.iter().filter_map(|p| p.read).sum::<i64>();
    let numbers: Vec<i64> = whole.iter().flat_map(|&i| all[i].parts.iter().filter_map(|p| p.read)).collect();
    let chains = |upright: bool| whole.iter().any(|&i| all[i].upright == upright && all[i].parts.len() >= 2);
    let near = |i: usize| (sum(i) as f64 / ((all[i].b() - all[i].a()) * m_per_px * 1000.0) - 1.0).abs() <= 0.045;
    // A long line with holes in it leaves too much untold.
    let holes = all.iter().any(|r| r.parts.len() >= 2 && !r.parts.iter().all(told));
    if numbers.len() < 8 || holes || !chains(true) || !chains(false) || numbers.iter().any(|v| v % 50 != 0) || !whole.iter().all(|&i| near(i)) {
        return Vec::new();
    }
    whole
        .into_iter()
        .map(|run| {
            let mut at = vec![0];
            for p in &all[run].parts {
                at.push(at[at.len() - 1] + p.read.unwrap_or(0));
            }
            Closed { run, at }
        })
        .collect()
}

/// Straight pieces between the faces whose place is written.
#[derive(Debug, Clone)]
struct Axis {
    /// Pixels on the scan and pixels where they go.
    pins: Vec<[f64; 2]>,
    /// Slope outside the first and the last.
    slope: f64,
}

impl Axis {
    fn map(&self, v: f64) -> f64 {
        let Some(first) = self.pins.first() else { return v };
        // The same wall, drawn a hair to one side further on.
        if let Some(p) = self.pins.iter().filter(|p| (p[0] - v).abs() <= 1.5).min_by(|a, b| (a[0] - v).abs().total_cmp(&(b[0] - v).abs())) {
            return p[1];
        }
        let last = self.pins[self.pins.len() - 1];
        if v <= first[0] {
            return first[1] + (v - first[0]) * self.slope;
        }
        if v >= last[0] {
            return last[1] + (v - last[0]) * self.slope;
        }
        let i = self.pins.partition_point(|p| p[0] <= v).clamp(1, self.pins.len() - 1);
        let (p, q) = (self.pins[i - 1], self.pins[i]);
        p[1] + (v - p[0]) * (q[1] - p[1]) / (q[0] - p[0])
    }
}

/// A tick of a chain: the stretch of line it covers, and its millimetres.
struct Tick {
    lo: f64,
    hi: f64,
    mm: f64,
}

impl Tick {
    fn mid(&self) -> f64 {
        (self.lo + self.hi) * 0.5
    }
}

/// The ticks of a chain that adds up; the two ends of a blot are one.
fn ticks(run: &Run, at: &[i64]) -> Vec<Tick> {
    let n = run.parts.len();
    let mut out: Vec<Tick> = Vec::new();
    for (i, m) in at.iter().enumerate() {
        let (lo, hi) = match i {
            0 => (run.a(), run.a()),
            i if i == n => (run.b(), run.b()),
            i => (run.parts[i - 1].b.min(run.parts[i].a), run.parts[i - 1].b.max(run.parts[i].a)),
        };
        match out.last_mut() {
            Some(t) if t.mm == *m as f64 => t.hi = hi,
            _ => out.push(Tick { lo, hi, mm: *m as f64 }),
        }
    }
    out
}

/// Pixel of the zero and pixels per millimetre that suit all the ticks best.
fn fit(ticks: &[Tick]) -> (f64, f64) {
    let n = ticks.len() as f64;
    let (x, y) = (ticks.iter().map(|t| t.mm).sum::<f64>() / n, ticks.iter().map(Tick::mid).sum::<f64>() / n);
    let xx: f64 = ticks.iter().map(|t| (t.mm - x).powi(2)).sum();
    let k = ticks.iter().map(|t| (t.mm - x) * (t.mid() - y)).sum::<f64>() / xx;
    (y - k * x, k)
}

/// The same, on the walls: ticks are blots, and may all lie to one side.
/// The place and scale are kept where most measures fall on a face.
fn fit_on(ticks: &[Tick], faces: &[(f64, f64)]) -> (f64, f64) {
    let (zero, k) = fit(ticks);
    let mid = ticks.iter().map(|t| t.mm).sum::<f64>() / ticks.len() as f64;
    let cost = |zero: f64, k: f64| -> f64 {
        ticks
            .iter()
            .map(|t| {
                let due = zero + t.mm * k;
                let face = faces.iter().map(|f| (f.0 - due).abs()).fold(4.0, f64::min);
                face + 0.25 * (t.lo - due).max(due - t.hi).clamp(0.0, TICK)
            })
            .sum()
    };
    let mut best = (cost(zero, k), zero, k);
    for i in -12..=12 {
        let k2 = k * (1.0 + i as f64 * 0.0005);
        for j in -28..=28 {
            // Turned about the middle of the chain, then moved.
            let z2 = zero + mid * (k - k2) + j as f64 * 0.25;
            let c = cost(z2, k2);
            if c < best.0 - 1e-9 {
                best = (c, z2, k2);
            }
        }
    }
    (best.1, best.2)
}

/// Faces standing across an axis: where they are and how long.
fn faces(segs: &[VectorSegment], upright: bool) -> Vec<(f64, f64)> {
    segs.iter()
        .filter(|s| s.enabled && s.layer == "MURI" && s.length_px >= 12.0)
        .filter(|s| angle_diff_deg(s.angle_deg, if upright { 90.0 } else { 0.0 }) <= 1.0)
        .map(|s| (if upright { (s.x1 + s.x2) * 0.5 } else { (s.y1 + s.y2) * 0.5 }, s.length_px))
        .collect()
}

/// The other face of the wall that has one at `f`: how far, with its sign.
fn thickness(segs: &[VectorSegment], upright: bool, f: f64, m_per_px: f64) -> Option<f64> {
    let line = |s: &VectorSegment| {
        if upright {
            ((s.x1 + s.x2) * 0.5, s.y1.min(s.y2), s.y1.max(s.y2))
        } else {
            ((s.y1 + s.y2) * 0.5, s.x1.min(s.x2), s.x1.max(s.x2))
        }
    };
    let walls: Vec<(f64, f64, f64)> = segs
        .iter()
        .filter(|s| s.enabled && s.layer == "MURI" && s.length_px >= 12.0)
        .filter(|s| angle_diff_deg(s.angle_deg, if upright { 90.0 } else { 0.0 }) <= 1.0)
        .map(line)
        .collect();
    let mut beside: Vec<(f64, f64)> = Vec::new();
    for a in walls.iter().filter(|w| (w.0 - f).abs() <= 1.5) {
        for b in &walls {
            let (gap, on) = (b.0 - f, a.2.min(b.2) - a.1.max(b.1));
            if on > 0.0 && (0.08..=0.45).contains(&(gap.abs() * m_per_px)) {
                match beside.iter_mut().find(|g| (g.0 - gap).abs() <= 1.5) {
                    Some(g) => g.1 += on,
                    None => beside.push((gap, on)),
                }
            }
        }
    }
    beside.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(|g| g.0)
}

/// Put the drawing on the measures of the chains that add up. `None`, and
/// nothing changed, when no chain does.
pub fn settle(
    segs: &mut [VectorSegment],
    circles: &mut [VectorCircle],
    dims: &mut [DimensionConstraint],
    texts: &mut [DetectedText],
    hatches: &mut [HatchArea],
    m_per_px: f64,
) -> Option<Report> {
    let mut all = runs(dims, false);
    reach(&mut all);
    let read: Vec<i64> = all.iter().flat_map(|r| r.parts.iter().filter_map(|p| p.read)).collect();
    let fives = read.len() >= 4 && read.iter().filter(|v| **v % 50 == 0).count() * 10 >= read.len() * 7;
    let grid = if fives { 50 } else { 10 };
    let hints = Hints::new(dims, &all);
    let mut done = close(&all, grid, m_per_px, &hints);
    // A total that was added up confirms its chain only at the scale of others.
    let size = |all: &[Run], d: &Closed| d.at[d.at.len() - 1] as f64 / (all[d.run].b() - all[d.run].a());
    if let Some(per_px) = done.iter().max_by_key(|d| d.at[d.at.len() - 1]).map(|d| size(&all, d)) {
        let mut more = runs(dims, true);
        reach(&mut more);
        let also = close(&more, grid, per_px / 1000.0, &Hints::new(dims, &more));
        if also.len() > done.len() && also.iter().all(|d| (size(&more, d) / per_px - 1.0).abs() <= SCALES) {
            (all, done) = (more, also);
        }
    }
    let loose = by_hand(&all, m_per_px);
    let hand = done.len() * 2 < loose.len();
    if hand {
        done = loose;
    }
    let length = |d: &Closed| all[d.run].b() - all[d.run].a();
    let longest = done.iter().max_by(|a, b| length(a).total_cmp(&length(b)))?;
    // One scale for the drawing: what differs along the other side is made up
    // for by moving, not by the scale.
    let main = usize::from(all[longest.run].upright);
    // The ticks of each side together, counted from the first of its longest chain.
    let mut sides: [Vec<(usize, f64)>; 2] = [Vec::new(), Vec::new()];
    let mut fits = [None, None];
    for k in 0..2 {
        let mut here: Vec<usize> = (0..done.len()).filter(|&i| all[done[i].run].upright == (k == 1)).collect();
        let Some(&base) = here.iter().max_by(|&&a, &&b| length(&done[a]).total_cmp(&length(&done[b]))) else { continue };
        let (zero, k_px) = fit(&ticks(&all[done[base].run], &done[base].at));
        let mut together: Vec<Tick> = Vec::new();
        here.sort_by(|&a, &b| length(&done[b]).total_cmp(&length(&done[a])));
        for i in here {
            let mut own = ticks(&all[done[i].run], &done[i].at);
            let mut off: Vec<f64> = own.iter().map(|t| (t.mid() - zero) / k_px - t.mm).collect();
            off.sort_by(f64::total_cmp);
            let mean = off.iter().sum::<f64>() / off.len() as f64;
            let off = if hand { mean } else { off[off.len() / 2] };
            // Two chains that start or stop at the same wall share its place.
            let shared = together
                .iter()
                .flat_map(|t| own.iter().map(move |o| ((t.mid() - o.mid()).abs(), t.mm - o.mm)))
                .filter(|s| hand && s.0 <= SAME)
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let off = if let Some(s) = shared {
                s.1
            } else if off.abs() < 60.0 { 0.0 } else { (off / grid as f64).round() * grid as f64 };
            own.iter_mut().for_each(|t| t.mm += off);
            together.extend(own);
            sides[k].push((i, off));
        }
        fits[k] = Some(if hand { (zero, k_px) } else { fit_on(&together, &faces(segs, k == 0)) });
    }
    let scale = 1.0 / fits[main]?.1;
    let mut report = Report { chains: done.len(), m_per_px: scale / 1000.0, fives, ..Report::default() };
    let mut axes = [Axis { pins: Vec::new(), slope: 1.0 }, Axis { pins: Vec::new(), slope: 1.0 }];
    // Where each tick of the closed chains goes.
    let mut nodes: [Vec<(f64, f64)>; 2] = [Vec::new(), Vec::new()];
    let mut settled: Vec<(usize, i64, f64, f64)> = Vec::new();
    for k in 0..2 {
        let upright = k == 1;
        let Some((zero, k_px)) = fits[k] else { continue };
        let own = 1.0 / k_px;
        let faces = faces(segs, !upright);
        // Scan position, millimetres, distance between the two.
        let mut pins: Vec<(f64, f64, f64)> = Vec::new();
        let mut known: Vec<(f64, f64)> = Vec::new();
        for &(i, off) in &sides[k] {
            let d = &done[i];
            let run = &all[d.run];
            let ticks = ticks(run, &d.at);
            for (i, t) in ticks.iter().enumerate() {
                let (px, m) = (t.mid(), t.mm + off);
                known.push((px, m));
                // Where the scale puts it. A tick may be drawn a little off,
                // and so may the wall: the face that suits both is taken.
                let due = zero + m / own;
                let from = |f: f64| (t.lo - f).max(f - t.hi).max(0.0);
                // By hand only the tick tells which wall is meant.
                let (trust, slack) = if hand { (0.05, TICK * 4.0) } else { (1.0, TICK) };
                let score = |f: &(f64, f64)| (f.0 - due).abs() * trust + from(f.0) * 0.5 - f.1.min(100.0) / 50.0;
                let near = faces
                    .iter()
                    .filter(|f| (from(f.0) <= if hand && (i == 0 || i + 1 == ticks.len()) { TICK } else { FACE } && (f.0 - due).abs() <= slack) || (!hand && (f.0 - due).abs() <= FACE * 0.5))
                    .min_by(|a, b| score(a).total_cmp(&score(b)));
                match near {
                    Some(f) => {
                        pins.push((f.0, m, (f.0 - due).abs() * trust));
                        // The wall keeps its thickness where the room does not.
                        if let Some(gap) = thickness(segs, !upright, f.0, m_per_px).filter(|_| hand) {
                            let thick = (gap * own / grid as f64).round() * grid as f64;
                            pins.push((f.0 + gap, m + thick, 3.0 + (f.0 - due).abs() * trust));
                        }
                    }
                    None if i == 0 || i + 1 == ticks.len() => pins.push((px, m, (px - due).abs() + 2.0)),
                    None => {}
                }
            }
            for (i, p) in run.parts.iter().enumerate() {
                let Some(dim) = p.dim else { continue };
                settled.push((dim, d.at[i + 1] - d.at[i], d.at[i] as f64 + off, d.at[i + 1] as f64 + off));
            }
        }
        pins.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.total_cmp(&b.2)));
        pins.dedup_by(|b, a| (a.0 - b.0).abs() <= 1.2 && (a.1 - b.1).abs() < 1.0);
        // Two that would turn the drawing over, or stretch it: the worse goes.
        while let Some(i) = (1..pins.len()).find(|&i| {
            let (px, to) = (pins[i].0 - pins[i - 1].0, (pins[i].1 - pins[i - 1].1) / own);
            px < 1.0 || to < px * 0.35 || (to - px).abs() > if hand { TICK * 2.5 + px * 0.045 } else { TICK + px * SCALES }
        }) {
            pins.remove(if pins[i].2 > pins[i - 1].2 { i } else { i - 1 });
        }
        if pins.is_empty() {
            continue;
        }
        report.faces += pins.iter().filter(|p| faces.iter().any(|f| (f.0 - p.0).abs() < 1e-6)).count();
        // The middle of the drawing stays where it is.
        let start = pins.iter().map(|p| p.0 - p.1 / scale).sum::<f64>() / pins.len() as f64;
        axes[k] = Axis { pins: pins.iter().map(|p| [p.0, start + p.1 / scale]).collect(), slope: own / scale };
        nodes[k] = known.iter().map(|t| (t.0, start + t.1 / scale)).collect();
        for s in settled.iter_mut().filter(|s| (45.0..=135.0).contains(&dims[s.0].orientation_deg) == upright) {
            (s.2, s.3) = (start + s.2 / scale, start + s.3 / scale);
        }
        report.fixed[k] = nodes[k].iter().map(|n| n.1).collect();
    }
    let to = |p: [f64; 2]| [axes[0].map(p[0]), axes[1].map(p[1])];
    for s in segs.iter_mut() {
        [s.x1, s.y1] = to([s.x1, s.y1]);
        [s.x2, s.y2] = to([s.x2, s.y2]);
        s.length_px = (s.x2 - s.x1).hypot(s.y2 - s.y1);
        if s.length_px > 1e-6 {
            s.angle_deg = normalize_angle_deg(s.x2 - s.x1, s.y2 - s.y1);
        }
    }
    for c in circles.iter_mut() {
        [c.cx, c.cy] = to([c.cx, c.cy]);
    }
    for t in texts.iter_mut() {
        [t.cx, t.cy] = to([t.cx, t.cy]);
        t.bbox.iter_mut().for_each(|p| *p = to(*p));
    }
    for h in hatches.iter_mut() {
        h.rings.iter_mut().flatten().for_each(|p| *p = to(*p));
        h.lines.iter_mut().for_each(|l| l.base = to(l.base));
    }
    let write = |d: &mut DimensionConstraint, v: i64| {
        d.value_meters = v as f64 / 1000.0;
        d.raw_value = d.value_meters;
        d.unit = ResolvedUnit::Meters;
        d.unit_explicit = true;
        d.raw_text = format!("{:.2}", d.value_meters);
    };
    for (i, d) in dims.iter_mut().enumerate() {
        let k = usize::from((45.0..=135.0).contains(&d.orientation_deg));
        [d.cx, d.cy] = to([d.cx, d.cy]);
        d.bbox.iter_mut().for_each(|p| *p = to(*p));
        d.chain_pos_px = d.chain_pos_px.map(|v| axes[1 - k].map(v));
        let Some((p, q)) = d.p1.zip(d.p2) else { continue };
        let (mut p1, mut p2) = (to(p), to(q));
        if let Some((_, v, a, b)) = settled.iter().find(|s| s.0 == i) {
            let low = p[k] <= q[k];
            (p1[k], p2[k]) = if low { (*a, *b) } else { (*b, *a) };
            if d.raw_text == MEASURED || mm(d.value_meters) != *v {
                report.filled += 1;
                write(d, *v);
            }
        } else if d.enabled && d.is_chain_dim {
            // An overall dimension between ticks that are known.
            let at = |v: f64| nodes[k].iter().filter(|n| (n.0 - v).abs() <= SAME).min_by(|a, b| (a.0 - v).abs().total_cmp(&(b.0 - v).abs()));
            if let Some((a, b)) = at(p[k]).zip(at(q[k])).filter(|(a, b)| (a.1 - b.1).abs() > 1.0) {
                (p1[k], p2[k]) = (a.1, b.1);
                let v = ((a.1 - b.1).abs() * scale).round() as i64;
                if d.raw_text == MEASURED {
                    report.filled += 1;
                    write(d, v);
                } else if (mm(d.value_meters) - v).abs() > 15 {
                    report.wrong += 1;
                    write(d, v);
                    d.raw_text = MEASURED.to_string();
                }
            }
        }
        (d.p1, d.p2) = (Some(p1), Some(p2));
    }
    Some(report)
}

/// Number of the opening a line belongs to, from its name.
pub fn opening_of(id: &str) -> Option<usize> {
    let rest = id.strip_prefix("apertura_").or_else(|| id.strip_prefix("anta_"))?;
    rest.split('_').next()?.parse().ok()
}

/// Doors and windows as wide as they are made: by five centimetres, when the
/// sheet goes by five. A side held by a wall, or measured, does not move.
pub fn round_openings(segs: &mut [VectorSegment], report: &Report) -> usize {
    if !report.fives {
        return 0;
    }
    let mut groups: Vec<usize> = segs.iter().filter(|s| s.enabled && s.id.starts_with("apertura_")).filter_map(|s| opening_of(&s.id)).collect();
    groups.sort_unstable();
    groups.dedup();
    let mut changed = 0;
    for g in groups {
        let name = format!("apertura_{g}_");
        let mine: Vec<&VectorSegment> = segs.iter().filter(|s| s.enabled && s.id.starts_with(&name)).collect();
        let up = angle_diff_deg(mine[0].angle_deg, 90.0) <= 2.0;
        // Along the wall, across it.
        let tr = |x: f64, y: f64| if up { (y, x) } else { (x, y) };
        let (mut lo, mut hi, mut p, mut q) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for s in &mine {
            for (t, r) in [tr(s.x1, s.y1), tr(s.x2, s.y2)] {
                (lo, hi, p, q) = (lo.min(t), hi.max(t), p.min(r), q.max(r));
            }
        }
        let wide = (hi - lo) * report.m_per_px;
        let want = (wide / 0.05).round() * 0.05;
        if want < 0.5 || (want - wide).abs() < 1e-6 {
            continue;
        }
        let stuck = |e: f64| {
            report.fixed[usize::from(up)].iter().any(|f| (f - e).abs() <= 0.3)
                || segs.iter().any(|s| {
                    s.enabled && s.layer == "MURI" && angle_diff_deg(s.angle_deg, if up { 0.0 } else { 90.0 }) <= 2.0 && {
                        let ((t0, r0), (t1, r1)) = (tr(s.x1, s.y1), tr(s.x2, s.y2));
                        ((t0 + t1) * 0.5 - e).abs() <= 1.0 && r0.min(r1) <= q + 1.0 && r0.max(r1) >= p - 1.0 && (r1 - r0).abs() > q - p + 4.0
                    }
                })
        };
        let extra = (want - wide) / report.m_per_px;
        let (a, b) = match (stuck(lo), stuck(hi)) {
            (true, true) => continue,
            (true, false) => (lo, hi + extra),
            (false, true) => (lo - extra, hi),
            (false, false) => (lo - extra * 0.5, hi + extra * 0.5),
        };
        let leaf = format!("anta_{g}_");
        let times = (b - a) / (hi - lo);
        for s in segs.iter_mut().filter(|s| s.enabled) {
            let part_of = s.id.starts_with(&leaf);
            if !part_of && !s.id.starts_with(&name) && s.layer != "MURI" {
                continue;
            }
            let ends = [tr(s.x1, s.y1), tr(s.x2, s.y2)];
            let near = ends.iter().all(|e| e.1 >= p - 1.5 && e.1 <= q + 1.5);
            if !part_of && !near {
                continue;
            }
            let new = ends.map(|(t, r)| {
                if part_of {
                    let face = if r > (p + q) * 0.5 { q } else { p };
                    (a + (t - lo) * times, face + (r - face) * times)
                } else if (t - lo).abs() <= 1.0 {
                    (a, r)
                } else if (t - hi).abs() <= 1.0 {
                    (b, r)
                } else {
                    (t, r)
                }
            });
            let [e0, e1] = new.map(|(t, r)| if up { [r, t] } else { [t, r] });
            ([s.x1, s.y1], [s.x2, s.y2]) = (e0, e1);
            s.length_px = (s.x2 - s.x1).hypot(s.y2 - s.y1);
        }
        changed += 1;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dim(upright: bool, a: f64, b: f64, pos: f64, value: Option<f64>) -> DimensionConstraint {
        let at = |t: f64| if upright { [pos, t] } else { [t, pos] };
        let c = at((a + b) * 0.5);
        let v = value.unwrap_or((b - a) * 0.0193);
        DimensionConstraint {
            id: format!("d_{a}_{pos}"),
            text_id: Some(String::new()),
            raw_text: value.map_or(MEASURED.to_string(), |v| format!("{v:.2}")),
            raw_value: v,
            unit: ResolvedUnit::Meters,
            unit_explicit: true,
            value_meters: v,
            cx: c[0],
            cy: c[1],
            bbox: [c; 4],
            orientation_deg: if upright { 90.0 } else { 0.0 },
            segment_id: None,
            p1: Some(at(a)),
            p2: Some(at(b)),
            is_chain_dim: true,
            wall1_id: None,
            wall2_id: None,
            chain_pos_px: Some(pos),
            enabled: true,
            confidence: 0.8,
            inferred_scale_m_per_px: None,
            is_outlier: false,
            is_diameter: false,
            is_radius: false,
        }
    }

    fn seg(id: &str, layer: &str, x1: f64, y1: f64, x2: f64, y2: f64) -> VectorSegment {
        VectorSegment {
            id: id.into(),
            x1,
            y1,
            x2,
            y2,
            length_px: (x2 - x1).hypot(y2 - y1),
            angle_deg: normalize_angle_deg(x2 - x1, y2 - y1),
            layer: layer.into(),
            source: "weight".into(),
            enabled: true,
        }
    }

    /// The top of a real sheet: the thicknesses of the walls were not read,
    /// one number is off by one, and the ticks are blots.
    fn top() -> Vec<DimensionConstraint> {
        let mut d: Vec<DimensionConstraint> = [
            (666.0, 677.0, None),
            (682.0, 830.5, Some(2.95)),
            (833.75, 841.75, None),
            (841.75, 974.25, Some(2.65)),
            (981.25, 994.75, None),
            (994.75, 1098.75, Some(2.01)),
            (1098.75, 1107.75, None),
            (1107.75, 1295.25, Some(3.6)),
            (1295.25, 1312.25, None),
        ]
        .into_iter()
        .map(|(a, b, v)| dim(false, a, b, 386.5, v))
        .collect();
        for (at, v) in [(672.0, 0.3), (838.0, 0.1), (988.0, 0.3), (1103.0, 0.1), (1304.0, 0.3)] {
            let mut h = dim(false, at - 5.0, at + 5.0, 378.0, Some(v));
            h.enabled = false;
            d.push(h);
        }
        d
    }

    fn run(d: &mut Vec<DimensionConstraint>, s: &mut Vec<VectorSegment>) -> Option<Report> {
        settle(s, &mut [], d, &mut [], &mut [], 0.0193)
    }

    #[test]
    fn a_chain_that_adds_up_fills_its_gaps_and_puts_the_walls() {
        let mut d = top();
        d.push(dim(false, 666.5, 1314.5, 1218.0, Some(12.3)));
        let mut s: Vec<VectorSegment> =
            [667.0, 683.0, 832.0, 841.0, 980.0, 1296.0, 1312.0].iter().map(|x| seg("m", "MURI", *x, 500.0, *x, 900.0)).collect();
        let r = run(&mut d, &mut s).unwrap();
        let values: Vec<i64> = d[..9].iter().map(|d| mm(d.value_meters)).collect();
        assert_eq!(values, [300, 2950, 100, 2650, 300, 2000, 100, 3600, 300]);
        let from = |i: usize| ((s[i].x1 - s[0].x1) * r.m_per_px * 1000.0).round();
        assert_eq!((1..7).map(from).collect::<Vec<_>>(), [300.0, 3250.0, 3350.0, 6000.0, 12000.0, 12300.0]);
        assert!(d.iter().filter(|d| d.enabled).all(|d| {
            let (p, q) = (d.p1.unwrap(), d.p2.unwrap());
            ((q[0] - p[0]) * r.m_per_px - d.value_meters).abs() < 1e-6
        }));
    }

    #[test]
    fn a_misread_number_moves_nothing() {
        // 295 read as 235: the sum is not the one written on the other line.
        let mut d = top();
        d[1].value_meters = 2.35;
        d[1].raw_text = "2.35".into();
        d.push(dim(false, 666.5, 1314.5, 1218.0, Some(12.3)));
        let mut s = vec![seg("m", "MURI", 832.0, 500.0, 832.0, 900.0)];
        assert!(run(&mut d, &mut s).is_none());
        assert_eq!(s[0].x1, 832.0);
        // Nor does a chain with nothing to be checked against.
        assert!(run(&mut top(), &mut s).is_none());
    }

    #[test]
    fn the_other_side_is_checked_against_the_scale_found() {
        let mut d = top();
        d.push(dim(false, 666.5, 1314.5, 1218.0, Some(12.3)));
        // 30 330 10 100 10 390 30, and an overall 900 read as 940.
        let n = d.len();
        for (a, b, v) in [
            (494.0, 508.75, None),
            (512.0, 684.0, Some(3.3)),
            (684.0, 692.0, None),
            (692.0, 743.0, Some(1.0)),
            (743.0, 749.0, Some(0.1)),
            (749.0, 954.0, Some(3.9)),
            (954.0, 969.0, None),
        ] {
            d.push(dim(true, a, b, 505.5, v));
        }
        d.push(dim(true, 494.5, 970.0, 1521.0, Some(9.4)));
        let r = run(&mut d, &mut Vec::new()).unwrap();
        assert_eq!((r.chains, r.wrong), (2, 1));
        assert_eq!(d[n..n + 7].iter().map(|d| mm(d.value_meters)).sum::<i64>(), 9000);
        assert_eq!((mm(d[n + 7].value_meters), d[n + 7].raw_text.as_str()), (9000, MEASURED));
    }

    /// A real sheet by hand: every chain has a scale of its own.
    #[test]
    fn by_hand_all_the_dimensions_reach_their_walls() {
        let rows = [
            (false, 2283.0, vec![(234.0, 356.0, 1.2), (356.0, 938.0, 6.0), (938.0, 1613.0, 7.1)]),
            (true, 106.0, vec![(733.0, 917.0, 2.0), (917.0, 1547.0, 6.6), (1548.0, 2134.0, 6.25)]),
            (true, 1848.0, vec![(732.0, 1114.0, 3.9), (1122.0, 1636.0, 5.45)]),
            (true, 348.0, vec![(275.0, 730.0, 4.8)]),
        ];
        let sheet = |first: f64| -> Vec<DimensionConstraint> {
            let mut d: Vec<_> = rows.iter().flat_map(|(up, pos, r)| r.iter().map(|(a, b, v)| dim(*up, *a, *b, *pos, Some(*v)))).collect();
            d[0].value_meters = first;
            d
        };
        let walls = || -> Vec<VectorSegment> {
            [240.0, 357.0, 938.0, 966.0, 1605.0].iter().map(|x| seg("m", "MURI", *x, 500.0, *x, 900.0)).collect()
        };
        let (mut d, mut s) = (sheet(1.2), walls());
        let r = settle(&mut s, &mut [], &mut d, &mut [], &mut [], 0.01057).unwrap();
        for d in &d {
            let (p, q) = (d.p1.unwrap(), d.p2.unwrap());
            assert!(((q[0] - p[0]).hypot(q[1] - p[1]) * r.m_per_px - d.value_meters).abs() < 1e-6, "{}", d.raw_text);
        }
        let from = |i: usize| ((s[i].x1 - s[0].x1) * r.m_per_px * 1000.0).round();
        // The wall at 7.2 is still thirty thick.
        assert_eq!([1, 2, 3, 4].map(from), [1200.0, 7200.0, 7500.0, 14300.0]);
        assert!((s[1].x1 - d[0].p2.unwrap()[0]).abs() < 1e-6);
        // One number that is not round: they are not to be trusted so far.
        let mut s = walls();
        assert!(settle(&mut s, &mut [], &mut sheet(1.23), &mut [], &mut [], 0.01057).is_none());
        assert_eq!(s[0].x1, 240.0);
    }

    #[test]
    fn openings_take_a_round_width_and_the_wall_follows() {
        // 0.01 m per pixel: a door 78 wide, held on the left by a wall.
        let mut s = vec![
            seg("apertura_3_0", "PORTE", 100.0, 200.0, 178.0, 200.0),
            seg("apertura_3_1", "PORTE", 100.0, 210.0, 178.0, 210.0),
            seg("a", "MURI", 178.0, 200.0, 178.0, 210.0),
            seg("b", "MURI", 178.0, 200.0, 300.0, 200.0),
            seg("c", "MURI", 100.0, 100.0, 100.0, 300.0),
            seg("anta_3_0_0", "PORTE", 100.0, 200.0, 100.0, 122.0),
        ];
        let r = Report { m_per_px: 0.01, fives: true, ..Report::default() };
        assert_eq!(round_openings(&mut s, &r), 1);
        assert_eq!((s[0].x1, s[0].x2.round(), s[2].x1.round(), s[3].x1.round()), (100.0, 180.0, 180.0, 180.0));
        assert_eq!((s[5].y2.round(), s[4].x1), (120.0, 100.0));
    }
}
