// SPDX-License-Identifier: GPL-3.0-only
//! Areas shaded in grey: the grey and its grain go, the lines on it stay.

use crate::raster2dxf::preprocess::{box_blur_gray, connected_components_8, morph_dilate_box, morph_erode_box, GrayImage};

/// Half the side of the window that tells a shade from a stroke.
const R: usize = 10;

/// The sheet with its shaded areas as white as the rest, or `None` without any.
pub fn lift(g: &GrayImage) -> Option<GrayImage> {
    let (w, h) = (g.w, g.h);
    if w < 200 || h < 200 {
        return None;
    }
    let mut hist = [0usize; 256];
    for v in &g.data {
        hist[*v as usize] += 1;
    }
    let rank = |f: f64| {
        let mut sum = 0;
        (0..256).find(|i| {
            sum += hist[*i];
            sum as f64 >= f * (w * h) as f64
        })
        .unwrap_or(255) as f64
    };
    // The paper is the commonest light tone, ink the darkest there is.
    let black = rank(0.002).min(120.0);
    let from = (black + 60.0) as usize;
    let paper = (from..256).max_by_key(|i| hist[i.saturating_sub(3)..(i + 4).min(256)].iter().sum::<usize>())? as f64;
    if paper - black < 80.0 {
        return None;
    }
    // Without its strokes, what is left is the tone of the ground.
    let soft = box_blur_gray(g, 1);
    let ground = box_blur_gray(&morph_erode_box(&morph_dilate_box(&soft, R), R), 2);
    let tone = |i: usize| (f64::from(ground.data[i]) - black) / (paper - black);
    let grey: Vec<u8> = (0..w * h).map(|i| if (0.3..0.84).contains(&tone(i)) { 255 } else { 0 }).collect();
    // Wide areas only, away from the edge of the sheet: not a filled wall, nor
    // the shadow of the scanner.
    let core = morph_erode_box(&GrayImage { w, h, data: grey.clone() }, 24);
    let (label, stats) = connected_components_8(&grey, w, h);
    let mut wide = vec![0usize; stats.len()];
    let mut edge = vec![0usize; stats.len()];
    for i in 0..w * h {
        wide[label[i] as usize] += usize::from(core.data[i] > 0);
        let (x, y) = (i % w, i / w);
        edge[label[i] as usize] += usize::from(x < 3 || y < 3 || x + 3 >= w || y + 3 >= h);
    }
    let mut out = g.clone();
    let mut any = false;
    for (n, st) in stats.iter().enumerate().skip(1) {
        if wide[n] < w * h / 1000 || edge[n] > (w + h) / 10 {
            continue;
        }
        let of: Vec<usize> = (0..w * h).filter(|i| label[*i] as usize == n).collect();
        let deep = |i: usize| f64::from(ground.data[i]) - f64::from(soft.data[i]);
        let mut d: Vec<f64> = of.iter().map(|i| deep(*i)).collect();
        d.sort_by(f64::total_cmp);
        let at = |f: f64| d[((d.len() - 1) as f64 * f) as usize];
        // The grain goes this deep; strokes go much deeper.
        let (mid, low) = (at(0.5), at(0.16));
        let (grain, ink) = (mid + (mid - low).max(2.0) * 3.0, at(0.995));
        if ink < grain * 1.4 || ink - grain < 15.0 || st.area < 400 {
            continue;
        }
        any = true;
        let full = grain + (ink - grain) * 0.75;
        for i in of {
            // The blur flattens a stroke: its own tone counts too.
            let own = f64::from(ground.data[i]) - f64::from(g.data[i]);
            let dark = if deep(i) <= grain { 0.0 } else { ((deep(i).max(own) - grain * 0.7) / (full - grain * 0.7)).clamp(0.0, 1.0) };
            out.data[i] = (paper - dark * (paper - black)).round() as u8;
        }
    }
    any.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(shaded: bool) -> GrayImage {
        let mut g = GrayImage::new(600, 500, 215);
        let mut r = 7u32;
        for y in 100..300 {
            for x in 100..400 {
                r = r.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                if shaded {
                    g.set(x, y, 145 + ((r >> 16) % 28) as u8);
                }
            }
        }
        for x in 100..400 {
            for y in [100, 101, 102, 200, 201, 202, 400, 401, 402] {
                g.set(x, y, 70);
            }
        }
        g
    }

    #[test]
    fn the_shade_goes_and_the_lines_on_it_stay() {
        let out = lift(&sheet(true)).expect("shaded");
        let dark = |y0: usize, y1: usize| (y0..y1).flat_map(|y| (110..390).map(move |x| (x, y))).filter(|(x, y)| out.get(*x, *y) < 150).count();
        assert!(dark(200, 203) >= 280 * 3 * 95 / 100, "{}", dark(200, 203));
        assert!(dark(110, 190) < 40, "{}", dark(110, 190));
        assert_eq!(dark(400, 403), 280 * 3);
    }

    #[test]
    fn a_white_sheet_and_a_filled_wall_are_left_alone() {
        assert!(lift(&sheet(false)).is_none());
        let mut g = sheet(false);
        for y in 300..330 {
            for x in 50..550 {
                g.set(x, y, 140);
            }
        }
        assert!(lift(&g).is_none());
    }
}