//! The tilt of a sheet, down to a few hundredths of a degree.
//!
//! The gradient of the single pixels does not see small tilts: a line half a
//! degree off is made of level steps. Here the ink is projected on rows and
//! columns: lines pile up sharpest when the sheet is straight.

use crate::raster2dxf::preprocess::GrayImage;

/// Degrees to straighten by, near `rough`, a first estimate that may be wrong.
/// Positive when level lines go down to the right.
pub fn tilt(gray: &GrayImage, rough: f64, most: f64) -> f64 {
    let (w, h) = (gray.w, gray.h);
    if w < 40 || h < 40 {
        return 0.0;
    }
    let (cx, cy) = (w as f64 * 0.5, h as f64 * 0.5);
    let mut ink: Vec<(f64, f64)> = Vec::new();
    // The dark borders of a copy have a tilt of their own.
    for y in h / 50..h - h / 50 {
        for x in w / 50..w - w / 50 {
            if gray.get(x, y) < 128 {
                ink.push((x as f64 - cx, y as f64 - cy));
            }
        }
    }
    if ink.len() < 500 {
        return 0.0;
    }
    let skip = ink.len() / 120_000 + 1;
    let ink: Vec<(f64, f64)> = ink.into_iter().step_by(skip).collect();
    let reach = cx.hypot(cy) + 2.0;
    let score = |deg: f64| {
        let (s, c) = deg.to_radians().sin_cos();
        let mut rows = vec![0f64; (reach * 2.0) as usize + 3];
        let mut cols = rows.clone();
        for (x, y) in &ink {
            for (set, at) in [(&mut rows, y * c - x * s), (&mut cols, x * c + y * s)] {
                let at = at + reach;
                let i = at.floor();
                set[i as usize] += 1.0 - (at - i);
                set[i as usize + 1] += at - i;
            }
        }
        rows.iter().chain(&cols).map(|v| v * v).sum::<f64>()
    };
    let mut best = (score(0.0), 0.0);
    let straight = best.0;
    let look = |mid: f64, reach: f64, step: f64, best: &mut (f64, f64)| {
        let n = (reach / step).round() as i32;
        for i in -n..=n {
            let a = mid + i as f64 * step;
            if a.abs() <= most {
                let v = score(a);
                if v > best.0 {
                    *best = (v, a);
                }
            }
        }
    };
    look(0.0, 1.5, 0.1, &mut best);
    if rough.abs() > 1.0 {
        look(rough, 0.6, 0.1, &mut best);
    }
    let mid = best.1;
    look(mid, 0.08, 0.02, &mut best);
    // Turning a sheet blurs it a little: not for nothing.
    if best.1.abs() < 0.08 || best.0 < straight * 1.01 {
        return 0.0;
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_tilts_are_seen_and_straight_sheets_left_alone() {
        for want in [0.0, 0.45, -0.6, 1.2, -3.4] {
            let mut g = GrayImage::new(1200, 900, 255);
            let t = f64::to_radians(want);
            for (x0, y0, x1, y1) in [(-400.0, -300.0, 400.0, -300.0), (-400.0, 300.0, 400.0, 300.0), (-400.0, -300.0, -400.0, 300.0), (400.0, -300.0, 400.0, 300.0), (50.0, -300.0, 50.0, 300.0)] {
                for i in 0..=1600 {
                    let f = i as f64 / 1600.0;
                    let (x, y) = (x0 + (x1 - x0) * f, y0 + (y1 - y0) * f);
                    let (u, v) = (600.0 + x * t.cos() - y * t.sin(), 450.0 + x * t.sin() + y * t.cos());
                    for d in 0..3 {
                        g.set(u as usize + d, v as usize, 0);
                        g.set(u as usize, v as usize + d, 0);
                    }
                }
            }
            let got = tilt(&g, if f64::abs(want) > 1.0 { want + 0.3 } else { 0.0 }, 7.0);
            assert!((got - want).abs() <= 0.05, "{want}: {got}");
        }
    }
}