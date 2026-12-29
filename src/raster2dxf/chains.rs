// SPDX-License-Identifier: GPL-3.0-only
//! The scale of the drawing from its written dimensions.
//!
//! Each number is measured on the ink, between the ticks of the line it is
//! written on. Only numbers that agree with each other count: a misread one
//! gives a scale of its own and is left out.

use crate::raster2dxf::preprocess::GrayImage;
use crate::raster2dxf::{angle_diff_deg, sheet, DimensionConstraint, VectorSegment};

/// Text of a dimension measured because its number could not be read.
pub const MEASURED: &str = "~";

/// Confidence of a number that is the sum of others: it cannot confirm them.
pub const DERIVED: f64 = 0.5;

/// Numbers that must agree before the scale is trusted.
const MIN_AGREEING: usize = 3;
/// Shorter spans confirm a scale but do not decide it: a pixel weighs too much.
const LONG_SPAN_PX: f64 = 40.0;
/// Hand drawings are off by this much from one dimension to the next.
const TOLERANCE: f64 = 0.05;
/// Sheets drawn by a plotter are true but for the scan.
const TOLERANCE_PRINTED: f64 = 0.02;

/// A number measured between two ticks.
#[derive(Debug, Clone)]
pub struct Reading {
    /// Index in the list of dimensions.
    pub dim: usize,
    pub p1: [f64; 2],
    pub p2: [f64; 2],
}

/// Level or upright line that carries agreeing numbers.
#[derive(Debug, Clone)]
pub struct ChainLine {
    pub upright: bool,
    pub pos: f64,
    pub lo: f64,
    pub hi: f64,
    pub numbers: usize,
}

#[derive(Debug, Clone)]
pub struct Chains {
    pub m_per_px: f64,
    pub readings: Vec<Reading>,
    pub lines: Vec<ChainLine>,
    /// How ticks were told from the writing, for the second reading.
    pub strict: bool,
    /// The numbers go by five centimetres: one that does not was misread.
    pub fives: bool,
}

/// The ink seen along a direction: `t` runs along the text, `r` across it.
pub(super) struct View<'a> {
    pub(super) ink: &'a GrayImage,
    pub(super) upright: bool,
    /// Numbers written on the line: only strokes long on both sides are ticks.
    pub(super) strict: bool,
}

impl View<'_> {
    pub(super) fn at(&self, t: f64, r: f64) -> bool {
        let (x, y) = if self.upright { (r, t) } else { (t, r) };
        let (x, y) = (x.round(), y.round());
        x >= 0.0
            && y >= 0.0
            && (x as usize) < self.ink.w
            && (y as usize) < self.ink.h
            && self.ink.get(x as usize, y as usize) != 0
    }

    fn near(&self, t: f64, r: f64) -> bool {
        self.at(t, r) || self.at(t, r - 1.0) || self.at(t, r + 1.0)
    }

    /// All the ticks of the line that passes at `t0`, in order: `[t, r]`.
    pub(super) fn ticks(&self, t0: f64, r0: f64, hole: usize) -> Vec<[f64; 2]> {
        let (mut all, _) = self.walk(t0 + 1.0, r0, -1.0, hole);
        all.extend(self.walk(t0, r0, 1.0, hole).0);
        all.sort_by(|a, b| a[0].total_cmp(&b[0]));
        all
    }

    pub(super) fn point(&self, t: f64, r: f64) -> [f64; 2] {
        if self.upright { [r, t] } else { [t, r] }
    }

    /// How far a stroke goes on both sides of the line, up to `reach`: a rough
    /// line or the foot of a figure hardly leaves it.
    pub(super) fn strength(&self, t: f64, r: f64, reach: usize) -> usize {
        let side = |way: f64| {
            (-2..=2)
                .flat_map(|o| [0.0, 0.5, 1.0, -0.5, -1.0].map(|slant| (o as f64, slant)))
                .map(|(o, slant)| (2..=reach).filter(|&d| self.at(t + o + slant * way * d as f64, r - way * d as f64)).count())
                .max()
                .unwrap_or(0)
        };
        side(1.0).min(side(-1.0))
    }

    /// A stroke that crosses the line, straight or slanted.
    fn tick(&self, t: f64, r: f64) -> bool {
        // Above it can lean and below stand upright, or the other way round.
        let reach = if self.strict { 6 } else { 5 };
        let ink = |side: f64| {
            [0.0, 0.5, 1.0, -0.5, -1.0]
                .iter()
                .map(|slant| (2..=reach).filter(|&d| self.at(t + slant * side * d as f64, r - side * d as f64)).count())
                .max()
                .unwrap_or(0)
        };
        let (a, b) = (ink(1.0), ink(-1.0));
        if self.strict {
            return a.min(b) >= 4 && a + b >= 9;
        }
        a.min(b) >= 2 && a + b >= 5
    }

    /// The line a text is written on, as its position across.
    fn line_of(&self, t: f64, r: f64, half_h: f64) -> Option<f64> {
        let reach = (half_h * 3.2).max(14.0) as i32;
        let mut best: Option<(f64, f64)> = None;
        for off in -reach..=reach {
            let row = r + off as f64;
            // Inside the height of the text its own strokes do not count.
            let skip = if (off as f64).abs() <= half_h + 1.0 { half_h * 2.5 } else { 0.0 };
            let (mut seen, mut all) = (0.0, 0.0);
            for d in -60i32..=60 {
                if (d as f64).abs() < skip {
                    continue;
                }
                all += 1.0;
                if self.near(t + d as f64, row) {
                    seen += 1.0;
                }
            }
            let exact = (-60i32..=60).filter(|&d| self.at(t + d as f64, row)).count() as f64 / 121.0;
            let cover = seen / f64::max(all, 1.0);
            if cover < 0.6 {
                continue;
            }
            let score = cover + exact * 0.5 - (off as f64).abs() / reach as f64 * 0.3;
            if best.is_none_or(|b| score > b.1) {
                best = Some((row, score));
            }
        }
        best.map(|b| b.0)
    }

    /// Ticks met going along the line from `t0`, and where the line ends.
    fn walk(&self, t0: f64, r0: f64, dir: f64, hole: usize) -> (Vec<[f64; 2]>, f64) {
        let (mut r, mut blank, mut end) = (r0, 0, t0);
        let mut found: Vec<[f64; 2]> = Vec::new();
        let mut run: Vec<f64> = Vec::new();
        for k in 0..4000 {
            let t = t0 + dir * k as f64;
            // Follow a line that is not quite level.
            match [0.0, 1.0, -1.0, 2.0, -2.0].iter().find(|o| self.at(t, r + **o)) {
                Some(o) => {
                    r += o * 0.1;
                    blank = 0;
                    end = t;
                }
                None => blank += 1,
            }
            if self.tick(t, r) {
                run.push(t);
            } else if !run.is_empty() {
                // Two close ones, on the faces of a thin wall, run together.
                match run.len() {
                    0..=10 => found.push([(run[0] + run[run.len() - 1]) * 0.5, r]),
                    11..=24 => found.extend([[run[3], r], [run[run.len() - 4], r]]),
                    _ => {}
                }
                run.clear();
            }
            if blank > hole {
                break;
            }
        }
        (found, end)
    }
}

/// One way to measure a number: between ticks `a` and `b`.
struct Span {
    dim: usize,
    a: [f64; 2],
    b: [f64; 2],
    upright: bool,
    len: f64,
    scale: f64,
    weight: f64,
}

fn spans(ink: &GrayImage, dims: &[DimensionConstraint], strict: bool) -> (Vec<Span>, Vec<Option<ChainLine>>) {
    let mut out = Vec::new();
    let mut lines = Vec::with_capacity(dims.len());
    for (i, d) in dims.iter().enumerate() {
        lines.push(None);
        if !d.enabled || d.value_meters <= 0.0 || d.is_diameter || d.is_radius {
            continue;
        }
        let upright = (45.0..=135.0).contains(&d.orientation_deg);
        let view = View { ink, upright, strict };
        let (t, r) = if upright { (d.cy, d.cx) } else { (d.cx, d.cy) };
        let across = |p: &[f64; 2]| if upright { p[0] } else { p[1] };
        let hi = d.bbox.iter().map(across).fold(f64::MIN, f64::max);
        let lo = d.bbox.iter().map(across).fold(f64::MAX, f64::min);
        let half_h = ((hi - lo) * 0.5).clamp(4.0, 30.0);
        let Some(row) = view.line_of(t, r, half_h) else { continue };
        let hole = (half_h * 5.0).max(25.0) as usize;
        let (before, start) = view.walk(t + half_h, row, -1.0, hole);
        let (after, end) = view.walk(t - half_h, row, 1.0, hole);
        lines[i] = Some(ChainLine { upright, pos: row, lo: start, hi: end, numbers: 1 });
        for (ia, a) in before.iter().take(4).enumerate() {
            for (ib, b) in after.iter().take(4).enumerate() {
                let len = b[0] - a[0];
                // A number is written halfway along its span.
                if len < 6.0 || ((a[0] + b[0]) * 0.5 - t).abs() > (len * 0.12).max(half_h * 2.0) {
                    continue;
                }
                out.push(Span {
                    dim: i,
                    a: *a,
                    b: *b,
                    upright,
                    len,
                    scale: d.value_meters / len,
                    weight: 1.0 / (1.0 + 0.6 * (ia + ib) as f64),
                });
            }
        }
    }
    (out, lines)
}

fn agrees(s: &Span, m_per_px: f64, strict: bool) -> bool {
    let tolerance = if strict { TOLERANCE_PRINTED } else { TOLERANCE };
    (s.scale / m_per_px - 1.0).abs() <= tolerance + 1.5 / s.len
}

/// For each number the span that fits `m_per_px`, if there is one.
fn fitting(all: &[Span], m_per_px: f64, strict: bool) -> Vec<&Span> {
    let mut best: Vec<&Span> = Vec::new();
    for s in all.iter().filter(|s| agrees(s, m_per_px, strict)) {
        match best.last_mut() {
            Some(b) if b.dim == s.dim => {
                if s.weight > b.weight {
                    *b = s;
                }
            }
            _ => best.push(s),
        }
    }
    best
}

/// Measure the numbers on the ink and find the scale most of them agree on.
/// `None` when too few agree.
pub fn read(ink: &GrayImage, dims: &[DimensionConstraint], strict: bool) -> Option<Chains> {
    let (all, lines) = spans(ink, dims, strict);
    let mut winner: Option<(f64, f64)> = None;
    for s in all.iter().filter(|s| s.len >= LONG_SPAN_PX) {
        let fit = fitting(&all, s.scale, strict);
        if fit.iter().filter(|f| f.len >= LONG_SPAN_PX).count() < MIN_AGREEING {
            continue;
        }
        let score: f64 = fit.iter().map(|f| f.weight * (f.len / LONG_SPAN_PX).min(4.0)).sum();
        if winner.is_none_or(|w| score > w.1) {
            winner = Some((s.scale, score));
        }
    }
    let mut m_per_px = winner?.0;
    for _ in 0..3 {
        let (mut num, mut den) = (0.0, 0.0);
        for f in fitting(&all, m_per_px, strict).iter().filter(|f| f.len >= LONG_SPAN_PX) {
            // Least squares: the long ones, drawn more precisely, weigh more.
            num += dims[f.dim].value_meters * f.len;
            den += f.len * f.len;
        }
        if den > 0.0 {
            m_per_px = num / den;
        }
    }

    let mut readings = Vec::new();
    let fit = fitting(&all, m_per_px, strict);
    for f in &fit {
        let view = View { ink, upright: f.upright, strict };
        // Level or upright, like the line: no slant from the ticks.
        let r = (f.a[1] + f.b[1]) * 0.5;
        readings.push(Reading { dim: f.dim, p1: view.point(f.a[0], r), p2: view.point(f.b[0], r) });
    }
    // Misread numbers too are written on dimension lines.
    let mut kept: Vec<ChainLine> = Vec::new();
    let mut sure: Vec<bool> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(line) = line else { continue };
        if !all.iter().any(|s| s.dim == i) {
            continue;
        }
        let agreeing = fit.iter().any(|f| f.dim == i);
        match kept.iter_mut().zip(&mut sure).find(|(k, _)| {
            k.upright == line.upright && (k.pos - line.pos).abs() <= 4.0 && k.lo <= line.hi && line.lo <= k.hi
        }) {
            Some((k, s)) => {
                *s |= agreeing;
                k.lo = k.lo.min(line.lo);
                k.hi = k.hi.max(line.hi);
                k.numbers += 1;
            }
            None => {
                kept.push(line.clone());
                sure.push(agreeing);
            }
        }
    }
    let round = readings.iter().filter(|r| by_five(dims[r.dim].value_meters)).count();
    let fives = strict && readings.len() >= 5 && round * 10 >= readings.len() * 8;
    if fives {
        readings.retain(|r| by_five(dims[r.dim].value_meters));
    }
    let lines = kept.into_iter().zip(sure).filter(|(k, s)| *s || k.numbers >= 2).map(|(k, _)| k).collect();
    Some(Chains { m_per_px, readings, lines, strict, fives })
}

/// Whether a length is a whole number of times five centimetres.
pub(super) fn by_five(metres: f64) -> bool {
    let n = metres * 20.0;
    (n - n.round()).abs() < 0.02
}

/// Lines that are the face of a wall, not of a dimension: another thick line
/// runs beside them.
pub fn drop_walls(lines: &mut Vec<ChainLine>, segs: &[VectorSegment]) {
    let walls: Vec<&VectorSegment> = segs.iter().filter(|s| s.enabled && s.layer == "MURI" && s.source == "weight").collect();
    lines.retain(|l| {
        let paired: f64 = walls
            .iter()
            .filter(|s| along(s, l.upright))
            .map(|s| (extent(s, l.upright), s))
            .filter(|(e, _)| (e[2] - l.pos).abs() <= 6.0)
            .filter(|(e, _)| {
                walls.iter().filter(|o| along(o, l.upright)).any(|o| {
                    let f = extent(o, l.upright);
                    (5.0..=32.0).contains(&(f[2] - e[2]).abs()) && f[1].min(e[1]) - f[0].max(e[0]) >= (e[1] - e[0]) * 0.6
                })
            })
            .map(|(e, _)| (e[1].min(l.hi) - e[0].max(l.lo)).max(0.0))
            .sum();
        paired < 60.0
    });
}

/// Extent of a segment along and across a direction: `[t0, t1, r0, r1]`.
fn extent(s: &VectorSegment, upright: bool) -> [f64; 4] {
    let (x0, x1, y0, y1) = (s.x1.min(s.x2), s.x1.max(s.x2), s.y1.min(s.y2), s.y1.max(s.y2));
    if upright { [y0, y1, x0, x1] } else { [x0, x1, y0, y1] }
}

fn along(s: &VectorSegment, upright: bool) -> bool {
    angle_diff_deg(s.angle_deg, if upright { 90.0 } else { 0.0 }) <= 4.0
}

/// Move dimension lines with their ticks, what is written outside them and
/// folds of the paper to the layer of the title block. Returns how many.
pub fn set_aside(segs: &mut [VectorSegment], lines: &[ChainLine], w: usize, h: usize) -> (usize, Vec<(bool, f64)>) {
    let live = |s: &VectorSegment| s.enabled && s.layer != sheet::LAYER;
    let mut out = vec![false; segs.len()];
    let total: f64 = segs.iter().filter(|s| live(s)).map(|s| s.length_px).sum();
    for l in lines {
        let page = if l.upright { h } else { w } as f64;
        // Outside: the side of the line with next to nothing on it.
        let beyond = |s: &VectorSegment, side: f64| {
            let e = extent(s, l.upright);
            ((e[2] + e[3]) * 0.5 - l.pos) * side > 5.0
        };
        let side = [1.0, -1.0].into_iter().find(|&side| {
            let there: f64 = segs.iter().filter(|s| live(s) && beyond(s, side)).map(|s| s.length_px).sum();
            l.hi - l.lo >= page * 0.35 && there <= total * 0.15
        });
        for (s, gone) in segs.iter().zip(&mut out) {
            let e = extent(s, l.upright);
            let within = e[1] >= l.lo - 10.0 && e[0] <= l.hi + 10.0;
            let on_line = along(s, l.upright) && (e[2] - l.pos).abs() <= 5.0 && (e[3] - l.pos).abs() <= 5.0;
            let crosses = !along(s, l.upright) && e[2] <= l.pos + 3.0 && e[3] >= l.pos - 3.0;
            let longest = if side.is_some() { 120.0 } else { 30.0 };
            if (within && (on_line || (crosses && s.length_px <= longest))) || side.is_some_and(|x| beyond(s, x)) {
                *gone = true;
            }
        }
    }
    let mut folds = Vec::new();
    for upright in [true, false] {
        folds.extend(fold(segs, &mut out, upright, w, h).into_iter().map(|pos| (upright, pos)));
    }
    let mut count = 0;
    for (s, gone) in segs.iter_mut().zip(out) {
        if gone && s.enabled && s.layer != sheet::LAYER {
            s.layer = sheet::LAYER.to_string();
            count += 1;
        }
    }
    (count, folds)
}

/// Drop the strokes of the dimension lines that the drawing has anew: the line
/// itself, its ticks and what was left of its numbers.
pub fn rub_out(segs: &mut Vec<VectorSegment>, lines: &[ChainLine], dims: &[DimensionConstraint]) -> usize {
    let old = segs.len();
    // Also those found later, further out.
    let mut all = lines.to_vec();
    for d in dims.iter().filter(|d| d.enabled && !d.is_outlier && d.is_chain_dim) {
        let Some((p, q)) = d.p1.zip(d.p2) else { continue };
        let upright = (45.0..=135.0).contains(&d.orientation_deg);
        let k = usize::from(upright);
        if !all.iter().any(|l| l.upright == upright && (l.pos - p[1 - k]).abs() <= 6.0) {
            all.push(ChainLine { upright, pos: p[1 - k], lo: p[k].min(q[k]), hi: p[k].max(q[k]), numbers: 0 });
        }
    }
    for l in &all {
        let on: Vec<[f64; 2]> = dims
            .iter()
            .filter(|d| d.enabled && !d.is_outlier)
            .filter_map(|d| d.p1.zip(d.p2))
            .map(|(a, b)| if l.upright { [a[1], a[0], b[1], b[0]] } else { [a[0], a[1], b[0], b[1]] })
            .filter(|e| (e[1] - l.pos).abs() <= 6.0 && (e[3] - l.pos).abs() <= 6.0)
            .map(|e| [e[0].min(e[2]), e[0].max(e[2])])
            .collect();
        if on.is_empty() {
            continue;
        }
        let (lo, hi) = (on.iter().map(|e| e[0]).fold(l.lo, f64::min) - 14.0, on.iter().map(|e| e[1]).fold(l.hi, f64::max) + 14.0);
        segs.retain(|s| {
            if !s.enabled || !(s.layer == sheet::LAYER || s.layer == "QUOTE_DISEGNATE") || s.source == "hatch" {
                return true;
            }
            let e = extent(s, l.upright);
            if e[0] < lo || e[1] > hi {
                return true;
            }
            let (a, b) = (e[2] - l.pos, e[3] - l.pos);
            let line = a.abs() <= 6.0 && b.abs() <= 6.0;
            let scrap = s.length_px <= 45.0 && a >= -42.0 && b <= 42.0;
            !(line || scrap)
        });
    }
    old - segs.len()
}

/// Mean thickness of a line on the ink, in pixels.
fn thickness(ink: &GrayImage, s: &VectorSegment) -> f64 {
    let n = (s.length_px as usize / 2).max(1);
    let (ux, uy) = ((s.x2 - s.x1) / s.length_px, (s.y2 - s.y1) / s.length_px);
    let view = View { ink, upright: false, strict: false };
    let mut all: Vec<f64> = Vec::new();
    for k in 0..=n {
        let f = k as f64 / n as f64;
        let (x, y) = (s.x1 + (s.x2 - s.x1) * f, s.y1 + (s.y2 - s.y1) * f);
        let on = |d: f64| view.at(x - uy * d, y + ux * d);
        let Some(start) = [0.0, 1.0, -1.0, 2.0, -2.0].into_iter().find(|&d| on(d)) else { continue };
        let up = (1..9).take_while(|&d| on(start + d as f64)).count();
        let down = (1..9).take_while(|&d| on(start - d as f64)).count();
        all.push((up + down + 1) as f64);
    }
    // Where it crosses a wall it is not its own thickness.
    all.sort_by(f64::total_cmp);
    all.truncate((all.len() * 3).div_ceil(5));
    all.iter().sum::<f64>() / all.len().max(1) as f64
}

fn gap(p: [f64; 2], s: &VectorSegment) -> f64 {
    let (dx, dy) = (s.x2 - s.x1, s.y2 - s.y1);
    let t = (((p[0] - s.x1) * dx + (p[1] - s.y1) * dy) / (dx * dx + dy * dy).max(1e-9)).clamp(0.0, 1.0);
    (p[0] - s.x1 - t * dx).hypot(p[1] - s.y1 - t * dy)
}

/// Move thin lines that end nowhere (axes of doors, section marks, dashes)
/// to the layer of the title block. Walls are drawn thicker.
pub fn set_loose_aside(segs: &mut [VectorSegment], ink: &GrayImage) -> usize {
    let mut walls: Vec<(f64, f64)> = segs
        .iter()
        .filter(|s| s.enabled && s.layer == "MURI" && s.length_px >= 80.0)
        .map(|s| (thickness(ink, s), s.length_px))
        .collect();
    walls.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = walls.iter().map(|w| w.1).sum::<f64>() * 0.5;
    let mut sum = 0.0;
    let Some(wall) = walls.iter().find(|w| {
        sum += w.1;
        sum >= half
    }) else {
        return 0;
    };
    let wall = wall.0;
    let loose: Vec<usize> = (0..segs.len())
        .filter(|&i| {
            let s = &segs[i];
            if !s.enabled || s.layer != "MURI" || s.length_px > 90.0 || thickness(ink, s) > wall * 0.75 {
                return false;
            }
            [[s.x1, s.y1], [s.x2, s.y2]]
                .into_iter()
                .all(|p| !segs.iter().enumerate().any(|(j, o)| j != i && o.enabled && o.layer != sheet::LAYER && gap(p, o) <= 3.5))
        })
        .collect();
    for &i in &loose {
        segs[i].layer = sheet::LAYER.to_string();
    }
    loose.len()
}

/// Join two pieces of the same wall line where the ink goes on between them.
pub fn bridge(segs: &mut Vec<VectorSegment>, ink: &GrayImage) -> usize {
    let mut joined = 0;
    for upright in [true, false] {
        let view = View { ink, upright, strict: false };
        let mut runs: Vec<(usize, [f64; 4])> = segs
            .iter()
            .enumerate()
            .filter(|(_, s)| s.enabled && s.layer == "MURI" && s.length_px >= 8.0 && angle_diff_deg(s.angle_deg, if upright { 90.0 } else { 0.0 }) <= 1.5)
            .map(|(i, s)| (i, extent(s, upright)))
            .collect();
        runs.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        let mut new = Vec::new();
        for (i, a) in &runs {
            let pos = (a[2] + a[3]) * 0.5;
            let next = runs.iter().filter(|(_, b)| ((b[2] + b[3]) * 0.5 - pos).abs() <= 1.6 && b[0] >= a[1]).min_by(|x, y| x.1[0].total_cmp(&y.1[0]));
            let Some((_, b)) = next else { continue };
            let hole = b[0] - a[1];
            if !(1.5..=70.0).contains(&hole) {
                continue;
            }
            let end = (b[2] + b[3]) * 0.5;
            let steps = hole.ceil() as usize;
            let inked = (0..=steps)
                .filter(|&k| {
                    let f = k as f64 / steps as f64;
                    view.near(a[1] + hole * f, pos + (end - pos) * f)
                })
                .count();
            if inked as f64 >= (steps + 1) as f64 * 0.85 {
                let (p, q) = (view.point(a[1], pos), view.point(b[0], end));
                let mut s = segs[*i].clone();
                (s.x1, s.y1, s.x2, s.y2) = (p[0], p[1], q[0], q[1]);
                s.id = format!("ponte_{}_{joined}", s.id);
                s.length_px = (q[0] - p[0]).hypot(q[1] - p[1]);
                s.angle_deg = crate::raster2dxf::normalize_angle_deg(q[0] - p[0], q[1] - p[1]);
                new.push(s);
                joined += 1;
            }
        }
        segs.extend(new);
    }
    joined
}

/// A fold: a broken line from the edge of the paper across most of it.
fn fold(segs: &[VectorSegment], out: &mut [bool], upright: bool, w: usize, h: usize) -> Vec<f64> {
    let mut found = Vec::new();
    let page = if upright { h } else { w } as f64;
    let parts: Vec<(usize, [f64; 4])> = segs
        .iter()
        .enumerate()
        .filter(|(_, s)| s.enabled && s.layer != sheet::LAYER && along(s, upright))
        .map(|(i, s)| (i, extent(s, upright)))
        .collect();
    for (_, seed) in parts.iter().filter(|(_, e)| e[0] <= page * 0.02 || e[1] >= page * 0.98) {
        let pos = (seed[2] + seed[3]) * 0.5;
        let run: Vec<_> = parts.iter().filter(|(_, e)| ((e[2] + e[3]) * 0.5 - pos).abs() <= 7.0).collect();
        let lo = run.iter().map(|(_, e)| e[0]).fold(f64::MAX, f64::min);
        let hi = run.iter().map(|(_, e)| e[1]).fold(f64::MIN, f64::max);
        let longest = run.iter().map(|(_, e)| e[1] - e[0]).fold(0.0, f64::max);
        if hi - lo >= page * 0.6 && longest <= page * 0.3 && run.len() >= 5 {
            for (i, _) in run {
                out[*i] = true;
            }
            found.push(pos);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster2dxf::ResolvedUnit;

    /// A level chain at y 100 with a tick at each of `ticks`.
    fn chain(ticks: &[usize]) -> GrayImage {
        let mut ink = GrayImage::new(1000, 600, 0);
        for x in ticks[0] - 10..=ticks[ticks.len() - 1] + 10 {
            ink.set(x, 100, 255);
        }
        for t in ticks {
            for d in 0..=6 {
                ink.set(t + d, 100 - d, 255);
                ink.set(t - d, 100 + d, 255);
            }
        }
        ink
    }

    fn number(value: f64, x: f64) -> DimensionConstraint {
        DimensionConstraint {
            id: format!("d{x}"),
            text_id: Some("t".into()),
            raw_text: value.to_string(),
            raw_value: value,
            unit: ResolvedUnit::Meters,
            unit_explicit: false,
            value_meters: value,
            cx: x,
            cy: 88.0,
            bbox: [[x - 15.0, 81.0], [x + 15.0, 81.0], [x + 15.0, 95.0], [x - 15.0, 95.0]],
            orientation_deg: 0.0,
            segment_id: None,
            p1: None,
            p2: None,
            is_chain_dim: false,
            wall1_id: None,
            wall2_id: None,
            chain_pos_px: None,
            enabled: true,
            confidence: 0.9,
            inferred_scale_m_per_px: None,
            is_outlier: false,
            is_diameter: false,
            is_radius: false,
        }
    }

    fn seg(x1: f64, y1: f64, x2: f64, y2: f64) -> VectorSegment {
        VectorSegment {
            id: String::new(),
            x1,
            y1,
            x2,
            y2,
            length_px: (x2 - x1).hypot(y2 - y1),
            angle_deg: crate::raster2dxf::normalize_angle_deg(x2 - x1, y2 - y1),
            layer: "MURI".into(),
            source: String::new(),
            enabled: true,
        }
    }

    #[test]
    fn a_rough_line_has_no_strong_ticks() {
        let mut ink = chain(&[100, 400]);
        // A figure whose foot goes just past the line.
        for r in 88..=102 {
            ink.set(250, r, 255);
        }
        let view = View { ink: &ink, upright: false, strict: false };
        assert!(view.strength(100.0, 100.0, 6) >= 4);
        assert!(view.strength(250.0, 100.0, 6) <= 1);
    }

    #[test]
    fn a_misread_number_does_not_change_the_scale() {
        // 2, 3, 1.5 and 2.5 m at 50 px a metre; the 1.5 is read as 5.5.
        let ink = chain(&[100, 200, 350, 425, 550]);
        let dims = [number(2.0, 150.0), number(3.0, 275.0), number(5.5, 387.0), number(2.5, 487.0)];
        let found = read(&ink, &dims, false).unwrap();
        assert!((found.m_per_px - 0.02).abs() < 0.0002, "{}", found.m_per_px);
        assert_eq!(found.readings.iter().map(|r| r.dim).collect::<Vec<_>>(), [0, 1, 3]);
        assert!((found.readings[1].p1[0] - 200.0).abs() < 2.0 && (found.readings[1].p2[0] - 350.0).abs() < 2.0);
        assert_eq!(found.lines.len(), 1);
    }

    #[test]
    fn figures_on_a_printed_line_are_not_ticks() {
        let mut ink = chain(&[100, 200, 350]);
        for d in 0..=4 {
            ink.set(150, 100 - d, 255);
            ink.set(150, 100 + d, 255);
        }
        let ticks = |strict| View { ink: &ink, upright: false, strict }.ticks(225.0, 100.0, 40).len();
        assert_eq!((ticks(false), ticks(true)), (4, 3));
        assert!(by_five(4.85) && by_five(12.3) && !by_five(9.06));
    }

    #[test]
    fn two_numbers_are_not_enough() {
        let ink = chain(&[100, 200, 350]);
        assert!(read(&ink, &[number(2.0, 150.0), number(3.0, 275.0)], false).is_none());
    }

    #[test]
    fn title_and_dimension_line_leave_the_walls_and_the_house_stays() {
        let line = ChainLine { upright: false, pos: 100.0, lo: 90.0, hi: 900.0, numbers: 4 };
        let mut segs = vec![
            seg(100.0, 20.0, 160.0, 20.0),   // title
            seg(100.0, 100.0, 900.0, 100.0), // dimension line
            seg(200.0, 94.0, 200.0, 106.0),  // tick
            seg(100.0, 150.0, 900.0, 150.0), // house
            seg(100.0, 500.0, 900.0, 500.0),
            seg(100.0, 150.0, 100.0, 500.0),
            seg(900.0, 150.0, 900.0, 500.0),
        ];
        assert_eq!(set_aside(&mut segs, &[line], 1000, 600).0, 3);
        assert!(segs[..3].iter().all(|s| s.layer == sheet::LAYER));
        assert!(segs[3..].iter().all(|s| s.layer == "MURI"));
    }

    #[test]
    fn a_loose_thin_line_leaves_and_a_broken_wall_is_joined() {
        let mut ink = GrayImage::new(400, 200, 0);
        for x in 20..=380 {
            for t in 0..4 {
                ink.set(x, 50 + t, 255);
            }
        }
        for x in 100..=140 {
            ink.set(x, 120, 255);
        }
        let mut segs = vec![seg(20.0, 51.0, 180.0, 51.0), seg(200.0, 51.0, 380.0, 51.0), seg(100.0, 120.0, 140.0, 120.0)];
        assert_eq!(set_loose_aside(&mut segs, &ink), 1);
        assert_eq!(segs[2].layer, sheet::LAYER);
        assert_eq!(bridge(&mut segs, &ink), 1);
        assert_eq!((segs[3].x1, segs[3].x2), (180.0, 200.0));
    }

    #[test]
    fn a_fold_is_set_aside_and_a_wall_is_not() {
        let mut segs: Vec<_> = (0..6).map(|k| seg(500.0 + k as f64, k as f64 * 80.0, 500.0 + k as f64, k as f64 * 80.0 + 40.0)).collect();
        segs.push(seg(300.0, 0.0, 300.0, 590.0));
        assert_eq!(set_aside(&mut segs, &[], 1000, 600), (6, vec![(true, 500.0)]));
        assert_eq!(segs[6].layer, "MURI");
    }
}
