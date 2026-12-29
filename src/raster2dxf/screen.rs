// SPDX-License-Identifier: GPL-3.0-only
//! Areas filled with dots: the dots go, the lines drawn over them stay.

use crate::raster2dxf::preprocess::GrayImage;

const T: usize = 16;

/// The sheet without its dotted areas, or `None` if it has none.
pub fn lift(g: &GrayImage) -> Option<GrayImage> {
    let (w, h) = (g.w, g.h);
    let (tw, th) = (w / T, h / T);
    if tw < 4 || th < 4 {
        return None;
    }
    let ink: Vec<bool> = (0..w * h).map(|i| g.get(i % w, i / w) < 150).collect();
    // The paper between the dots is grey.
    let dark: Vec<bool> = (0..w * h).map(|i| g.get(i % w, i / w) < 185).collect();
    // Dots change from ink to paper all the time, both ways.
    let mut tile = vec![[0f64; 3]; tw * th];
    for y in 0..th * T - 1 {
        for x in 0..tw * T - 1 {
            let c = &mut tile[(y / T) * tw + x / T];
            let i = y * w + x;
            c[0] += f64::from(u8::from(dark[i]));
            c[1] += f64::from(u8::from(dark[i] != dark[i + 1]));
            c[2] += f64::from(u8::from(dark[i] != dark[i + w]));
        }
    }
    let n = (T * T) as f64;
    let dotted: Vec<bool> = tile.iter().map(|c| c[0] / n > 0.08 && c[1] / n > 0.22 && c[2] / n > 0.18).collect();
    // Most of the neighbours too: letters and crossings are small.
    let count = |set: &[bool], x: usize, y: usize, r: usize| {
        let (x0, x1, y0, y1) = (x.saturating_sub(r), (x + r).min(tw - 1), y.saturating_sub(r), (y + r).min(th - 1));
        let on = (y0..=y1).flat_map(|v| (x0..=x1).map(move |u| (u, v))).filter(|(u, v)| set[v * tw + u]).count();
        (on, (x1 + 1 - x0) * (y1 + 1 - y0))
    };
    let core: Vec<bool> = (0..tw * th)
        .map(|i| {
            let (on, all) = count(&dotted, i % tw, i / tw, 2);
            on * 10 >= all * 7
        })
        .collect();
    if core.iter().filter(|c| **c).count() < 20 {
        return None;
    }
    let zone: Vec<bool> = (0..tw * th).map(|i| count(&core, i % tw, i / tw, 3).0 > 0).collect();
    let ways: Vec<(f64, f64)> = (0..24).map(|i| (i as f64 * 7.5).to_radians().sin_cos()).collect();
    let on = |x: f64, y: f64| {
        let (x, y) = (x.round(), y.round());
        x >= 0.0 && y >= 0.0 && x < w as f64 && y < h as f64 && ink[y as usize * w + x as usize]
    };
    // A line has ink one way for long; dots do not.
    const L: i32 = 30;
    let mut out = g.clone();
    let mut held = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            if !zone[(y / T).min(th - 1) * tw + (x / T).min(tw - 1)] {
                held[y * w + x] = true;
                continue;
            }
            if !ink[y * w + x] {
                continue;
            }
            held[y * w + x] = ways.iter().any(|(s, c)| {
                [-L, -L / 2, 0].iter().any(|from| {
                    let mut miss = 0;
                    (0..=L).all(|i| {
                        let t = f64::from(from + i);
                        miss += i32::from(!on(x as f64 + c * t, y as f64 + s * t));
                        miss <= 2
                    })
                })
            });
        }
    }
    for y in 0..h {
        for x in 0..w {
            if held[y * w + x] {
                continue;
            }
            // The soft edge of a line that stays.
            let edge = (y.saturating_sub(1)..=(y + 1).min(h - 1))
                .any(|v| (x.saturating_sub(1)..=(x + 1).min(w - 1)).any(|u| held[v * w + u] && ink[v * w + u]));
            if !edge || ink[y * w + x] {
                out.set(x, y, 255);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dots_go_and_the_lines_over_them_stay() {
        let mut g = GrayImage::new(500, 400, 255);
        let mut r = 7u32;
        for y in 60..340 {
            for x in 60..440 {
                r = r.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                if (r >> 16) % 100 < 35 {
                    g.set(x, y, 0);
                }
            }
        }
        for x in 60..440 {
            for y in 198..202 {
                g.set(x, y, 0);
            }
        }
        let out = lift(&g).expect("dotted");
        let dark = |y0: usize, y1: usize| (y0..y1).flat_map(|y| (80..420).map(move |x| (x, y))).filter(|(x, y)| out.get(*x, *y) < 128).count();
        assert!(dark(198, 202) > 4 * 340 * 95 / 100);
        assert!(dark(90, 180) < 90 * 340 / 100, "{}", dark(90, 180));
        // A drawing without dots is left alone.
        let mut plain = GrayImage::new(500, 400, 255);
        for i in 0..400 {
            for k in 0..20 {
                plain.set((i + k * 22) % 500, i, 0);
            }
        }
        assert!(lift(&plain).is_none());
    }
}