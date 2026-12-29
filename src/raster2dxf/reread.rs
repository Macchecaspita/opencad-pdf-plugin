// SPDX-License-Identifier: GPL-3.0-only
//! Second reading of a dimensioned sheet, once its scale is known.
//!
//! Every stretch between two ticks has a length, so the number on it is
//! nearly known: it is read again, enlarged, and believed only if it fits.
//! A stretch whose number cannot be read gets a measured dimension, marked `~`.

use crate::raster2dxf::chains::{self, ChainLine, Chains, View};
use crate::raster2dxf::ocr_text::parse_dimension_string;
use crate::raster2dxf::preprocess::{normalize_scan_gray, GrayImage};
use crate::raster2dxf::{angle_diff_deg, sheet, DetectedText, DimensionConstraint, ResolvedUnit, VectorSegment};
use plan2dxf_core::ocr::{Boxed, Reader};

/// How far a written number may be from the drawn length.
const FIT: f64 = 0.06;

/// Whether a number read agrees with the scale as closely as the sheet allows.
fn believable(metres: f64, px: f64, found: &Chains) -> bool {
    let off = (metres / (px * found.m_per_px) - 1.0).abs();
    (!found.strict || off <= 0.025 + 1.5 / px) && (!found.fives || chains::by_five(metres))
}

fn fits(metres: f64, px: f64, m_per_px: f64) -> bool {
    (metres / (px * m_per_px) - 1.0).abs() <= FIT + 1.5 / px
}

/// The number written on a stretch `px` long, from what was read there.
/// The last two figures are taken as read; the first is the one a tick or a
/// line spoils, and the length tells which it is. `true`: just as it was read.
pub fn number_for(read: &str, px: f64, m_per_px: f64) -> Option<(f64, bool)> {
    let direct = parse_dimension_string(read).and_then(|p| {
        let metres = match p.explicit_unit {
            Some(ResolvedUnit::Millimeters) => p.raw_value / 1000.0,
            Some(ResolvedUnit::Centimeters) => p.raw_value / 100.0,
            Some(ResolvedUnit::Meters) => p.raw_value,
            None if p.has_decimal => p.raw_value,
            None => p.raw_value / 100.0,
        };
        fits(metres, px, m_per_px).then_some(metres)
    });
    if let Some(v) = direct {
        return Some((v, true));
    }
    let figures: String = read.chars().filter(char::is_ascii_digit).collect();
    let letters = read.chars().filter(|c| c.is_alphabetic()).count();
    if !(2..=4).contains(&figures.len()) || letters > 1 {
        return None;
    }
    let whole: f64 = figures.parse().ok()?;
    if fits(whole / 100.0, px, m_per_px) {
        return Some((whole / 100.0, true));
    }
    let cents: f64 = figures[figures.len() - 2..].parse().ok()?;
    let mut found = (0..10).map(|k| k as f64 + cents / 100.0).filter(|v| *v >= 0.1 && fits(*v, px, m_per_px));
    let one = found.next()?;
    found.next().is_none().then_some((one, false))
}

/// An upright number read upside down: noughts, sixes and nines still look
/// like figures that way. `None` when it has others.
fn turned(read: &str) -> Option<String> {
    let figures: Vec<char> = read.chars().filter(|c| !matches!(c, '.' | ',')).collect();
    let turn = |c: &char| match c {
        '0' | 'O' | 'o' => Some('0'),
        '1' => Some('1'),
        '8' => Some('8'),
        '6' => Some('9'),
        '9' => Some('6'),
        _ => None,
    };
    (figures.len() == 3).then(|| figures.iter().rev().map(turn).collect()).flatten()
}

/// Part of the picture enlarged `z` times, with white round it.
fn enlarged(gray: &GrayImage, b: [f64; 4], z: usize) -> GrayImage {
    let margin = 6;
    let (w, h) = ((b[2] - b[0]).max(1.0) as usize, (b[3] - b[1]).max(1.0) as usize);
    let mut out = GrayImage::new((w + 2 * margin) * z, (h + 2 * margin) * z, 255);
    let sample = |x: f64, y: f64| -> f64 {
        let at = |x: i64, y: i64| {
            gray.get(x.clamp(0, gray.w as i64 - 1) as usize, y.clamp(0, gray.h as i64 - 1) as usize) as f64
        };
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let (x, y) = (x.floor() as i64, y.floor() as i64);
        (at(x, y) * (1.0 - fx) + at(x + 1, y) * fx) * (1.0 - fy) + (at(x, y + 1) * (1.0 - fx) + at(x + 1, y + 1) * fx) * fy
    };
    for y in 0..h * z {
        for x in 0..w * z {
            let v = sample(b[0] + x as f64 / z as f64, b[1] + y as f64 / z as f64);
            out.set(x + margin * z, y + margin * z, v.round() as u8);
        }
    }
    out
}

fn read_box(gray: &GrayImage, reader: &Reader, b: [f64; 4], upright: bool) -> Vec<String> {
    let mut out = Vec::new();
    for z in [2, 3, 4] {
        let big = enlarged(gray, b, z);
        let m = 6.0 * z as f32;
        let area = Boxed { x0: m, y0: m, x1: big.w as f32 - m, y1: big.h as f32 - m, upright };
        out.extend(reader.read(&big.to_plan2dxf_gray(), &[area]).into_iter().flatten().map(|r| r.text));
    }
    out
}

/// A stretch of a line between two ticks, with its number and the votes for it.
struct Stretch {
    a: f64,
    b: f64,
    best: Option<(f64, usize)>,
    near: Vec<usize>,
}

fn aabb(t: &DetectedText) -> [f64; 4] {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in &t.bbox {
        b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
    }
    b
}

/// Box of the ink written on a stretch, on the side of the line numbers are on.
fn ink_box(ink: &GrayImage, line: &ChainLine, a: f64, b: f64, tall: bool) -> Option<[f64; 4]> {
    let view = View { ink, upright: line.upright, strict: false };
    let (mid, half) = ((a + b) * 0.5, ((b - a) * 0.5 - 4.0).clamp(12.0, 34.0));
    let (mut t0, mut t1, mut r0, mut r1, mut n) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN, 0);
    // From the line outwards, to the first blank after the writing.
    let mut blank = 0;
    for dr in 3..=if tall { 40 } else { 20 } {
        let mut any = false;
        for dt in -(half as i32)..=half as i32 {
            let (t, r) = (mid + dt as f64, line.pos - dr as f64);
            if view.at(t, r) {
                (t0, t1, r0, r1) = (t0.min(t), t1.max(t), r0.min(r), r1.max(r));
                n += 1;
                any = true;
            }
        }
        blank = if any { 0 } else { blank + 1 };
        if tall && blank > 0 && (dr >= 20 || (n >= 25 && blank >= 3 && r1 - r0 >= 9.0)) {
            break;
        }
    }
    if n < 25 || r1 - r0 < 6.0 {
        return None;
    }
    Some(if line.upright { [r0, t0, r1 + 1.0, t1 + 1.0] } else { [t0, r0, t1 + 1.0, r1 + 1.0] })
}

/// Long lines outside the known ones, parallel to them: the overall
/// dimensions, whose number often lies on the line itself.
fn more_lines(segs: &[VectorSegment], known: &[ChainLine], reach: f64) -> Vec<ChainLine> {
    let mut out: Vec<ChainLine> = Vec::new();
    for s in segs.iter().filter(|s| (s.layer == sheet::LAYER || s.layer == "QUOTE_DISEGNATE") && s.length_px >= 120.0) {
        for upright in [true, false] {
            if angle_diff_deg(s.angle_deg, if upright { 90.0 } else { 0.0 }) > 2.0 {
                continue;
            }
            let (pos, lo, hi) = if upright {
                ((s.x1 + s.x2) * 0.5, s.y1.min(s.y2), s.y1.max(s.y2))
            } else {
                ((s.y1 + s.y2) * 0.5, s.x1.min(s.x2), s.x1.max(s.x2))
            };
            let beside = known.iter().any(|k| {
                k.upright == upright && (k.pos - pos).abs() <= reach && (k.pos - pos).abs() > 6.0 && lo < k.hi && hi > k.lo
            });
            let seen = known.iter().chain(&out).any(|k| k.upright == upright && (k.pos - pos).abs() <= 6.0);
            if beside && !seen {
                out.push(ChainLine { upright, pos, lo, hi, numbers: 0 });
            }
        }
    }
    out
}

/// Numbers on dimension lines whose writing touches the line, so that it is
/// not found as text. The lines are known by their ticks: short strokes across.
pub fn seek(gray: &GrayImage, ink: &GrayImage, reader: &Reader, segs: &[VectorSegment], dims: &[DimensionConstraint]) -> Vec<DimensionConstraint> {
    let gray = &normalize_scan_gray(gray);
    let mut lines: Vec<ChainLine> = Vec::new();
    for s in segs.iter().filter(|s| s.length_px >= 60.0) {
        let upright = angle_diff_deg(s.angle_deg, 90.0) <= 2.0;
        if !upright && angle_diff_deg(s.angle_deg, 0.0) > 2.0 {
            continue;
        }
        let (pos, lo, hi) = if upright {
            ((s.x1 + s.x2) * 0.5, s.y1.min(s.y2), s.y1.max(s.y2))
        } else {
            ((s.y1 + s.y2) * 0.5, s.x1.min(s.x2), s.x1.max(s.x2))
        };
        match lines.iter_mut().find(|l| l.upright == upright && (l.pos - pos).abs() <= 6.0 && lo <= l.hi + 60.0 && hi >= l.lo - 60.0) {
            Some(l) => {
                if hi - lo > l.hi - l.lo {
                    l.pos = pos;
                }
                (l.lo, l.hi) = (l.lo.min(lo), l.hi.max(hi));
            }
            None => lines.push(ChainLine { upright, pos, lo, hi, numbers: 0 }),
        }
    }
    let mut out: Vec<(f64, bool, [f64; 4], bool)> = Vec::new();
    for line in &lines {
        let view = View { ink, upright: line.upright, strict: true };
        let mid = (line.lo + line.hi) * 0.5;
        let start = (0..40).map(|d| mid + d as f64).find(|t| (-2..=2).any(|o| view.at(*t, line.pos + o as f64)));
        let ticks = view.ticks(start.unwrap_or(mid), line.pos, 40);
        if ticks.len() < 2 || ticks.len() > 40 {
            continue;
        }
        // What crosses a wall or a stair goes on; a tick ends at once.
        let short = ticks
            .iter()
            .filter(|t| {
                [-1.0, 1.0].iter().all(|side| {
                    let far = (18..=24).filter(|r| (-2..=2).any(|o| view.at(t[0] + o as f64, t[1] + side * *r as f64))).count();
                    far <= 4
                })
            })
            .count();
        if short * 10 < ticks.len() * 6 {
            continue;
        }
        let mut pairs: Vec<([f64; 2], [f64; 2])> = ticks.windows(2).map(|w| (w[0], w[1])).collect();
        if ticks.len() > 2 {
            pairs.push((ticks[0], ticks[ticks.len() - 1]));
        }
        for (a, b) in pairs.into_iter().filter(|(a, b)| b[0] - a[0] >= 30.0) {
            let here = ChainLine { pos: ((a[1] + b[1]) * 0.5).round(), ..line.clone() };
            let Some(bx) = ink_box(ink, &here, a[0], b[0], true) else { continue };
            // The number most readings agree on.
            let mut votes: Vec<(f64, bool, usize)> = Vec::new();
            for w in read_box(gray, reader, bx, line.upright) {
                let Some(p) = parse_dimension_string(&w).filter(|p| !p.is_diameter && !p.is_radius && p.raw_value > 0.0) else { continue };
                match votes.iter_mut().find(|v| (v.0 - p.raw_value).abs() < 1e-6) {
                    Some(v) => v.2 += 1,
                    None => votes.push((p.raw_value, p.has_decimal, 1)),
                }
            }
            if let Some(v) = votes.into_iter().filter(|v| v.2 >= 2).max_by_key(|v| v.2) {
                if !out.iter().any(|o| o.0 == v.0 && (o.2[0] - bx[0]).abs() < 12.0 && (o.2[1] - bx[1]).abs() < 12.0) {
                    out.push((v.0, v.1, bx, line.upright));
                }
            }
        }
    }
    // Whole numbers are centimetres, or millimetres when nearly all are large.
    let mut whole: Vec<f64> = out.iter().filter(|o| !o.1).map(|o| o.0).collect();
    whole.sort_by(f64::total_cmp);
    let per_metre = if whole.get(whole.len() / 4).is_some_and(|v| *v >= 1000.0) { 1000.0 } else { 100.0 };
    out.into_iter()
        .filter(|o| {
            let (x, y) = ((o.2[0] + o.2[2]) * 0.5, (o.2[1] + o.2[3]) * 0.5);
            !dims.iter().any(|d| (d.raw_value - o.0).abs() < 1e-6 && (d.cx - x).hypot(d.cy - y) <= 20.0)
        })
        .enumerate()
        .map(|(i, (raw, decimal, b, upright))| DimensionConstraint {
            id: format!("cercata_{i}"),
            text_id: Some(String::new()),
            raw_text: if decimal { format!("{raw:.2}") } else { format!("{raw}") },
            raw_value: raw,
            unit: if decimal {
                ResolvedUnit::Meters
            } else if per_metre > 100.0 {
                ResolvedUnit::Millimeters
            } else {
                ResolvedUnit::Centimeters
            },
            unit_explicit: false,
            value_meters: if decimal { raw } else { raw / per_metre },
            cx: (b[0] + b[2]) * 0.5,
            cy: (b[1] + b[3]) * 0.5,
            bbox: [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]],
            orientation_deg: if upright { 90.0 } else { 0.0 },
            segment_id: None,
            p1: None,
            p2: None,
            is_chain_dim: true,
            wall1_id: None,
            wall2_id: None,
            chain_pos_px: None,
            enabled: true,
            confidence: 0.8,
            inferred_scale_m_per_px: None,
            is_outlier: false,
            is_diameter: false,
            is_radius: false,
        })
        .collect()
}
/// Complete the dimensions of the chains found by [`chains::read`] and drop
/// the words that make no sense. Returns `(read, measured)` new dimensions.
pub fn complete(
    gray: &GrayImage,
    ink: &GrayImage,
    reader: Option<&Reader>,
    found: &Chains,
    segs: &[VectorSegment],
    folds: &[(bool, f64)],
    dims: &mut Vec<DimensionConstraint>,
    texts: &mut Vec<DetectedText>,
) -> (usize, usize) {
    // The reader wants white paper.
    let gray = &normalize_scan_gray(gray);
    let mut lines = found.lines.clone();
    // The figures give the measure of the sheet: large ones, wider spaces.
    let mut heights: Vec<f64> = dims
        .iter()
        .filter(|d| d.enabled)
        .map(|d| {
            let size = |k: usize| d.bbox.iter().map(|p| p[k]).fold(f64::MIN, f64::max) - d.bbox.iter().map(|p| p[k]).fold(f64::MAX, f64::min);
            size(0).min(size(1))
        })
        .collect();
    heights.sort_by(f64::total_cmp);
    let figure = heights.get(heights.len() / 2).copied().unwrap_or(14.0).clamp(8.0, 60.0);
    let tall = found.strict || figure > 20.0;
    // Large figures on a sheet drawn by hand: they run over the line and its
    // ticks. Elsewhere the plain measures do.
    let by_hand = !found.strict && figure > 20.0;
    // By hand the numbers are less regular: every one of them must be round.
    let round = found.readings.len() >= 5 && found.readings.iter().all(|r| chains::by_five(dims[r.dim].value_meters));
    let found = &Chains { fives: found.fives || (by_hand && round), ..found.clone() };
    let hole = if by_hand { (figure * 3.0).max(40.0) as usize } else { 40 };
    // One thick tick can come out as two; those of a thin wall are apart.
    let merge = if by_hand { (figure * 0.35).min(0.09 / found.m_per_px).max(5.0) } else { 5.0 };
    lines.extend(more_lines(segs, &found.lines, if by_hand { (figure * 4.0).max(70.0) } else { 70.0 }));
    let (mut read, mut measured) = (0, 0);
    let mut used: Vec<String> = dims.iter().filter(|d| d.enabled).filter_map(|d| d.text_id.clone()).collect();
    for line in &lines {
        let view = View { ink, upright: line.upright, strict: found.strict };
        let along = |p: [f64; 2]| if line.upright { p[1] } else { p[0] };
        let across = |p: [f64; 2]| if line.upright { p[0] } else { p[1] };
        let mut ticks: Vec<f64> = Vec::new();
        let mut rows: Vec<[f64; 2]> = Vec::new();
        let mut all = view.ticks((line.lo + line.hi) * 0.5, line.pos, hole);
        if by_hand {
            // As strong as those at the ends of the numbers already read.
            let reach = (figure * 0.5).clamp(6.0, 14.0) as usize;
            let force: Vec<usize> = all.iter().map(|p| view.strength(p[0], p[1], reach)).collect();
            let mut sure: Vec<usize> = dims
                .iter()
                .filter(|d| d.enabled && (45.0..=135.0).contains(&d.orientation_deg) == line.upright)
                .filter_map(|d| d.p1.zip(d.p2))
                .filter(|(p, _)| (across(*p) - line.pos).abs() <= 6.0)
                .flat_map(|(p, q)| [along(p), along(q)])
                .filter_map(|e| all.iter().zip(&force).filter(|(p, _)| (p[0] - e).abs() <= 6.0).map(|(_, f)| *f).max())
                .collect();
            sure.sort_unstable();
            if let Some(least) = sure.get(sure.len() / 2).map(|f| *f as f64 * 0.6) {
                let mut keep = force.iter().map(|f| *f as f64 >= least);
                all.retain(|_| keep.next().unwrap_or(true));
            }
        }
        for [t, r] in all {
            rows.push([t, r]);
            if folds.iter().any(|f| f.0 != line.upright && (f.1 - t).abs() <= 7.0) {
                continue;
            }
            match ticks.last_mut() {
                Some(last) if t - *last <= merge => *last = (*last + t) * 0.5,
                _ => ticks.push(t),
            }
        }
        // Stretches that already have their number.
        let done: Vec<(f64, f64)> = dims
            .iter()
            .filter(|d| d.enabled && (45.0..=135.0).contains(&d.orientation_deg) == line.upright)
            .filter_map(|d| d.p1.zip(d.p2))
            .filter(|(p, _)| (across(*p) - line.pos).abs() <= 6.0)
            .map(|(p, q)| (along(p).min(along(q)), along(p).max(along(q))))
            .collect();
        let whole_line = line.numbers == 0;
        let covered = |a: f64, b: f64, by: &[(f64, f64)]| by.iter().any(|(lo, hi)| b.min(*hi) - a.max(*lo) > 4.0);
        // Every stretch, also over a tick or two: some are strokes of something else.
        let mut stretches: Vec<Stretch> = Vec::new();
        for i in 0..ticks.len() {
            for j in i + 1..ticks.len() {
                let (a, b) = (ticks[i], ticks[j]);
                let px = b - a;
                // Only the ends of an overall dimension count.
                let whole = i == 0 && j == ticks.len() - 1 && px >= 100.0;
                let wanted = if whole_line { whole || (by_hand && j == i + 1 && px >= 40.0) } else { j - i <= 3 && px >= 8.0 };
                if !wanted || covered(a, b, &done) {
                    continue;
                }
                let mid = (a + b) * 0.5;
                let near: Vec<usize> = texts
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| t.source == "ocr" && !used.contains(&t.id))
                    .filter(|(_, t)| {
                        let (tt, tr) = if line.upright { (t.cy, t.cx) } else { (t.cx, t.cy) };
                        (tr - line.pos).abs() <= 22.0 && (tt - mid).abs() <= (px * 0.12).clamp(9.0, 40.0)
                    })
                    .map(|(i, _)| i)
                    .collect();
                let mut words: Vec<String> = near.iter().map(|&i| texts[i].raw_text.clone()).collect();
                if let Some(reader) = reader {
                    // Where the line passes there, if it is not quite level.
                    let row = |t: f64| rows.iter().min_by(|p, q| (p[0] - t).abs().total_cmp(&(q[0] - t).abs())).map_or(line.pos, |p| p[1]);
                    let here = ChainLine { pos: if found.strict { ((row(a) + row(b)) * 0.5).round() } else { line.pos }, ..line.clone() };
                    let boxes = near.iter().map(|&i| aabb(&texts[i])).chain(ink_box(ink, &here, a, b, tall));
                    for bx in boxes {
                        words.extend(read_box(gray, reader, bx, line.upright));
                    }
                    // Too narrow for its number, which stands above the ticks.
                    if by_hand && j == i + 1 && px < figure * 1.6 {
                        let (t0, t1) = (mid - figure * 1.3, mid + figure * 1.3);
                        let (r0, r1) = (here.pos - figure * 1.65, here.pos - figure * 0.45);
                        let bx = if line.upright { [r0, t0, r1, t1] } else { [t0, r0, t1, r1] };
                        words.extend(read_box(gray, reader, bx.map(|v| v.max(0.0)), line.upright));
                    }
                }
                // The number most readings agree on; one put right counts less.
                let mut votes: Vec<(f64, usize)> = Vec::new();
                let read_as = |w: &String| {
                    let good = |v: &(f64, bool)| believable(v.0, px, found);
                    number_for(w, px, found.m_per_px).filter(good).or_else(|| {
                        let w = turned(w).filter(|_| line.upright && by_hand)?;
                        number_for(&w, px, found.m_per_px).map(|(v, _)| (v, false)).filter(good)
                    })
                };
                for (v, plain) in words.iter().filter_map(read_as) {
                    let weight = if plain { 3 } else { 1 };
                    match votes.iter_mut().find(|x| (x.0 - v).abs() < 0.004) {
                        Some(x) => x.1 += weight,
                        None => votes.push((v, weight)),
                    }
                }
                // Always the same round number, though drawn a little out of scale.
                if votes.is_empty() && found.fives && by_hand && j == i + 1 && words.len() >= 3 {
                    let same = words.iter().all(|w| *w == words[0]) && words[0].len() == 3;
                    let v = words[0].parse::<f64>().map_or(0.0, |v| v / 100.0);
                    if same && chains::by_five(v) && (v / (px * found.m_per_px) - 1.0).abs() <= 0.1 {
                        votes.push((v, 2));
                    }
                }
                let best = votes.into_iter().filter(|v| v.1 >= 2).max_by_key(|v| v.1);
                if best.is_some() || if whole_line { whole } else { j == i + 1 } {
                    stretches.push(Stretch { a, b, best, near });
                }
            }
        }
        // Surest first; those with no number fill what is left.
        stretches.sort_by(|x, y| {
            let votes = |s: &Stretch| s.best.map_or(0, |b| b.1);
            votes(y).cmp(&votes(x)).then((x.b - x.a).total_cmp(&(y.b - y.a)))
        });
        let mut taken = done;
        for Stretch { a, b, best, near } in stretches {
            // Where numbers touch the line, a short stretch is between two figures.
            let scrap = found.strict && best.is_none() && (b - a) * found.m_per_px < 0.6;
            if scrap || covered(a, b, &taken) {
                continue;
            }
            taken.push((a, b));
            let (px, mid) = (b - a, (a + b) * 0.5);
            let best = best.map(|v| v.0);
            let value = best.unwrap_or(px * found.m_per_px);
            if best.is_some() { read += 1 } else { measured += 1 }
            let text_id = near.first().filter(|_| best.is_some()).map(|&i| texts[i].id.clone());
            used.extend(near.iter().map(|&i| texts[i].id.clone()));
            let c = view.point(mid, line.pos);
            dims.push(DimensionConstraint {
                id: format!("tratto_{}", dims.len()),
                text_id: Some(text_id.unwrap_or_default()),
                raw_text: if best.is_some() { format!("{value:.2}") } else { chains::MEASURED.to_string() },
                raw_value: value,
                unit: ResolvedUnit::Meters,
                unit_explicit: true,
                value_meters: value,
                cx: c[0],
                cy: c[1],
                bbox: [c; 4],
                orientation_deg: if line.upright { 90.0 } else { 0.0 },
                segment_id: None,
                p1: Some(view.point(a, line.pos)),
                p2: Some(view.point(b, line.pos)),
                is_chain_dim: true,
                wall1_id: None,
                wall2_id: None,
                chain_pos_px: Some(line.pos),
                enabled: true,
                confidence: 0.8,
                inferred_scale_m_per_px: None,
                is_outlier: false,
                is_diameter: false,
                is_radius: false,
            });
        }
    }
    // The whole of a chain whose numbers were all read is their sum.
    let ends = |d: &DimensionConstraint| {
        let upright = (45.0..=135.0).contains(&d.orientation_deg);
        d.p1.zip(d.p2).filter(|_| d.enabled).map(|(p, q)| {
            let k = usize::from(upright);
            (upright, p[1 - k], p[k].min(q[k]), p[k].max(q[k]))
        })
    };
    let known: Vec<((bool, f64, f64, f64), f64)> =
        dims.iter().filter(|d| d.raw_text != chains::MEASURED).filter_map(|d| Some((ends(d)?, d.value_meters))).collect();
    for d in dims.iter_mut().filter(|d| d.raw_text == chains::MEASURED) {
        let Some((upright, pos, lo, hi)) = ends(d) else { continue };
        let sum = known.iter().filter(|k| k.0 .0 == upright && (k.0 .1 - pos).abs() > 6.0).find_map(|first| {
            let mut row: Vec<_> = known
                .iter()
                .filter(|k| k.0 .0 == upright && (k.0 .1 - first.0 .1).abs() <= 6.0 && k.0 .2 >= lo - 12.0 && k.0 .3 <= hi + 12.0)
                .collect();
            row.sort_by(|a, b| a.0 .2.total_cmp(&b.0 .2));
            let joined = row.windows(2).all(|w| (w[1].0 .2 - w[0].0 .3).abs() <= 8.0);
            let full = row.len() >= 2 && row[0].0 .2 <= lo + 12.0 && row[row.len() - 1].0 .3 >= hi - 12.0;
            (joined && full).then(|| row.iter().map(|k| k.1).sum::<f64>())
        });
        if let Some(sum) = sum.filter(|s| (s / d.value_meters - 1.0).abs() <= 0.08) {
            d.raw_text = format!("{sum:.2}");
            (d.raw_value, d.value_meters) = (sum, sum);
            d.confidence = chains::DERIVED;
            read += 1;
            measured -= 1;
        }
    }
    texts.retain_mut(|t| {
        if t.source != "ocr" || used.contains(&t.id) {
            // Kept in the list: the drawing leaves out those that became dimensions.
            t.enabled = !used.contains(&t.id);
            return true;
        }
        let on_line = lines.iter().any(|l| {
            let (tt, tr) = if l.upright { (t.cy, t.cx) } else { (t.cx, t.cy) };
            (tr - l.pos).abs() <= 22.0 && tt >= l.lo && tt <= l.hi
        });
        if on_line && t.raw_text.chars().any(|c| c.is_ascii_digit()) {
            return false;
        }
        match word(&t.raw_text) {
            Some(w) => {
                t.raw_text = w;
                true
            }
            None => false,
        }
    });
    (read, measured)
}

const WORDS: &[&str] = &[
    "PIANTA", "PIANO", "TERRA", "PRIMO", "SECONDO", "TERZO", "INTERRATO", "RIALZATO", "SOTTOTETTO", "ATTUALE", "PROGETTO",
    "RILIEVO", "STATO", "FATTO", "SEZIONE", "PROSPETTO", "PORTICO", "CORTILE", "GIARDINO", "TERRAZZO", "TERRAZZA", "BALCONE",
    "LOGGIA", "CAMERA", "LETTO", "CUCINA", "BAGNO", "SOGGIORNO", "PRANZO", "TINELLO", "INGRESSO", "CORRIDOIO", "DISIMPEGNO",
    "RIPOSTIGLIO", "STUDIO", "CANTINA", "GARAGE", "AUTORIMESSA", "MAGAZZINO", "DEPOSITO", "LAVANDERIA", "UFFICIO", "NEGOZIO",
    "SCALA", "NORD", "COPERTURA", "FONDAZIONI", "ANDRONE", "ATRIO", "VERANDA", "SALA", "SALONE", "GRANAIO", "SOFFITTA",
    "STIRERIA", "AMPLIAMENTO", "ESISTENTE", "ANTIBAGNO", "GUARDAROBA", "DISPENSA", "CENTRALE", "TERMICA", "TETTOIA",
];

/// Cost of taking one capital for another: half when they look alike by hand.
fn swap(a: char, b: char) -> f64 {
    const ALIKE: &[(char, char)] = &[('D', 'P'), ('H', 'N'), ('I', 'E'), ('I', 'L'), ('U', 'V'), ('O', 'D'), ('C', 'G'), ('F', 'P'), ('M', 'N')];
    if a == b {
        0.0
    } else if ALIKE.contains(&(a, b)) || ALIKE.contains(&(b, a)) {
        0.5
    } else {
        1.0
    }
}

fn distance(a: &[char], b: &[char]) -> f64 {
    let mut prev: Vec<f64> = (0..=b.len()).map(|x| x as f64).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i as f64 + 1.0];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + swap(*ca, *cb)).min(prev[j + 1] + 1.0).min(cur[j] + 1.0));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// A text of the drawing set right, or `None` if it means nothing.
pub fn word(read: &str) -> Option<String> {
    let nearest = |s: &str| {
        let up: Vec<char> = s.to_uppercase().chars().filter(|c| c.is_alphabetic()).collect();
        let (cost, w) = WORDS
            .iter()
            .map(|w| (distance(&up, &w.chars().collect::<Vec<_>>()), *w))
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        (up.len() >= 4 && cost <= w.len() as f64 * 0.25).then(|| w.to_string())
    };
    // Letters written far apart come out as many short words.
    if let Some(w) = nearest(read) {
        return Some(w);
    }
    let parts: Vec<Option<String>> = read.split_whitespace().map(|p| nearest(p)).collect();
    if parts.iter().any(Option::is_some) {
        let out: Vec<String> = parts
            .into_iter()
            .zip(read.split_whitespace())
            .filter_map(|(w, p)| w.or_else(|| (p.chars().filter(|c| c.is_alphanumeric()).count() >= 3).then(|| p.to_string())))
            .collect();
        return Some(out.join(" "));
    }
    // A plain word of five letters or more, with its vowels.
    let letters = read.chars().filter(|c| c.is_alphabetic()).count();
    let vowels = read.to_lowercase().chars().filter(|c| "aeiouàèéìòù".contains(*c)).count();
    let clean = read.chars().all(|c| c.is_alphabetic() || c.is_whitespace() || c == '.' || c == '\'');
    (clean && letters >= 5 && vowels * 5 >= letters && vowels * 4 <= letters * 3).then(|| read.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upright_number_may_be_upside_down() {
        assert_eq!(turned("099").as_deref(), Some("660"));
        assert_eq!(turned("0.60").as_deref(), Some("090"));
        assert_eq!(turned("625"), None);
        assert_eq!(number_for("090", 381.5, 0.0105738), Some((3.9, false)));
    }

    #[test]
    fn the_length_tells_a_spoiled_first_figure() {
        // 0.02 m per pixel.
        for (read, px, value) in [("5 60", 178.0, 3.6), ("126", 13.0, 0.26), ("25", 160.0, 3.25), ("..880", 432.0, 8.8), ("_60", 79.0, 1.6)] {
            assert_eq!(number_for(read, px, 0.02).map(|v| (v.0 * 100.0).round() / 100.0), Some(value), "{read}");
        }
        assert_eq!(number_for("60", 100.0, 0.02), None);
        assert_eq!(number_for("CORTILE", 100.0, 0.02), None);
    }

    #[test]
    fn words_are_set_right_and_scraps_dropped() {
        assert_eq!(word("DI A HTA").as_deref(), Some("PIANTA"));
        assert_eq!(word("DIAHO").as_deref(), Some("PIANO"));
        assert_eq!(word("TIRRA").as_deref(), Some("TERRA"));
        for scrap in ["B 73? 1 Y H", "R: 197", "+ .4", "o", "A!", ". 44"] {
            assert_eq!(word(scrap), None, "{scrap}");
        }
    }
}