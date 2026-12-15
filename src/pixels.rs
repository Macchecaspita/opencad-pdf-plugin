//! Pixel-level work for "make a colour transparent", on plain RGBA8 buffers.
//!
//! Decoding and encoding files happen in `commands.rs` (with the `image`
//! crate); everything here is host-free and unit-tested on its own.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// An RGBA8 picture: `w × h` pixels, row 0 at the top, 4 bytes per pixel.
pub struct Rgba<'a> {
    pub w: u32,
    pub h: u32,
    pub px: &'a mut [u8],
}

impl Rgba<'_> {
    fn idx(&self, x: u32, y: u32) -> usize {
        (y as usize * self.w as usize + x as usize) * 4
    }

    pub fn get(&self, x: u32, y: u32) -> [u8; 4] {
        let i = self.idx(x, y);
        [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]]
    }
}

/// The file pixel under a point of the image frame.
///
/// `a`, `b` are frame pixel coordinates (origin at the insertion corner,
/// bottom-left, `b` upwards) for a frame of `fw × fh` pixels; the file is
/// `w × h` pixels with row 0 at the top. The two sizes normally match, but a
/// frame stretched to another pixel count still maps proportionally.
pub fn file_pixel(a: f64, b: f64, fw: f64, fh: f64, w: u32, h: u32) -> Option<(u32, u32)> {
    if !(a.is_finite() && b.is_finite()) || fw <= 0.0 || fh <= 0.0 || w == 0 || h == 0 {
        return None;
    }
    let (u, v) = (a / fw, b / fh);
    if !(-1e-9..=1.0 + 1e-9).contains(&u) || !(-1e-9..=1.0 + 1e-9).contains(&v) {
        return None;
    }
    let x = ((u * w as f64).floor() as i64).clamp(0, w as i64 - 1) as u32;
    let row_from_bottom = ((v * h as f64).floor() as i64).clamp(0, h as i64 - 1) as u32;
    Some((x, h - 1 - row_from_bottom))
}

/// Whether `c` is within `tol` (0–255, largest channel difference) of `key`.
pub fn close(c: [u8; 4], key: [u8; 3], tol: u8) -> bool {
    c[0].abs_diff(key[0]) <= tol && c[1].abs_diff(key[1]) <= tol && c[2].abs_diff(key[2]) <= tol
}

/// Tolerance in percent (0–100) → channel difference (0–255).
pub fn tol_from_percent(p: f64) -> u8 {
    (p.clamp(0.0, 100.0) * 255.0 / 100.0).round() as u8
}

/// Make transparent every pixel whose colour is within `tol` of `key`:
/// all of them, or — `contiguous` — only those connected (4-neighbours) to
/// the seed pixel. Already transparent pixels stay transparent and do not
/// carry the fill across. Colour channels are kept, only alpha changes, so
/// turning transparency off shows the picture as it was. Returns how many
/// pixels changed.
pub fn make_transparent(img: &mut Rgba, key: [u8; 3], tol: u8, contiguous: Option<(u32, u32)>) -> usize {
    let mut changed = 0;
    match contiguous {
        None => {
            for p in img.px.chunks_exact_mut(4) {
                if p[3] != 0 && close([p[0], p[1], p[2], p[3]], key, tol) {
                    p[3] = 0;
                    changed += 1;
                }
            }
        }
        Some((sx, sy)) => {
            if sx >= img.w || sy >= img.h {
                return 0;
            }
            let (w, h) = (img.w as usize, img.h as usize);
            let mut seen = vec![false; w * h];
            let mut queue = VecDeque::from([(sx, sy)]);
            seen[sy as usize * w + sx as usize] = true;
            while let Some((x, y)) = queue.pop_front() {
                let c = img.get(x, y);
                if c[3] == 0 || !close(c, key, tol) {
                    continue;
                }
                let i = img.idx(x, y);
                img.px[i + 3] = 0;
                changed += 1;
                let (x, y) = (x as usize, y as usize);
                let mut push = |nx: usize, ny: usize| {
                    let k = ny * w + nx;
                    if !seen[k] {
                        seen[k] = true;
                        queue.push_back((nx as u32, ny as u32));
                    }
                };
                if x > 0 {
                    push(x - 1, y);
                }
                if x + 1 < w {
                    push(x + 1, y);
                }
                if y > 0 {
                    push(x, y - 1);
                }
                if y + 1 < h {
                    push(x, y + 1);
                }
            }
        }
    }
    changed
}

/// Recolour a scan for the CAD's dark background: the background colour
/// `key` (within `tol`) disappears and everything else takes the colour
/// `ink`, its opacity growing with its distance from `key`. The grey edge of
/// a line (anti-aliasing, JPEG noise) becomes a half-transparent edge in the
/// ink colour instead of a pale halo, so lines stay clean when the CAD
/// shrinks or enlarges the picture. Distances are measured against the
/// farthest colour in the picture (the darkest ink on a white scan); ink
/// reaches full strength at 70% of that distance. Transparent pixels get the
/// ink colour too, so resampling never mixes the old background back in.
/// Returns how many pixels end up fully transparent.
pub fn tint_soft(img: &mut Rgba, key: [u8; 3], tol: u8, ink: [u8; 3]) -> usize {
    let dist = |p: &[u8]| p[0].abs_diff(key[0]).max(p[1].abs_diff(key[1])).max(p[2].abs_diff(key[2]));
    let dmax = img.px.chunks_exact(4).filter(|p| p[3] != 0).map(dist).max().unwrap_or(0);
    let span = (dmax as f64 - tol as f64).max(1.0);
    let mut clear = 0;
    for p in img.px.chunks_exact_mut(4) {
        let a = if p[3] == 0 {
            0
        } else {
            let t = ((dist(p) as f64 - tol as f64) / span).clamp(0.0, 1.0);
            ((t / 0.7).min(1.0) * p[3] as f64).round() as u8
        };
        p[0] = ink[0];
        p[1] = ink[1];
        p[2] = ink[2];
        p[3] = a;
        if a == 0 {
            clear += 1;
        }
    }
    clear
}

/// Bleed the RGB of opaque/semi-opaque pixels into adjacent fully-transparent
/// pixels (`alpha == 0`, keeping `alpha = 0`) for `passes` iterations.
/// Open CAD Studio uploads straight-alpha textures with `FilterMode::Linear`:
/// without RGB bleeding, bilinear sampling mixes the old white/black RGB of
/// `alpha = 0` pixels into stroke edges, causing pale halos on dark viewports.
pub fn bleed_transparent_rgb(img: &mut Rgba, passes: usize) {
    let (w, h) = (img.w as usize, img.h as usize);
    if w == 0 || h == 0 || passes == 0 {
        return;
    }
    let mut valid: Vec<bool> = img.px.chunks_exact(4).map(|p| p[3] > 0).collect();
    let mut updates: Vec<(usize, [u8; 3])> = Vec::new();
    for _ in 0..passes {
        updates.clear();
        for y in 0..h {
            let y0 = y.saturating_sub(1);
            let y1 = (y + 1).min(h - 1);
            for x in 0..w {
                let k = y * w + x;
                if valid[k] {
                    continue;
                }
                let x0 = x.saturating_sub(1);
                let x1 = (x + 1).min(w - 1);
                let (mut sr, mut sg, mut sb, mut n) = (0u32, 0u32, 0u32, 0u32);
                for ny in y0..=y1 {
                    for nx in x0..=x1 {
                        let nk = ny * w + nx;
                        if valid[nk] {
                            let ni = nk * 4;
                            sr += img.px[ni] as u32;
                            sg += img.px[ni + 1] as u32;
                            sb += img.px[ni + 2] as u32;
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    updates.push((k, [(sr / n) as u8, (sg / n) as u8, (sb / n) as u8]));
                }
            }
        }
        if updates.is_empty() {
            break;
        }
        for &(k, rgb) in &updates {
            let i = k * 4;
            img.px[i] = rgb[0];
            img.px[i + 1] = rgb[1];
            img.px[i + 2] = rgb[2];
            valid[k] = true;
        }
    }
}

/// Flatten a transparent RGBA image onto an opaque `bg` colour (`alpha = 255`
/// everywhere), so Open CAD Studio's mipmap generator uses smooth 2×2 box
/// averaging again.
pub fn flatten_onto(img: &mut Rgba, bg: [u8; 3]) {
    let bg_f = [bg[0] as f64, bg[1] as f64, bg[2] as f64];
    for p in img.px.chunks_exact_mut(4) {
        let a = p[3] as f64 / 255.0;
        for c in 0..3 {
            let v = p[c] as f64 * a + bg_f[c] * (1.0 - a);
            p[c] = v.round().clamp(0.0, 255.0) as u8;
        }
        p[3] = 255;
    }
}

/// Detect fine periodic hatch fills (such as cadastral building hatches: thin
/// parallel strokes with frequent transparent gaps) and cap their alpha to
/// their local ink density so Open CAD Studio's max-alpha mipmap builder keeps
/// buildings light grey at zoom-out instead of turning them into solid black
/// blobs, while isolated lines, borders and text stay crisp at full alpha.
pub fn soften_hatches_for_mipmaps(img: &mut Rgba) {
    let (w, h) = (img.w as usize, img.h as usize);
    if w < 12 || h < 12 {
        return;
    }
    let ink: Vec<u8> = img.px.chunks_exact(4).map(|p| u8::from(p[3] >= 64)).collect();
    // 2D integral image (prefix sum) of `ink` for O(1) window density queries.
    let iw = w + 1;
    let mut sat = vec![0u32; iw * (h + 1)];
    for y in 0..h {
        let mut row_sum = 0u32;
        let src = y * w;
        let dst = (y + 1) * iw;
        let prev = y * iw;
        for x in 0..w {
            row_sum += ink[src + x] as u32;
            sat[dst + x + 1] = sat[prev + x + 1] + row_sum;
        }
    }
    let r: usize = 5; // 11×11 window
    let win_area = ((2 * r + 1) * (2 * r + 1)) as f64;
    let mut updates: Vec<(usize, u8)> = Vec::new();

    for y in r..(h - r) {
        let y0 = y - r;
        let y1 = y + r;
        let sy0 = y0 * iw;
        let sy1 = (y1 + 1) * iw;
        for x in r..(w - r) {
            let k = y * w + x;
            if ink[k] == 0 {
                continue;
            }
            let x0 = x - r;
            let x1 = x + r;
            let count = sat[sy1 + x1 + 1] + sat[sy0 + x0] - sat[sy0 + x1 + 1] - sat[sy1 + x0];
            let density = count as f64 / win_area;
            // Hatched fills occupy roughly 14%..72% of an 11×11 window.
            if !(0.14..=0.72).contains(&density) {
                continue;
            }
            // Count distinct ink runs along the 40-pixel perimeter of the 11×11 box:
            // a single straight line crosses 2 times, a T-junction 3 times;
            // periodic parallel hatch strokes cross >= 5 times.
            let mut runs = 0u32;
            let mut first = false;
            let mut prev = false;
            let mut step = |px: usize, py: usize, is_first: bool| {
                let on = ink[py * w + px] != 0;
                if is_first {
                    first = on;
                } else if on && !prev {
                    runs += 1;
                }
                prev = on;
            };
            step(x0, y0, true);
            for px in (x0 + 1)..=x1 {
                step(px, y0, false);
            }
            for py in (y0 + 1)..=y1 {
                step(x1, py, false);
            }
            for px in (x0..x1).rev() {
                step(px, y1, false);
            }
            for py in ((y0 + 1)..y1).rev() {
                step(x0, py, false);
            }
            if first && !prev {
                runs += 1;
            }
            if runs >= 5 {
                let cap = (density * 1.15 * 255.0).round().clamp(50.0, 145.0) as u8;
                let cur = img.px[k * 4 + 3];
                if cur > cap {
                    updates.push((k, cap));
                }
            }
        }
    }
    for (k, a) in updates {
        img.px[k * 4 + 3] = a;
    }
}

/// Make transparent every pixel whose colour is within `tol` of `key` and
/// decontaminate anti-aliased edge pixels toward their actual neighbouring
/// foreground ink (never darkening uniform grey fills/hatches into black),
/// then bleed edge RGB into transparent pixels so GPU bilinear filtering
/// leaves no bright/white halo on dark viewports. Returns how many pixels
/// became fully transparent.
pub fn make_transparent_soft(img: &mut Rgba, key: [u8; 3], tol: u8, contiguous: Option<(u32, u32)>) -> usize {
    let (w, h) = (img.w as usize, img.h as usize);
    if w == 0 || h == 0 {
        return 0;
    }
    let mut cleared = vec![false; w * h];
    let mut changed = 0usize;

    match contiguous {
        None => {
            for (k, p) in img.px.chunks_exact_mut(4).enumerate() {
                if p[3] != 0 && close([p[0], p[1], p[2], p[3]], key, tol) {
                    p[3] = 0;
                    cleared[k] = true;
                    changed += 1;
                }
            }
        }
        Some((sx, sy)) => {
            if sx >= img.w || sy >= img.h {
                return 0;
            }
            let mut seen = vec![false; w * h];
            let mut queue = VecDeque::from([(sx, sy)]);
            seen[sy as usize * w + sx as usize] = true;
            while let Some((x, y)) = queue.pop_front() {
                let c = img.get(x, y);
                if c[3] == 0 || !close(c, key, tol) {
                    continue;
                }
                let k = y as usize * w + x as usize;
                img.px[k * 4 + 3] = 0;
                cleared[k] = true;
                changed += 1;
                let (x, y) = (x as usize, y as usize);
                let mut push = |nx: usize, ny: usize| {
                    let nk = ny * w + nx;
                    if !seen[nk] {
                        seen[nk] = true;
                        queue.push_back((nx as u32, ny as u32));
                    }
                };
                if x > 0 {
                    push(x - 1, y);
                }
                if x + 1 < w {
                    push(x + 1, y);
                }
                if y > 0 {
                    push(x, y - 1);
                }
                if y + 1 < h {
                    push(x, y + 1);
                }
            }
        }
    }

    if changed == 0 {
        return 0;
    }

    // Immediate 1-pixel fringe touching the removed background: only
    // decontaminate pixels that are a genuine transition toward a stronger
    // neighbouring ink pixel (never darken uniform grey fills/hatches!).
    let dist = |rgb: [u8; 3]| -> u8 {
        rgb[0].abs_diff(key[0]).max(rgb[1].abs_diff(key[1])).max(rgb[2].abs_diff(key[2]))
    };
    let mut updates: Vec<(usize, [u8; 4])> = Vec::new();
    for y in 0..h {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(h - 1);
        for x in 0..w {
            let k = y * w + x;
            if cleared[k] {
                continue;
            }
            let i = k * 4;
            let a0 = img.px[i + 3];
            if a0 == 0 {
                continue;
            }
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            let mut touches_bg = false;
            let self_rgb = [img.px[i], img.px[i + 1], img.px[i + 2]];
            let d_self = dist(self_rgb);
            let mut best_d = d_self;
            let mut best_rgb = self_rgb;
            for ny in y0..=y1 {
                for nx in x0..=x1 {
                    let nk = ny * w + nx;
                    if cleared[nk] {
                        touches_bg = true;
                    } else {
                        let ni = nk * 4;
                        if img.px[ni + 3] > 0 {
                            let nrgb = [img.px[ni], img.px[ni + 1], img.px[ni + 2]];
                            let nd = dist(nrgb);
                            if nd > best_d {
                                best_d = nd;
                                best_rgb = nrgb;
                            }
                        }
                    }
                }
            }
            if !touches_bg {
                continue;
            }
            // Only treat as an anti-aliased fringe pixel when a neighbouring
            // foreground pixel is clearly farther from `key` than this pixel.
            if best_d > d_self.saturating_add(20) {
                let t = ((d_self as f64 - tol as f64 * 0.5) / (best_d as f64 - tol as f64 * 0.5).max(1.0)).clamp(0.0, 1.0);
                let na = (t * a0 as f64).round().clamp(0.0, 255.0) as u8;
                if na == 0 {
                    changed += 1;
                }
                updates.push((k, [best_rgb[0], best_rgb[1], best_rgb[2], na]));
            }
        }
    }
    for (k, px) in updates {
        let i = k * 4;
        img.px[i..i + 4].copy_from_slice(&px);
    }

    // Bleed neighbouring foreground RGB into transparent pixels so GPU
    // bilinear filtering never mixes the old background colour back in.
    bleed_transparent_rgb(img, 2);
    changed
}

/// If a PDF painted its own opaque white sheet rectangle (common in CAD exports),
/// detect it from the page border and remove it with soft colour decontamination
/// so `transparent_bg` works cleanly on every PDF.
pub fn strip_opaque_white_sheet(img: &mut Rgba) -> bool {
    let (w, h) = (img.w, img.h);
    if w < 4 || h < 4 {
        return false;
    }
    let step_x = (w / 64).max(1);
    let step_y = (h / 64).max(1);
    let mut total = 0usize;
    let mut near_white = 0usize;
    let mut check = |x: u32, y: u32| -> bool {
        let p = img.get(x, y);
        if p[3] < 250 {
            return false; // already has transparency
        }
        total += 1;
        if p[0] >= 245 && p[1] >= 245 && p[2] >= 245 {
            near_white += 1;
        }
        true
    };
    let mut x = 0;
    while x < w {
        if !check(x, 0) || !check(x, h - 1) {
            return false;
        }
        x += step_x;
    }
    let mut y = 0;
    while y < h {
        if !check(0, y) || !check(w - 1, y) {
            return false;
        }
        y += step_y;
    }
    if total == 0 || near_white * 10 < total * 9 {
        return false;
    }
    make_transparent_soft(img, [255, 255, 255], 12, None) > 0
}

fn rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= f32::EPSILON {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } / 6.0;
    (h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    if s <= f32::EPSILON {
        return [l, l, l];
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let ch = |t: f32| {
        let t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [ch(h + 1.0 / 3.0), ch(h), ch(h - 1.0 / 3.0)]
}

/// Adapt colours for a dark CAD viewport: invert HSL lightness (plus a small
/// lift so dark greys read cleanly, matching Open CAD Studio's own PDF underlay
/// adjustment) while preserving hue and saturation — black lines become white,
/// red stays red, blue stays blue.
pub fn invert_for_dark_bg(img: &mut Rgba) {
    for p in img.px.chunks_exact_mut(4) {
        if p[3] == 0 {
            continue;
        }
        let (h, s, l) = rgb_to_hsl(p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
        let l2 = (1.0 - l + 20.0 / 255.0).min(1.0);
        let [r, g, b] = hsl_to_rgb(h, s, l2);
        p[0] = (r * 255.0).round().clamp(0.0, 255.0) as u8;
        p[1] = (g * 255.0).round().clamp(0.0, 255.0) as u8;
        p[2] = (b * 255.0).round().clamp(0.0, 255.0) as u8;
    }
}

/// Strengthen thin hairline strokes so 0.05–0.13 mm CAD lines stay readable
/// when zoomed out, without bloating text:
/// - on transparent images: boosts partial alpha coverage (`a^0.55`);
/// - on opaque images: deepens faint ink contrast against the paper lightness
///   (preserving hue and saturation).
pub fn boost_thin_lines(img: &mut Rgba) {
    let has_alpha = img.px.chunks_exact(4).any(|p| p[3] < 255);
    if has_alpha {
        let mut lut = [0u8; 256];
        for (i, slot) in lut.iter_mut().enumerate() {
            *slot = if i == 0 {
                0
            } else if i == 255 {
                255
            } else {
                ((i as f64 / 255.0).powf(0.55) * 255.0).round().clamp(1.0, 255.0) as u8
            };
        }
        for p in img.px.chunks_exact_mut(4) {
            p[3] = lut[p[3] as usize];
        }
    } else {
        // Estimate whether the opaque sheet is light or dark from a quick sample.
        let step = (img.px.len() / 4 / 4096).max(1);
        let (mut sum, mut count) = (0u64, 0u64);
        for p in img.px.chunks_exact(4).step_by(step) {
            sum += (p[0] as u64 * 3 + p[1] as u64 * 6 + p[2] as u64) / 10;
            count += 1;
        }
        let light_bg = count == 0 || sum / count >= 128;
        for p in img.px.chunks_exact_mut(4) {
            let (h, s, l) = rgb_to_hsl(p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
            let l2 = if light_bg {
                let ink = (1.0 - l).clamp(0.0, 1.0);
                1.0 - ink.powf(0.62)
            } else {
                l.clamp(0.0, 1.0).powf(0.62)
            };
            let [r, g, b] = hsl_to_rgb(h, s, l2);
            p[0] = (r * 255.0).round().clamp(0.0, 255.0) as u8;
            p[1] = (g * 255.0).round().clamp(0.0, 255.0) as u8;
            p[2] = (b * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Auto-levels cleanup for scanned pages (yellowed paper, faded ink): stretches
/// the 0.5%..96% luminance percentiles to 0..255 so the paper becomes clean
/// white and ink becomes crisp dark. Returns `true` if levels changed.
pub fn clean_scan_levels(img: &mut Rgba) -> bool {
    let mut hist = [0u64; 256];
    let mut total = 0u64;
    for p in img.px.chunks_exact(4) {
        if p[3] == 0 {
            continue;
        }
        let y = ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as usize;
        hist[y] += 1;
        total += 1;
    }
    if total == 0 {
        return false;
    }
    let pct = |num: u64, den: u64| -> usize {
        let target = (total * num / den).max(1);
        let mut acc = 0u64;
        for (i, &c) in hist.iter().enumerate() {
            acc += c;
            if acc >= target {
                return i;
            }
        }
        255
    };
    let lo = pct(5, 1000).min(110);
    let hi = pct(96, 100).max(160);
    if hi <= lo + 20 || (lo == 0 && hi == 255) {
        return false;
    }
    let span = (hi - lo) as f64;
    let mut lut = [0u8; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        *slot = (((i as f64 - lo as f64) * 255.0 / span).round().clamp(0.0, 255.0)) as u8;
    }
    for p in img.px.chunks_exact_mut(4) {
        if p[3] == 0 {
            continue;
        }
        p[0] = lut[p[0] as usize];
        p[1] = lut[p[1] as usize];
        p[2] = lut[p[2] as usize];
    }
    true
}

/// `#RRGGBB`.
pub fn hex_color(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

const DERIVED_TAGS: &[&str] = &["_trasp-", "_enh-", "_hires-", "_opaque-"];

/// The file stem without any previous `_trasp-N`, `_enh-N` or `_hires-N`
/// suffixes this plugin added.
pub fn base_stem(stem: &str) -> &str {
    let mut s = stem;
    loop {
        let mut stripped = false;
        for tag in DERIVED_TAGS {
            if let Some(i) = s.rfind(tag) {
                let tail = &s[i + tag.len()..];
                if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
                    s = &s[..i];
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            return s;
        }
    }
}

/// A new, unused PNG path next to `source`: `<stem><tag><n>.png`
/// (e.g. `_trasp-1.png`, `_enh-1.png`, `_hires-1.png`).
///
/// A fresh name every time, because the host caches decoded images per
/// path — rewriting the same file would leave the old picture on screen.
pub fn derived_copy_path(source: &Path, tag: &str) -> PathBuf {
    let dir = source.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = source.file_stem().and_then(|s| s.to_str()).unwrap_or("immagine");
    let base = base_stem(stem);
    (1u32..)
        .map(|n| dir.join(format!("{base}{tag}{n}.png")))
        .find(|p| !p.exists())
        .expect("an unused name exists")
}

/// A new, unused PNG path next to `source`: `<stem>_trasp-<n>.png`.
pub fn transparent_copy_path(source: &Path) -> PathBuf {
    derived_copy_path(source, "_trasp-")
}

/// A new, unused PNG path next to `source`: `<stem>_enh-<n>.png`.
pub fn enhanced_copy_path(source: &Path) -> PathBuf {
    derived_copy_path(source, "_enh-")
}

/// A new, unused PNG path next to `source`: `<stem>_hires-<n>.png`.
pub fn hires_copy_path(source: &Path) -> PathBuf {
    derived_copy_path(source, "_hires-")
}

/// A new, unused PNG path next to `source`: `<stem>_opaque-<n>.png`.
pub fn opaque_copy_path(source: &Path) -> PathBuf {
    derived_copy_path(source, "_opaque-")
}

/// Strip a trailing `_trasp-<digits>` chain (if present) from `stem`.
fn strip_trasp_suffix(stem: &str) -> Option<&str> {
    let mut s = stem;
    let mut stripped_any = false;
    while let Some(i) = s.rfind("_trasp-") {
        let tail = &s[i + "_trasp-".len()..];
        if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
            s = &s[..i];
            stripped_any = true;
        } else {
            break;
        }
    }
    stripped_any.then_some(s)
}

/// Whether `path` is a transparent copy created by `PT_TRANSP` (`<stem>_trasp-<n>.png`).
pub fn is_trasp_copy(path: &Path) -> bool {
    path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| strip_trasp_suffix(s).is_some())
}

/// Find the original untouched file that `PT_TRANSP` created `trasp_copy` from
/// (`<base>.png`, `.jpg`, `.tif`, …) so `PT_TRANSPOFF` can restore the exact
/// original opaque image and mipmaps.
pub fn original_before_trasp(trasp_copy: &Path) -> Option<PathBuf> {
    let dir = trasp_copy.parent().unwrap_or_else(|| Path::new(""));
    let stem = trasp_copy.file_stem().and_then(|s| s.to_str())?;
    let orig_stem = strip_trasp_suffix(stem)?;
    for ext in ["png", "jpg", "jpeg", "tif", "tiff", "bmp", "webp", "gif"] {
        let cand = dir.join(format!("{orig_stem}.{ext}"));
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// A new, unused PNG path next to `pdf` for its page `page`:
/// `<stem>_p<page>-<n>.png`. Never reused, so every PDF inserted on the
/// drawing has a file (and an image definition) of its own.
pub fn page_copy_path(pdf: &Path, page: usize) -> PathBuf {
    let dir = pdf.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = pdf.file_stem().and_then(|s| s.to_str()).unwrap_or("pdf");
    (1u32..)
        .map(|n| dir.join(format!("{stem}_p{page}-{n}.png")))
        .find(|p| !p.exists())
        .expect("an unused name exists")
}

/// Infer the source PDF and 1-based page number from a PNG generated by this
/// plugin (`<stem>_p<page>-<n>[_trasp-k|_enh-k|_hires-k].png`).
pub fn infer_pdf_source(png: &Path) -> Option<(PathBuf, usize)> {
    let dir = png.parent().unwrap_or_else(|| Path::new(""));
    let stem = png.file_stem().and_then(|s| s.to_str())?;
    let base = base_stem(stem);
    let dash = base.rfind('-')?;
    let copy_no = &base[dash + 1..];
    if copy_no.is_empty() || !copy_no.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let before_dash = &base[..dash];
    let p_idx = before_dash.rfind("_p")?;
    let page_s = &before_dash[p_idx + 2..];
    let page: usize = page_s.parse().ok().filter(|&p| p >= 1)?;
    let pdf_stem = &before_dash[..p_idx];
    if pdf_stem.is_empty() {
        return None;
    }
    Some((dir.join(format!("{pdf_stem}.pdf")), page))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                v.extend_from_slice(&f(x, y));
            }
        }
        v
    }

    #[test]
    fn frame_point_to_file_pixel() {
        // 4 x 2 frame, same-size file: bottom-left frame pixel → file row 1.
        assert_eq!(file_pixel(0.2, 0.3, 4.0, 2.0, 4, 2), Some((0, 1)));
        assert_eq!(file_pixel(3.9, 1.9, 4.0, 2.0, 4, 2), Some((3, 0)));
        // the far edge belongs to the last pixel
        assert_eq!(file_pixel(4.0, 2.0, 4.0, 2.0, 4, 2), Some((3, 0)));
        // frame stretched over a file with twice the pixels
        assert_eq!(file_pixel(1.5, 0.5, 4.0, 2.0, 8, 4), Some((3, 2)));
        assert_eq!(file_pixel(-1.0, 0.5, 4.0, 2.0, 4, 2), None);
        assert_eq!(file_pixel(1.0, 2.5, 4.0, 2.0, 4, 2), None);
    }

    #[test]
    fn tolerance() {
        assert!(close([250, 250, 248, 255], [255, 255, 255], 7));
        assert!(!close([250, 250, 247, 255], [255, 255, 255], 7));
        assert_eq!(tol_from_percent(0.0), 0);
        assert_eq!(tol_from_percent(10.0), 26);
        assert_eq!(tol_from_percent(150.0), 255);
    }

    #[test]
    fn global_replace_keeps_colours() {
        // white background with a 2x2 dark square in the middle of a 6x6
        let mut buf = picture(6, 6, |x, y| {
            if (2..4).contains(&x) && (2..4).contains(&y) { [10, 10, 10, 255] } else { [252, 253, 255, 255] }
        });
        let mut img = Rgba { w: 6, h: 6, px: &mut buf };
        let n = make_transparent(&mut img, [255, 255, 255], 5, None);
        assert_eq!(n, 32);
        assert_eq!(img.get(0, 0), [252, 253, 255, 0]); // colour kept, alpha 0
        assert_eq!(img.get(2, 2)[3], 255);
        // running again changes nothing
        assert_eq!(make_transparent(&mut img, [255, 255, 255], 5, None), 0);
    }

    #[test]
    fn contiguous_fill_stops_at_borders() {
        // 7x5: white outside, a black ring, white inside the ring
        let mut buf = picture(7, 5, |x, y| {
            let ring = (1..=5).contains(&x) && (1..=3).contains(&y) && !((2..=4).contains(&x) && y == 2);
            if ring { [0, 0, 0, 255] } else { [255, 255, 255, 255] }
        });
        let mut img = Rgba { w: 7, h: 5, px: &mut buf };
        // click outside: the 3 white pixels inside the ring stay opaque
        let n = make_transparent(&mut img, [255, 255, 255], 0, Some((0, 0)));
        assert_eq!(n, 7 * 5 - 15);
        assert_eq!(img.get(3, 2)[3], 255);
        assert_eq!(img.get(0, 4)[3], 0);
        // click inside: only those 3
        let n = make_transparent(&mut img, [255, 255, 255], 0, Some((3, 2)));
        assert_eq!(n, 3);
        // seed on a non-matching pixel does nothing
        assert_eq!(make_transparent(&mut img, [255, 255, 255], 0, Some((1, 1))), 0);
    }

    #[test]
    fn tint_for_dark_background() {
        // white paper, a black line, a grey edge pixel and light JPEG noise
        let mut buf = vec![
            255, 255, 255, 255, /**/ 0, 0, 0, 255, /**/ 128, 128, 128, 255, /**/ 245, 250, 247, 255,
        ];
        let mut img = Rgba { w: 4, h: 1, px: &mut buf };
        let clear = tint_soft(&mut img, [255, 255, 255], 26, [255, 255, 255]);
        assert_eq!(clear, 2); // paper and noise
        assert_eq!(img.get(1, 0), [255, 255, 255, 255]); // the line, full strength
        let edge = img.get(2, 0)[3];
        assert!(edge > 100 && edge < 255, "{edge}"); // edge half transparent
        assert_eq!(img.get(0, 0), [255, 255, 255, 0]);
        // a red ink colour
        let mut buf = vec![255, 255, 255, 255, 0, 0, 0, 255];
        let mut img = Rgba { w: 2, h: 1, px: &mut buf };
        tint_soft(&mut img, [255, 255, 255], 0, [255, 0, 0]);
        assert_eq!(img.get(1, 0), [255, 0, 0, 255]);
        assert_eq!(img.get(0, 0), [255, 0, 0, 0]);
    }

    #[test]
    fn names() {
        assert_eq!(base_stem("pianta"), "pianta");
        assert_eq!(base_stem("pianta_trasp-3"), "pianta");
        assert_eq!(base_stem("pianta_p2-1_trasp-3_enh-2"), "pianta_p2-1");
        assert_eq!(base_stem("pianta_p2-1_hires-1"), "pianta_p2-1");
        assert_eq!(base_stem("pianta_trasp-x"), "pianta_trasp-x");
        assert_eq!(hex_color([255, 8, 171]), "#FF08AB");
        let dir = std::env::temp_dir().join(format!("rt-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("foto.jpg");
        assert_eq!(transparent_copy_path(&src), dir.join("foto_trasp-1.png"));
        std::fs::write(dir.join("foto_trasp-1.png"), b"x").unwrap();
        assert_eq!(transparent_copy_path(&dir.join("foto_trasp-1.png")), dir.join("foto_trasp-2.png"));
        assert_eq!(
            infer_pdf_source(&dir.join("tavola_A1_p3-2_trasp-1_enh-4.png")),
            Some((dir.join("tavola_A1.pdf"), 3))
        );
        assert_eq!(infer_pdf_source(&dir.join("photo.png")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn soft_transparency_decontaminates_halos_and_keeps_solid_fills() {
        // 9x1 row: white, anti-aliased pink edge of a red line, pure red, white,
        // and a 5x5 solid grey block whose centre is > 2px from white.
        let mut buf = picture(9, 9, |x, y| {
            if x == 1 && y == 1 {
                [255, 180, 180, 255] // anti-aliased red on white
            } else if x == 2 && y == 1 {
                [255, 0, 0, 255] // pure red
            } else if (4..=8).contains(&x) && (4..=8).contains(&y) {
                [150, 150, 150, 255] // 5x5 solid grey fill; (6,6) is 2px inside, (7,7) is 3px from white
            } else {
                [255, 255, 255, 255]
            }
        });
        let mut img = Rgba { w: 9, h: 9, px: &mut buf };
        let n = make_transparent_soft(&mut img, [255, 255, 255], 12, None);
        assert!(n > 0);
        // White paper is transparent
        assert_eq!(img.get(0, 0)[3], 0);
        // Anti-aliased red edge touching pure red became pure red with partial alpha (no white/pink halo!)
        let edge = img.get(1, 1);
        assert_eq!(edge[0], 255);
        assert!(edge[1] <= 5 && edge[2] <= 5, "expected decontaminated red, got {edge:?}");
        assert!(edge[3] > 30 && edge[3] < 200, "expected soft alpha, got {edge:?}");
        // Pure red stayed fully opaque red
        assert_eq!(img.get(2, 1), [255, 0, 0, 255]);
        // Uniform grey block (even its edge pixel (4,4) touching white!) stayed true grey — NEVER turned black!
        assert_eq!(img.get(4, 4), [150, 150, 150, 255]);
        assert_eq!(img.get(7, 7), [150, 150, 150, 255]);
        // Transparent pixel next to pure red received red RGB bleed (with alpha 0) to prevent GPU white halo
        assert_eq!(img.get(2, 0)[3], 0);
        assert!(img.get(2, 0)[0] > 200 && img.get(2, 0)[1] < 50, "expected red bleed, got {:?}", img.get(2, 0));
    }

    #[test]
    fn soften_hatches_reduces_hatch_alpha_but_keeps_single_lines_opaque() {
        // 40x40 transparent image:
        // - left half (x 2..20, y 2..38): diagonal 45° 1px hatch spaced every 4px (like a cadastral building)
        // - right side (x = 32, y 2..38): a single isolated vertical parcel line
        let mut buf = picture(40, 40, |x, y| {
            let in_hatch = (2..20).contains(&x) && (2..38).contains(&y) && (x + y) % 4 == 0;
            let on_line = x == 32 && (2..38).contains(&y);
            if in_hatch || on_line {
                [0, 0, 0, 255]
            } else {
                [0, 0, 0, 0]
            }
        });
        let mut img = Rgba { w: 40, h: 40, px: &mut buf };
        soften_hatches_for_mipmaps(&mut img);
        // Interior hatch pixel (10, 10) has (10+10)%4==0 → alpha lowered so mipmaps stay light grey!
        let hatch_a = img.get(10, 10)[3];
        assert!(hatch_a >= 50 && hatch_a <= 145, "expected softened hatch alpha, got {hatch_a}");
        // Isolated parcel line (32, 20) stays full alpha 255!
        assert_eq!(img.get(32, 20)[3], 255);
    }

    #[test]
    fn flatten_and_original_restore() {
        let mut buf = vec![0, 0, 0, 128, /**/ 200, 100, 50, 0];
        let mut img = Rgba { w: 2, h: 1, px: &mut buf };
        flatten_onto(&mut img, [255, 255, 255]);
        assert_eq!(img.get(0, 0)[3], 255);
        assert!(img.get(0, 0)[0] > 120 && img.get(0, 0)[0] < 135);
        assert_eq!(img.get(1, 0), [255, 255, 255, 255]);

        let dir = std::env::temp_dir().join(format!("rt-orig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let orig = dir.join("foglio_p1-1.png");
        let trasp = dir.join("foglio_p1-1_trasp-2.png");
        std::fs::write(&orig, b"x").unwrap();
        assert!(is_trasp_copy(&trasp));
        assert!(!is_trasp_copy(&orig));
        assert_eq!(original_before_trasp(&trasp), Some(orig));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn strip_opaque_white_sheet_detects_paper_border() {
        let mut buf = picture(16, 16, |x, y| {
            if x == 8 && y == 8 { [0, 0, 0, 255] } else { [255, 255, 255, 255] }
        });
        let mut img = Rgba { w: 16, h: 16, px: &mut buf };
        assert!(strip_opaque_white_sheet(&mut img));
        assert_eq!(img.get(0, 0)[3], 0);
        assert_eq!(img.get(8, 8), [0, 0, 0, 255]);
        // Running again returns false because border is already transparent
        assert!(!strip_opaque_white_sheet(&mut img));
    }

    #[test]
    fn invert_for_dark_bg_preserves_hues() {
        let mut buf = vec![
            0, 0, 0, 255,       // black → white
            255, 0, 0, 255,     // pure red → stays red
            0, 0, 128, 255,     // dark blue → bright blue
            10, 20, 30, 0,      // transparent → untouched
        ];
        let mut img = Rgba { w: 4, h: 1, px: &mut buf };
        invert_for_dark_bg(&mut img);
        assert_eq!(img.get(0, 0), [255, 255, 255, 255]);
        let red = img.get(1, 0);
        assert!(red[0] == 255 && red[1] < 80 && red[2] < 80, "{red:?}");
        let blue = img.get(2, 0);
        assert!(blue[2] == 255 && blue[0] > 120 && blue[0] == blue[1], "{blue:?}");
        assert_eq!(img.get(3, 0), [10, 20, 30, 0]);
    }

    #[test]
    fn boost_thin_lines_strengthens_hairlines() {
        // Transparent image with faint hairline pixel (alpha 80)
        let mut buf = vec![0, 0, 0, 0, /**/ 255, 255, 255, 80, /**/ 255, 255, 255, 255];
        let mut img = Rgba { w: 3, h: 1, px: &mut buf };
        boost_thin_lines(&mut img);
        assert_eq!(img.get(0, 0)[3], 0);
        assert!(img.get(1, 0)[3] > 120 && img.get(1, 0)[3] < 255, "{:?}", img.get(1, 0));
        assert_eq!(img.get(2, 0)[3], 255);
    }

    #[test]
    fn clean_scan_levels_stretches_yellowed_paper() {
        // 100 pixels: 90 yellowed paper [220, 215, 195], 10 faded ink [60, 60, 60]
        let mut buf = Vec::with_capacity(100 * 4);
        for i in 0..100 {
            if i < 10 {
                buf.extend_from_slice(&[60, 60, 60, 255]);
            } else {
                buf.extend_from_slice(&[220, 215, 195, 255]);
            }
        }
        let mut img = Rgba { w: 10, h: 10, px: &mut buf };
        assert!(clean_scan_levels(&mut img));
        // Ink became crisp dark
        assert!(img.get(0, 0)[0] <= 10, "{:?}", img.get(0, 0));
        // Paper became bright clean white
        assert!(img.get(5, 5)[0] >= 250 && img.get(5, 5)[1] >= 245, "{:?}", img.get(5, 5));
    }
}
