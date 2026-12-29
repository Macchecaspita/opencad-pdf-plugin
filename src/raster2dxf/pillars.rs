// SPDX-License-Identifier: GPL-3.0-only
//! Pillars and flues: small boxes with a cross, or a diagonal, inside. The
//! cross is a sign, not a line of the building, and among the faces of a wall
//! it looks like the glass of a window: it is wiped off, the box stays.

use crate::raster2dxf::preprocess::GrayImage;

const LEAST: usize = 14;
const MOST: usize = 46;

/// Wipe the signs inside the boxes. Returns the boxes: left, top, right, bottom.
pub fn clear(g: &mut GrayImage) -> Vec<[f64; 4]> {
    let (w, h) = (g.w, g.h);
    if w < 80 || h < 80 {
        return Vec::new();
    }
    let ink: Vec<bool> = g.data.iter().map(|v| *v < 150).collect();
    // One pixel of play on each side: strokes are not quite straight.
    let mut fat = vec![false; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            fat[y * w + x] = (y - 1..=y + 1).any(|v| ink[v * w + x - 1..=v * w + x + 1].iter().any(|i| *i));
        }
    }
    let sums = |m: &[bool], across: bool| -> Vec<u32> {
        let mut s = vec![0u32; w * h];
        for y in 0..h {
            for x in 0..w {
                let before = if across { if x > 0 { s[y * w + x - 1] } else { 0 } } else if y > 0 { s[(y - 1) * w + x] } else { 0 };
                s[y * w + x] = before + u32::from(m[y * w + x]);
            }
        }
        s
    };
    let (row, col) = (sums(&fat, true), sums(&fat, false));
    let (raw_row, raw_col) = (sums(&ink, true), sums(&ink, false));
    let level = |s: &[u32], y: usize, a: usize, b: usize| (s[y * w + b] - s[y * w + a]) as f64 / (b - a) as f64;
    let upright = |s: &[u32], x: usize, a: usize, b: usize| (s[b * w + x] - s[a * w + x]) as f64 / (b - a) as f64;
    let mut found: Vec<(f64, [usize; 4])> = Vec::new();
    for y in 8..h - MOST - 8 {
        for x in 8..w - MOST - 8 {
            if !fat[y * w + x] || level(&row, y, x, x + LEAST) < 0.95 || upright(&col, x, y, y + LEAST) < 0.95 {
                continue;
            }
            for bw in LEAST..=MOST {
                let r = x + bw;
                if level(&row, y, x, r) < 0.95 {
                    break;
                }
                if upright(&col, r, y, y + LEAST) < 0.95 {
                    continue;
                }
                for bh in (bw * 3 / 4).max(LEAST)..=(bw * 4 / 3).min(MOST) {
                    let b = y + bh;
                    if upright(&col, x, y, b) < 0.95 || upright(&col, r, y, b) < 0.95 {
                        break;
                    }
                    if level(&row, b, x, r) < 0.95 {
                        continue;
                    }
                    let (mx, my) = (x + bw / 2, y + bh / 2);
                    // The four cells, clear of the strokes around them.
                    let cells = [(1, 1), (3, 1), (1, 3), (3, 3)].map(|(i, j)| {
                        let (cx, cy) = (x + bw * i / 4, y + bh * j / 4);
                        let p = (bw.min(bh) / 14).max(1);
                        let n = (cy - p..=cy + p).flat_map(|v| (cx - p..=cx + p).map(move |u| (u, v))).filter(|(u, v)| ink[v * w + u]).count();
                        n as f64 / ((2 * p + 1) * (2 * p + 1)) as f64
                    });
                    let mid = |c: usize, f: &dyn Fn(usize) -> f64| (c - 2..=c + 2).map(f).fold(0.0, f64::max);
                    let cross = bw.min(bh) >= 16
                        && mid(mx, &|c| upright(&col, c, y, b)) >= 0.95
                        && mid(my, &|c| level(&row, c, x, r)) >= 0.95
                        && cells.iter().filter(|c| **c <= 0.35).count() >= 3
                        && cells.iter().sum::<f64>() <= 1.4;
                    let along = |down: bool| {
                        (2..=18)
                            .filter(|i| {
                                let u = x + bw * i / 20;
                                let v = if down { y + bh * i / 20 } else { b - bh * i / 20 };
                                fat[v * w + u]
                            })
                            .count()
                            >= 16
                    };
                    // One diagonal, the other half empty.
                    let slash = (along(true) || along(false)) && {
                        let inside: usize = (y + 4..b - 3).map(|v| (x + 4..r - 3).filter(|u| ink[v * w + u]).count()).sum();
                        let part = inside as f64 / ((bw - 7) * (bh - 7)) as f64;
                        (0.12..=0.62).contains(&part)
                    };
                    if !(cross || slash) {
                        continue;
                    }
                    // A grid goes on past the box, a sign does not.
                    let past = |u: usize, v: usize, tall: bool| {
                        (0..5).filter(|i| if tall { ink[(v + i) * w + u] } else { ink[v * w + u + i] }).count() >= 4
                    };
                    let out = [
                        (mx - 2..=mx + 2).any(|u| past(u, y - 8, true)),
                        (mx - 2..=mx + 2).any(|u| past(u, b + 4, true)),
                        (my - 2..=my + 2).any(|v| past(x - 8, v, false)),
                        (my - 2..=my + 2).any(|v| past(r + 4, v, false)),
                    ];
                    if out.iter().filter(|o| **o).count() >= 2 {
                        continue;
                    }
                    // On the middle of its strokes.
                    let on = level(&raw_row, y, x, r) + level(&raw_row, b, x, r) + upright(&raw_col, x, y, b) + upright(&raw_col, r, y, b);
                    if on < 2.9 {
                        continue;
                    }
                    found.push((on + if cross { 0.5 } else { 0.0 } + (bw + bh) as f64 * 0.004, [x, y, r, b]));
                }
            }
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<[usize; 4]> = Vec::new();
    for (_, c) in found {
        if out.iter().all(|o| c[2] <= o[0] + 3 || c[0] + 3 >= o[2] || c[3] <= o[1] + 3 || c[1] + 3 >= o[3]) {
            out.push(c);
        }
    }
    // Many alike are a pattern, not pillars.
    if out.len() > 60 {
        return Vec::new();
    }
    for c in &out {
        for y in c[1] + 3..c[3] - 2 {
            for x in c[0] + 3..c[2] - 2 {
                g.set(x, y, 255);
            }
        }
    }
    out.into_iter().map(|c| c.map(|v| v as f64)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(g: &mut GrayImage, x0: usize, y0: usize, x1: usize, y1: usize) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                g.set(x, y, 10);
            }
        }
    }

    #[test]
    fn the_cross_goes_and_the_box_stays() {
        let mut g = GrayImage::new(300, 200, 255);
        // In a wall, between its faces.
        bar(&mut g, 20, 60, 280, 62);
        bar(&mut g, 20, 84, 280, 86);
        for x in [100, 111, 122] {
            bar(&mut g, x, 60, x + 2, 86);
        }
        bar(&mut g, 100, 72, 124, 74);
        // A table of cells is no pillar.
        for i in 0..5 {
            bar(&mut g, 200, 110 + i * 14, 256, 111 + i * 14);
            bar(&mut g, 200 + i * 14, 110, 201 + i * 14, 166);
        }
        let before = g.clone();
        let found = clear(&mut g);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(g.get(112, 73) == 255 && g.get(112, 66) == 255);
        assert!(g.get(101, 73) < 50 && g.get(123, 73) < 50 && g.get(112, 61) < 50);
        assert!((100..200).all(|y| (190..270).all(|x| g.get(x, y) == before.get(x, y))));
    }
}