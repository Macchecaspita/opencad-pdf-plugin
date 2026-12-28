// SPDX-License-Identifier: GPL-3.0-only
//! Slanted lines, read again from the ink.
//!
//! A slanted line of a scan is a staircase of pixels. Its skeleton breaks into
//! pieces, some of them exactly horizontal or vertical, which the refiner then
//! takes for walls of their own and squares off. Here each slanted piece is
//! followed along the ink as far as the line really goes, and everything that
//! was a step of that staircase is replaced by the one straight line.

use crate::raster2dxf::preprocess::{normalize_scan_gray, GrayImage};
use crate::raster2dxf::{angle_diff_deg, normalize_angle_deg, VectorSegment};

/// Lines closer than this to an axis are left to the orthogonal passes.
const MIN_SLANT_DEG: f64 = 8.0;
/// Shortest slanted piece worth following, and shortest line worth keeping.
const MIN_SEED_PX: f64 = 9.0;
const MIN_LINE_PX: f64 = 28.0;
/// Holes in the ink that do not end a line.
const MAX_HOLE_PX: usize = 4;
/// Half width of the staircase of a one-pixel line.
const STEP_PX: f64 = 2.2;
/// How far apart two line ends may be and still be one corner.
const CORNER_PX: f64 = 9.0;

/// A line as an origin, a unit direction and the stretch covered along it.
#[derive(Clone, Copy)]
struct Ink {
    o: [f64; 2],
    u: [f64; 2],
    lo: f64,
    hi: f64,
}

impl Ink {
    fn new(a: [f64; 2], b: [f64; 2]) -> Self {
        let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-9);
        Ink { o: a, u: [(b[0] - a[0]) / len, (b[1] - a[1]) / len], lo: 0.0, hi: len }
    }
    fn at(&self, t: f64, d: f64) -> [f64; 2] {
        [self.o[0] + self.u[0] * t - self.u[1] * d, self.o[1] + self.u[1] * t + self.u[0] * d]
    }
    /// Position along the line and distance from it (signed).
    fn coords(&self, p: [f64; 2]) -> (f64, f64) {
        let (x, y) = (p[0] - self.o[0], p[1] - self.o[1]);
        (x * self.u[0] + y * self.u[1], y * self.u[0] - x * self.u[1])
    }
    fn len(&self) -> f64 {
        self.hi - self.lo
    }
    fn angle(&self) -> f64 {
        normalize_angle_deg(self.u[0], self.u[1])
    }
}

fn slant(angle_deg: f64) -> f64 {
    angle_diff_deg(angle_deg, 0.0).min(angle_diff_deg(angle_deg, 90.0))
}

fn darkness(img: &GrayImage, p: [f64; 2]) -> f64 {
    let (fx, fy) = (p[0].floor(), p[1].floor());
    let (ax, ay) = (p[0] - fx, p[1] - fy);
    let px = |x: f64, y: f64| -> f64 {
        if x < 0.0 || y < 0.0 || x >= img.w as f64 || y >= img.h as f64 {
            0.0
        } else {
            255.0 - f64::from(img.data[y as usize * img.w + x as usize])
        }
    };
    (px(fx, fy) * (1.0 - ax) + px(fx + 1.0, fy) * ax) * (1.0 - ay)
        + (px(fx, fy + 1.0) * (1.0 - ax) + px(fx + 1.0, fy + 1.0) * ax) * ay
}

/// Where the ink lies across the line at `t`, if there is any.
fn ink_at(img: &GrayImage, l: &Ink, t: f64) -> Option<f64> {
    let (mut sum, mut moment, mut peak) = (0.0, 0.0, 0.0f64);
    for k in -4..=4 {
        let d = f64::from(k) * 0.4;
        let v = darkness(img, l.at(t, d));
        peak = peak.max(v);
        let w = (v - 40.0).max(0.0);
        sum += w;
        moment += w * d;
    }
    (peak >= 60.0).then(|| moment / sum.max(1e-9))
}

/// Straightens the line on its ink; returns the share of it that has ink and
/// how far the ink strays from the line on average.
fn fit(img: &GrayImage, l: &mut Ink) -> (f64, f64) {
    let steps = l.len().floor().max(1.0) as usize;
    let hits: Vec<(f64, f64)> = (0..=steps)
        .filter_map(|k| {
            let t = l.lo + k as f64;
            ink_at(img, l, t).map(|d| (t, d))
        })
        .collect();
    let n = hits.len() as f64;
    if hits.len() < 4 {
        return (0.0, f64::MAX);
    }
    let (mt, md) = (hits.iter().map(|h| h.0).sum::<f64>() / n, hits.iter().map(|h| h.1).sum::<f64>() / n);
    let var: f64 = hits.iter().map(|h| (h.0 - mt).powi(2)).sum();
    let slope = hits.iter().map(|h| (h.0 - mt) * (h.1 - md)).sum::<f64>() / var.max(1e-9);
    let stray = (hits.iter().map(|h| (h.1 - md - slope * (h.0 - mt)).powi(2)).sum::<f64>() / n).sqrt();
    let (a, b) = (l.at(l.lo, md + slope * (l.lo - mt)), l.at(l.hi, md + slope * (l.hi - mt)));
    *l = Ink::new(a, b);
    (n / (steps + 1) as f64, stray)
}

/// Follows the ink from a piece of line to both of its ends.
fn follow(img: &GrayImage, seed: &VectorSegment) -> Option<Ink> {
    let mut l = Ink::new([seed.x1, seed.y1], [seed.x2, seed.y2]);
    fit(img, &mut l);
    for _ in 0..60 {
        let before = l.len();
        // A short piece gives a rough direction: go on a little, then straighten.
        let reach = (before * 0.5).clamp(6.0, 40.0) as usize;
        for forward in [true, false] {
            let (mut last, mut holes) = (0usize, 0usize);
            for k in 1..=reach {
                let t = if forward { l.hi + k as f64 } else { l.lo - k as f64 };
                if ink_at(img, &l, t).is_some_and(|d| d.abs() <= 1.2) {
                    (last, holes) = (k, 0);
                } else {
                    holes += 1;
                    if holes > MAX_HOLE_PX {
                        break;
                    }
                }
            }
            if forward { l.hi += last as f64 } else { l.lo -= last as f64 }
        }
        let grown = l.len() - before;
        fit(img, &mut l);
        if grown < 1.0 {
            break;
        }
    }
    let (share, stray) = fit(img, &mut l);
    (l.len() >= MIN_LINE_PX && share >= 0.85 && stray <= 0.7 && slant(l.angle()) >= MIN_SLANT_DEG).then_some(l)
}

/// Whether `s` is a step of the staircase of `l`, or the same line drawn twice.
fn belongs(l: &Ink, s: &VectorSegment) -> bool {
    let n = (s.length_px.ceil() as usize).max(2);
    let inside = (0..=n)
        .filter(|&k| {
            let f = k as f64 / n as f64;
            let (t, d) = l.coords([s.x1 + (s.x2 - s.x1) * f, s.y1 + (s.y2 - s.y1) * f]);
            d.abs() <= STEP_PX && t >= l.lo - 2.0 && t <= l.hi + 2.0
        })
        .count();
    let share = inside as f64 / (n + 1) as f64;
    share > 0.99 || (share >= 0.7 && angle_diff_deg(l.angle(), s.angle_deg) <= 12.0)
}

/// Whether `s` is a short leftover between the two faces of a slanted wall.
fn trapped(a: &Ink, b: &Ink, s: &VectorSegment) -> bool {
    if s.length_px > 22.0 || angle_diff_deg(a.angle(), b.angle()) > 5.0 {
        return false;
    }
    let (t1, d1) = b.coords(a.at((a.lo + a.hi) * 0.5, 0.0));
    if !(4.5..=18.0).contains(&d1.abs()) || t1 < b.lo - 10.0 || t1 > b.hi + 10.0 {
        return false;
    }
    [[s.x1, s.y1], [s.x2, s.y2]].into_iter().all(|p| {
        let ((ta, da), (tb, db)) = (a.coords(p), b.coords(p));
        let between = da.abs() + db.abs() <= d1.abs() + 2.5;
        between && ta > a.lo + 2.0 && ta < a.hi - 2.0 && tb > b.lo + 2.0 && tb < b.hi - 2.0
    })
}

fn set(s: &mut VectorSegment, a: [f64; 2], b: [f64; 2]) {
    [s.x1, s.y1, s.x2, s.y2] = [a[0], a[1], b[0], b[1]];
    s.length_px = (b[0] - a[0]).hypot(b[1] - a[1]);
    s.angle_deg = normalize_angle_deg(b[0] - a[0], b[1] - a[1]);
}

/// Brings the ends of the slanted line `i` to the corners they form with the
/// other lines, moving each line only along itself.
fn close_corners(segs: &mut [VectorSegment], i: usize) {
    for first in [true, false] {
        let s = &segs[i];
        let (near, far) = if first { ([s.x1, s.y1], [s.x2, s.y2]) } else { ([s.x2, s.y2], [s.x1, s.y1]) };
        let me = Ink::new(far, near);
        let mut best: Option<(f64, usize, [f64; 2], bool)> = None;
        for (j, o) in segs.iter().enumerate() {
            if j == i || !o.enabled || o.length_px < 6.0 || angle_diff_deg(o.angle_deg, me.angle()) < MIN_SLANT_DEG {
                continue;
            }
            let other = Ink::new([o.x1, o.y1], [o.x2, o.y2]);
            let ((_, d0), (_, d1)) = (other.coords(far), other.coords(near));
            if (d0 - d1).abs() < 1e-9 {
                continue;
            }
            let p = me.at(me.hi * d0 / (d0 - d1), 0.0);
            let gap = (p[0] - near[0]).hypot(p[1] - near[1]);
            let (t, _) = other.coords(p);
            let outside = (-t).max(t - other.hi);
            if gap > CORNER_PX || outside > CORNER_PX {
                continue;
            }
            let score = gap + outside.max(0.0);
            if best.is_none_or(|b| score < b.0) {
                // The other line ends here too, unless it goes on well past.
                let at_end = t.abs().min((t - other.hi).abs()) <= CORNER_PX && other.hi > CORNER_PX * 2.0;
                best = Some((score, j, p, at_end || outside > 0.0));
            }
        }
        let Some((_, j, p, moves)) = best else { continue };
        if first { set(&mut segs[i], p, far) } else { set(&mut segs[i], far, p) }
        if moves {
            let o = &mut segs[j];
            let (a, b) = ([o.x1, o.y1], [o.x2, o.y2]);
            if (a[0] - p[0]).hypot(a[1] - p[1]) <= (b[0] - p[0]).hypot(b[1] - p[1]) { set(o, p, b) } else { set(o, a, p) }
        }
    }
}

/// Replaces the broken pieces of every slanted line with the line itself.
/// Returns how many lines were read.
pub fn recover_oblique_lines(segments: &mut Vec<VectorSegment>, gray: &GrayImage) -> usize {
    let mut seeds: Vec<usize> = (0..segments.len())
        .filter(|&i| {
            let s = &segments[i];
            s.enabled && s.length_px >= MIN_SEED_PX && slant(s.angle_deg) >= MIN_SLANT_DEG
        })
        .collect();
    if seeds.is_empty() {
        return 0;
    }
    seeds.sort_by(|&a, &b| segments[b].length_px.total_cmp(&segments[a].length_px));

    let img = normalize_scan_gray(gray);
    let mut lines: Vec<Ink> = Vec::new();
    for i in seeds {
        if !segments[i].enabled {
            continue;
        }
        let Some(l) = follow(&img, &segments[i]) else { continue };
        for s in segments.iter_mut().filter(|s| s.enabled) {
            if belongs(&l, s) {
                s.enabled = false;
            }
        }
        lines.push(l);
    }
    for (k, a) in lines.iter().enumerate() {
        for b in &lines[k + 1..] {
            for s in segments.iter_mut().filter(|s| s.enabled) {
                if trapped(a, b, s) {
                    s.enabled = false;
                }
            }
        }
    }
    segments.retain(|s| s.enabled);

    let start = segments.len();
    for (k, l) in lines.iter().enumerate() {
        let mut s = VectorSegment {
            id: format!("seg_obl_{k}"),
            x1: 0.0,
            y1: 0.0,
            x2: 0.0,
            y2: 0.0,
            length_px: 0.0,
            angle_deg: 0.0,
            layer: "MURI".to_string(),
            source: "oblique".to_string(),
            enabled: true,
        };
        set(&mut s, l.at(l.lo, 0.0), l.at(l.hi, 0.0));
        segments.push(s);
    }
    for i in start..segments.len() {
        close_corners(segments, i);
    }
    lines.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(x1: f64, y1: f64, x2: f64, y2: f64) -> VectorSegment {
        let mut s = VectorSegment {
            id: String::new(),
            x1,
            y1,
            x2,
            y2,
            length_px: 0.0,
            angle_deg: 0.0,
            layer: "MURI".into(),
            source: "skeleton".into(),
            enabled: true,
        };
        set(&mut s, [x1, y1], [x2, y2]);
        s
    }

    /// A one-pixel line without smoothing: a real staircase.
    fn draw(img: &mut GrayImage, a: [f64; 2], b: [f64; 2]) {
        let n = (b[0] - a[0]).abs().max((b[1] - a[1]).abs()).ceil();
        for k in 0..=n as usize {
            let f = k as f64 / n;
            let (x, y) = ((a[0] + (b[0] - a[0]) * f).round(), (a[1] + (b[1] - a[1]) * f).round());
            img.data[y as usize * img.w + x as usize] = 20;
        }
    }

    #[test]
    fn a_broken_slanted_wall_becomes_one_line_up_to_its_corners() {
        // The outer face of a wall: level, slanted by 19 degrees, upright.
        let mut img = GrayImage::new(240, 160, 250);
        draw(&mut img, [20.0, 40.0], [60.0, 40.0]);
        draw(&mut img, [60.0, 40.0], [180.0, 81.0]);
        draw(&mut img, [180.0, 81.0], [180.0, 140.0]);
        // As the skeleton gives it: two pieces, a level step and a hole.
        let mut segs = vec![
            seg(20.0, 40.0, 63.0, 40.0),
            seg(72.0, 44.0, 100.0, 54.0),
            seg(102.0, 56.0, 113.0, 56.0),
            seg(130.0, 64.0, 172.0, 78.0),
            seg(180.0, 84.0, 180.0, 140.0),
        ];
        assert_eq!(recover_oblique_lines(&mut segs, &img), 1);
        assert_eq!(segs.len(), 3, "{segs:?}");
        let s = &segs[2];
        for (x, y, cx, cy) in [(s.x1, s.y1, 60.0, 40.0), (s.x2, s.y2, 180.0, 81.0)] {
            let near = |a: f64, b: f64| (a - cx).hypot(b - cy) < 1.5;
            assert!(near(x, y) || near(s.x1 + s.x2 - x, s.y1 + s.y2 - y), "{s:?}");
        }
        // The corners are closed and the straight walls are still straight.
        assert!(segs[0].y1 == 40.0 && (segs[0].y2 - 40.0).abs() < 1e-9 && (segs[0].x2 - 60.0).abs() < 1.5);
        assert!((segs[1].x1 - 180.0).abs() < 1e-9 && (segs[1].y1 - 81.0).abs() < 1.5);
    }

    #[test]
    fn curves_and_straight_walls_are_left_alone() {
        // A door swing: a quarter of circle, 40 px of radius, in short chords.
        let mut img = GrayImage::new(120, 120, 250);
        let p = |deg: f64| [20.0 + 40.0 * deg.to_radians().cos(), 20.0 + 40.0 * deg.to_radians().sin()];
        let mut segs = vec![seg(20.0, 20.0, 60.0, 20.0)];
        draw(&mut img, [20.0, 20.0], [60.0, 20.0]);
        for k in 0..6 {
            let (a, b) = (p(f64::from(k) * 15.0), p(f64::from(k + 1) * 15.0));
            for i in 0..5 {
                let d = f64::from(k) * 15.0 + f64::from(i) * 3.0;
                draw(&mut img, p(d), p(d + 3.0));
            }
            segs.push(seg(a[0], a[1], b[0], b[1]));
        }
        assert_eq!(recover_oblique_lines(&mut segs, &img), 0);
        assert_eq!(segs.len(), 7);
    }
}
