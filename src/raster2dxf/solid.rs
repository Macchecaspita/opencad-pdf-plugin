//! Walls filled in black: only their outline is kept, as if they had been
//! drawn with two faces, so that the steps that follow see walls.

use crate::raster2dxf::preprocess::GrayImage;

/// Erosion (`all`) or dilation of a mask by a square of side `2 * r + 1`.
fn square(m: &[bool], w: usize, h: usize, r: usize, all: bool) -> Vec<bool> {
    let line = |src: &[bool], n: usize, at: &dyn Fn(usize) -> usize, out: &mut [bool]| {
        let mut sum = vec![0u32; n + 1];
        for i in 0..n {
            sum[i + 1] = sum[i] + u32::from(src[at(i)]);
        }
        for i in 0..n {
            let (a, b) = (i.saturating_sub(r), (i + r + 1).min(n));
            let on = sum[b] - sum[a];
            out[at(i)] = if all { on as usize == b - a } else { on > 0 };
        }
    };
    let (mut half, mut out) = (vec![false; w * h], vec![false; w * h]);
    for y in 0..h {
        line(m, w, &|x| y * w + x, &mut half);
    }
    for x in 0..w {
        line(&half, h, &|y| y * w + x, &mut out);
    }
    out
}

/// Thickness of the ink at each pixel: the shorter of the runs through it.
fn thickness(ink: &[bool], w: usize, h: usize) -> Vec<u16> {
    let mut out = vec![u16::MAX; w * h];
    let mut runs = |n: usize, at: &dyn Fn(usize) -> usize| {
        let mut i = 0;
        while i < n {
            let a = i;
            while i < n && ink[at(i)] {
                i += 1;
            }
            for j in a..i {
                out[at(j)] = out[at(j)].min((i - a) as u16);
            }
            i += 1;
        }
    };
    for y in 0..h {
        runs(w, &|x| y * w + x);
    }
    for x in 0..w {
        runs(h, &|y| y * w + x);
    }
    out
}

/// The sheet with its filled walls turned into outlines, or `None` if it has
/// none. `texts` are the boxes of the writing, left as it is.
pub fn outline(gray: &GrayImage, texts: &[[f64; 4]]) -> Option<GrayImage> {
    let (w, h) = (gray.w, gray.h);
    if w < 50 || h < 50 {
        return None;
    }
    let ink: Vec<bool> = (0..w * h).map(|i| gray.get(i % w, i / w) < 128).collect();
    let thick = thickness(&ink, w, h);
    // How much line there is of each thickness.
    let mut length = [0f64; 64];
    for (i, t) in thick.iter().enumerate().filter(|(i, _)| ink[*i]) {
        let _ = i;
        length[(*t as usize).min(63)] += 1.0 / *t as f64;
    }
    let total: f64 = length.iter().sum();
    let mut sum = 0.0;
    let thin = (1..64).find(|&t| {
        sum += length[t];
        sum >= total * 0.35
    })? as f64;
    // Thicker than any pen of a sheet with such thin lines.
    let least = (thin * 4.5).max(8.0);
    let r = ((least - 1.0) * 0.5).floor() as usize;
    let mut full = square(&square(&ink, w, h, r, true), w, h, r, false);

    // Pieces of filled ink, without letters and the dark borders of a copy.
    let mut seen = vec![false; w * h];
    let mut line = 0.0;
    for s in 0..w * h {
        if !full[s] || seen[s] {
            continue;
        }
        seen[s] = true;
        let mut set = vec![s];
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
        let mut i = 0;
        while i < set.len() {
            let (x, y) = (set[i] % w, set[i] / w);
            i += 1;
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            for (nx, ny) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                if nx < w && ny < h && full[ny * w + nx] && !seen[ny * w + nx] {
                    seen[ny * w + nx] = true;
                    set.push(ny * w + nx);
                }
            }
        }
        let word = texts.iter().any(|t| {
            x0 as f64 >= t[0] - 4.0 && x1 as f64 <= t[2] + 4.0 && y0 as f64 >= t[1] - 4.0 && y1 as f64 <= t[3] + 4.0
        });
        let border = x0 <= 2 || y0 <= 2 || x1 + 3 >= w || y1 + 3 >= h;
        let long = (x1 - x0).max(y1 - y0) as f64;
        if word || border || long < least * 2.0 {
            for i in set {
                full[i] = false;
            }
        } else {
            let mean = set.iter().map(|i| thick[*i] as f64).sum::<f64>() / set.len() as f64;
            line += set.len() as f64 / mean.max(1.0);
        }
    }
    if line < w.max(h) as f64 * 0.6 {
        return None;
    }

    // Thick lines in pairs are the two faces of a wall, not walls themselves.
    let (mut all, mut paired) = (0usize, 0usize);
    let mut across = |n: usize, at: &dyn Fn(usize) -> usize| {
        let mut last: Option<(usize, usize, bool)> = None;
        let mut i = 0;
        while i < n {
            if !full[at(i)] {
                i += 1;
                continue;
            }
            let a = i;
            while i < n && full[at(i)] {
                i += 1;
            }
            if i - a > 60.max(n / 20) {
                last = None;
                continue;
            }
            all += 1;
            let near = last.filter(|l| a - l.1 <= 6 * (i - a).min(l.1 - l.0));
            if let Some(l) = near {
                paired += 1 + usize::from(!l.2);
            }
            last = Some((a, i, near.is_some()));
        }
    };
    for y in (0..h).step_by(5) {
        across(w, &|x| y * w + x);
    }
    for x in (0..w).step_by(5) {
        across(h, &|y| y * w + x);
    }
    if paired * 2 > all {
        return None;
    }

    // The outline, as thick as the pen of a wall and centred on the edge.
    let mut widths: Vec<u16> = (0..w * h).filter(|&i| full[i]).map(|i| thick[i]).collect();
    let tenth = widths.len() / 10;
    let slim = *widths.select_nth_unstable(tenth).1 as f64;
    let half = ((thin * 1.4).min((slim - 3.0) * 0.5).max(1.0)).round() as usize;
    let (outer, inner) = (square(&full, w, h, half, false), square(&full, w, h, half, true));
    let mut out = gray.clone();
    for i in 0..w * h {
        if inner[i] {
            out.set(i % w, i / w, 255);
        } else if outer[i] {
            out.set(i % w, i / w, 0);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(g: &mut GrayImage, x0: usize, y0: usize, x1: usize, y1: usize) {
        for y in y0..y1 {
            for x in x0..x1 {
                g.set(x, y, 0);
            }
        }
    }

    #[test]
    fn filled_walls_become_two_faces_and_thin_lines_stay() {
        let mut g = GrayImage::new(800, 600, 255);
        for (x0, y0, x1, y1) in [(100, 100, 700, 124), (100, 476, 700, 500), (100, 100, 124, 500), (676, 100, 700, 500), (400, 124, 412, 476)] {
            fill(&mut g, x0, y0, x1, y1);
        }
        for i in 0..10 {
            fill(&mut g, 100, 20 + i * 6, 700, 22 + i * 6);
        }
        let o = outline(&g, &[]).unwrap();
        assert_eq!((o.get(300, 112), o.get(300, 100), o.get(300, 123)), (255, 0, 0));
        assert_eq!((o.get(406, 300), o.get(400, 300), o.get(411, 300)), (255, 0, 0));
        assert_eq!((o.get(300, 21), o.get(300, 23)), (0, 255));
    }

    #[test]
    fn walls_with_two_faces_are_left_alone() {
        let mut g = GrayImage::new(800, 600, 255);
        for y in [100, 130, 470, 500] {
            fill(&mut g, 100, y, 700, y + 9);
        }
        for i in 0..20 {
            fill(&mut g, 100, 200 + i * 6, 700, 202 + i * 6);
        }
        assert!(outline(&g, &[]).is_none());
    }
}