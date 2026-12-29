// SPDX-License-Identifier: GPL-3.0-only
//! Document loading (vector PDF, scanned PDF, raster image), illumination
//! normalization, auto-deskew, and adaptive ink binarization.

use std::collections::VecDeque;

use image::imageops::FilterType;

use crate::raster2dxf::{level, normalize_angle_deg, DetectedText, VectorSegment};

/// 8-bit grayscale image, row-major (row 0 at top), `0 = black`, `255 = white`.
#[derive(Debug, Clone)]
pub struct GrayImage {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

impl GrayImage {
    pub fn new(w: usize, h: usize, fill: u8) -> Self {
        Self { w, h, data: vec![fill; w * h] }
    }

    #[inline]
    pub fn get(&self, x: usize, y: usize) -> u8 {
        self.data[y * self.w + x]
    }

    #[inline]
    pub fn set(&mut self, x: usize, y: usize, v: u8) {
        self.data[y * self.w + x] = v;
    }

    pub fn to_plan2dxf_gray(&self) -> plan2dxf_core::scan::Gray {
        plan2dxf_core::scan::Gray {
            w: self.w,
            h: self.h,
            px: self.data.clone(),
        }
    }
}

/// Loaded page or raster image prepared for vectorization & OCR.
#[derive(Debug, Clone)]
pub struct LoadedDocument {
    pub filename: String,
    pub file_type: String, // "pdf_vector" | "pdf_raster" | "image"
    pub gray: GrayImage,
    pub width_px: usize,
    pub height_px: usize,
    pub page_count: usize,
    pub page_index: usize,
    pub dpi: Option<f64>,
    pub deskew_angle_deg: f64,
    pub pdf_segments: Vec<VectorSegment>,
    pub pdf_texts: Vec<DetectedText>,
}

/// Composite RGBA over pure white and convert to luma8 grayscale.
fn rgba_to_gray(w: usize, h: usize, rgba: &[u8]) -> GrayImage {
    let mut data = Vec::with_capacity(w * h);
    for px in rgba.chunks_exact(4) {
        let a = px[3] as u32;
        let inv = 255 - a;
        let r = (px[0] as u32 * a + 255 * inv) / 255;
        let g = (px[1] as u32 * a + 255 * inv) / 255;
        let b = (px[2] as u32 * a + 255 * inv) / 255;
        // Rec. 601 luma
        let y = (299 * r + 587 * g + 114 * b + 500) / 1000;
        data.push(y.min(255) as u8);
    }
    GrayImage { w, h, data }
}

/// Extract native PDF vector segments & text words via `plan2dxf_core::pdf`,
/// mapped into pixel coordinates `(x, y_down)` matching the rendered pixmap.
fn extract_pdf_vectors_and_texts(
    data: &[u8],
    page_1based: usize,
    render_dpi: f64,
    render_w: usize,
    render_h: usize,
) -> (Vec<VectorSegment>, Vec<DetectedText>, bool) {
    let Ok(raw) = plan2dxf_core::pdf::read_page(data, page_1based) else {
        return (Vec::new(), Vec::new(), false);
    };
    // `plan2dxf_core::pdf::Raw` coordinates are in mm on paper (y-up, origin at
    // page bottom-left). Convert mm -> pixels at `render_dpi`.
    let px_per_mm = render_dpi / 25.4;
    let page_h_px = if raw.size[1] > 1.0 { raw.size[1] * px_per_mm } else { render_h as f64 };
    let page_w_px = if raw.size[0] > 1.0 { raw.size[0] * px_per_mm } else { render_w as f64 };

    let mut segments = Vec::new();
    let margin = 2.0;

    let mut add_seg = |x1_mm: f64, y1_mm: f64, x2_mm: f64, y2_mm: f64| {
        let sx1 = x1_mm * px_per_mm;
        let sy1 = page_h_px - y1_mm * px_per_mm;
        let sx2 = x2_mm * px_per_mm;
        let sy2 = page_h_px - y2_mm * px_per_mm;
        let len = (sx2 - sx1).hypot(sy2 - sy1);
        if len < 3.0 {
            return;
        }
        let on_border = (sx1.abs() < margin && sx2.abs() < margin)
            || ((sx1 - page_w_px).abs() < margin && (sx2 - page_w_px).abs() < margin)
            || (sy1.abs() < margin && sy2.abs() < margin)
            || ((sy1 - page_h_px).abs() < margin && (sy2 - page_h_px).abs() < margin);
        if on_border {
            return;
        }
        let id = format!("seg_{}", segments.len());
        segments.push(VectorSegment {
            id,
            x1: (sx1 * 100.0).round() / 100.0,
            y1: (sy1 * 100.0).round() / 100.0,
            x2: (sx2 * 100.0).round() / 100.0,
            y2: (sy2 * 100.0).round() / 100.0,
            length_px: (len * 100.0).round() / 100.0,
            angle_deg: normalize_angle_deg(sx2 - sx1, sy2 - sy1),
            layer: "GEOMETRIA".to_string(),
            source: "pdf_vector".to_string(),
            enabled: true,
        });
    };

    for st in &raw.strokes {
        if st.pts.len() < 2 {
            continue;
        }
        for pair in st.pts.windows(2) {
            add_seg(pair[0][0], pair[0][1], pair[1][0], pair[1][1]);
        }
        if st.closed && st.pts.len() >= 3 {
            let last = st.pts[st.pts.len() - 1];
            let first = st.pts[0];
            add_seg(last[0], last[1], first[0], first[1]);
        }
    }
    // Include outline of non-page-background solid fills (e.g. hatched wall rects)
    for fill in &raw.fills {
        if fill.rings.is_empty() {
            continue;
        }
        let ring = &fill.rings[0];
        if ring.len() < 3 {
            continue;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in ring {
            x0 = x0.min(p[0]);
            y0 = y0.min(p[1]);
            x1 = x1.max(p[0]);
            y1 = y1.max(p[1]);
        }
        let rw = (x1 - x0) * px_per_mm;
        let rh = (y1 - y0) * px_per_mm;
        if rw > page_w_px * 0.96 && rh > page_h_px * 0.96 {
            continue;
        }
        if rw.max(rh) < 4.0 {
            continue;
        }
        for k in 0..ring.len() {
            let a = ring[k];
            let b = ring[(k + 1) % ring.len()];
            add_seg(a[0], a[1], b[0], b[1]);
        }
    }

    let mut texts = Vec::new();
    for t in &raw.texts {
        let cleaned = t.value.trim();
        if cleaned.is_empty() {
            continue;
        }
        let h_px = (t.height * px_per_mm).max(6.0);
        let w_px = (h_px * 0.6 * cleaned.chars().count().max(1) as f64).max(h_px);
        let ang = t.angle.rem_euclid(180.0);
        let is_vert = (45.0..=135.0).contains(&ang);
        let (bw, bh) = if is_vert { (h_px, w_px) } else { (w_px, h_px) };
        // `at` is where the writing starts, on its baseline: go to its middle.
        let (sin, cos) = t.angle.to_radians().sin_cos();
        let cx = t.at[0] * px_per_mm + cos * w_px * 0.5 - sin * h_px * 0.5;
        let cy = page_h_px - t.at[1] * px_per_mm - sin * w_px * 0.5 - cos * h_px * 0.5;
        let x0 = cx - bw * 0.5;
        let x1 = cx + bw * 0.5;
        let y0 = cy - bh * 0.5;
        let y1 = cy + bh * 0.5;
        let id = format!("txt_{}", texts.len());
        texts.push(DetectedText {
            id,
            raw_text: cleaned.to_string(),
            bbox: [[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
            cx,
            cy,
            width_px: bw,
            height_px: bh,
            angle_deg: if is_vert { 90.0 } else { 0.0 },
            confidence: 1.0,
            source: "pdf_text".to_string(),
            is_dimension: false,
            enabled: true,
        });
    }

    let scan = is_scan_page(&raw, segments.len());
    (segments, texts, scan)
}

/// Whether the drawing of the page is a picture, with at most a border drawn
/// around it: the land registry sends its old plans this way.
fn is_scan_page(raw: &plan2dxf_core::pdf::Raw, lines: usize) -> bool {
    /// More lines than this are a drawing, whatever picture is under it.
    const MAX_BORDER_LINES: usize = 150;
    let large = match &raw.scan {
        Some((g, dpi)) => {
            let mm = 25.4 / dpi.max(1.0);
            (g.w as f64 * mm) * (g.h as f64 * mm) >= 0.25 * raw.size[0] * raw.size[1]
        }
        // A picture that cannot be measured.
        None => raw.scan_error.is_some(),
    };
    large && lines < MAX_BORDER_LINES
}

/// Turns the texts as `rotate_gray_white_bg` turns the page.
fn rotate_texts(texts: &mut [DetectedText], w: usize, h: usize, angle_deg: f64) {
    let (cx, cy) = ((w as f64 - 1.0) * 0.5, (h as f64 - 1.0) * 0.5);
    let (sin, cos) = angle_deg.to_radians().sin_cos();
    for t in texts {
        let (dx, dy) = (t.cx - cx, t.cy - cy);
        let (mx, my) = (dx * cos + dy * sin + cx - t.cx, dy * cos - dx * sin + cy - t.cy);
        t.cx += mx;
        t.cy += my;
        for p in &mut t.bbox {
            p[0] += mx;
            p[1] += my;
        }
    }
}

/// Load a PDF page (0-based `page_index`) or raster image (PNG, JPG, BMP, TIFF, WebP, GIF).
pub fn load_file_bytes(
    data: &[u8],
    filename: &str,
    page_index: usize,
    deskew: bool,
) -> Result<LoadedDocument, String> {
    let is_pdf = filename.to_ascii_lowercase().ends_with(".pdf")
        || data[..data.len().min(1024)].windows(5).any(|w| w == b"%PDF-");

    if is_pdf {
        let page_count = crate::render::page_count(data)?;
        if page_count == 0 {
            return Err("Il file PDF non contiene pagine.".to_string());
        }
        let idx = page_index.min(page_count - 1);

        // Render targeting ~2200 px on the longest side (clamped to 108..288 DPI)
        // just like raster2dxf's zoom = clamp(2200 / longest_pt, 1.5, 4.0) * 72 DPI.
        let probe = crate::render::render_page(data, idx, 72.0)?;
        let longest_pt = probe.page_pt.0.max(probe.page_pt.1).max(1.0);
        let target_dpi = (2200.0 / longest_pt).clamp(1.5, 4.0) * 72.0;
        let rendered = crate::render::render_page(data, idx, target_dpi)?;

        let mut gray = rgba_to_gray(rendered.w as usize, rendered.h as usize, &rendered.rgba);
        let (pdf_segments, mut pdf_texts, is_scan) =
            extract_pdf_vectors_and_texts(data, idx + 1, rendered.dpi, gray.w, gray.h);

        let is_vector = pdf_segments.len() >= 4 && !is_scan;
        let mut deskew_angle = 0.0;
        if !is_vector && deskew {
            deskew_angle = level::tilt(&gray, estimate_deskew_angle(&gray, 7.0), 7.0);
            if deskew_angle.abs() > 0.05 {
                gray = rotate_gray_white_bg(&gray, deskew_angle);
                rotate_texts(&mut pdf_texts, gray.w, gray.h, deskew_angle);
            }
        }

        let (w, h) = (gray.w, gray.h);
        return Ok(LoadedDocument {
            filename: filename.to_string(),
            file_type: if is_vector { "pdf_vector" } else { "pdf_raster" }.to_string(),
            gray,
            width_px: w,
            height_px: h,
            page_count,
            page_index: idx,
            dpi: Some(rendered.dpi),
            deskew_angle_deg: deskew_angle,
            pdf_segments,
            pdf_texts,
        });
    }

    // Raster image formats
    let dpi = plan2dxf_core::scan::dpi_of(data);
    let dyn_img = image::load_from_memory(data)
        .map_err(|e| format!("Formato immagine non valido o corrotto: {e}"))?;
    let mut rgba_img = dyn_img.to_rgba8();

    // Limit extremely large scans so processing stays fast & responsive (max 3200 px)
    let (ow, oh) = rgba_img.dimensions();
    let max_dim = 3200u32;
    let mut eff_dpi = dpi;
    if ow.max(oh) > max_dim {
        let scale = max_dim as f64 / ow.max(oh) as f64;
        let nw = (ow as f64 * scale).round().max(1.0) as u32;
        let nh = (oh as f64 * scale).round().max(1.0) as u32;
        rgba_img = image::imageops::resize(&rgba_img, nw, nh, FilterType::Lanczos3);
        if let Some(d) = eff_dpi {
            eff_dpi = Some(d * scale);
        }
    }

    // A small scan is enlarged: strokes one pixel wide have no thickness to
    // compare, and the other steps expect walls some pixels apart.
    let longest = rgba_img.width().max(rgba_img.height());
    if (300..SMALL_SCAN_PX).contains(&longest) {
        let scale = (2000.0 / longest as f64).min(2.5);
        let nw = (rgba_img.width() as f64 * scale).round() as u32;
        let nh = (rgba_img.height() as f64 * scale).round() as u32;
        rgba_img = image::imageops::resize(&rgba_img, nw, nh, FilterType::CatmullRom);
        eff_dpi = eff_dpi.map(|d| d * scale);
    }
    let (w, h) = (rgba_img.width() as usize, rgba_img.height() as usize);
    let mut gray = rgba_to_gray(w, h, rgba_img.as_raw());
    let mut deskew_angle = 0.0;
    if deskew {
        deskew_angle = level::tilt(&gray, estimate_deskew_angle(&gray, 7.0), 7.0);
        if deskew_angle.abs() > 0.05 {
            gray = rotate_gray_white_bg(&gray, deskew_angle);
        }
    }

    Ok(LoadedDocument {
        filename: filename.to_string(),
        file_type: "image".to_string(),
        width_px: gray.w,
        height_px: gray.h,
        gray,
        page_count: 1,
        page_index: 0,
        dpi: eff_dpi,
        deskew_angle_deg: deskew_angle,
        pdf_segments: Vec::new(),
        pdf_texts: Vec::new(),
    })
}

// ── Fast separable morphological & blur filters ──────────────────────────────

/// Scans whose longest side is shorter than this are enlarged.
const SMALL_SCAN_PX: u32 = 1400;

/// O(1)-per-pixel 1D sliding maximum along a slice with radius `r`.
fn sliding_max_1d(src: &[u8], dst: &mut [u8], r: usize) {
    let n = src.len();
    if n == 0 {
        return;
    }
    let mut dq: VecDeque<usize> = VecDeque::with_capacity(2 * r + 2);
    for i in 0..n {
        let right = (i + r).min(n - 1);
        if i == 0 {
            for k in 0..=right {
                while dq.back().is_some_and(|&b| src[b] <= src[k]) {
                    dq.pop_back();
                }
                dq.push_back(k);
            }
        } else {
            let prev_right = (i - 1 + r).min(n - 1);
            if right > prev_right {
                while dq.back().is_some_and(|&b| src[b] <= src[right]) {
                    dq.pop_back();
                }
                dq.push_back(right);
            }
        }
        let left = i.saturating_sub(r);
        while dq.front().is_some_and(|&f| f < left) {
            dq.pop_front();
        }
        dst[i] = src[*dq.front().unwrap()];
    }
}

/// O(1)-per-pixel 1D sliding minimum along a slice with radius `r`.
fn sliding_min_1d(src: &[u8], dst: &mut [u8], r: usize) {
    let n = src.len();
    if n == 0 {
        return;
    }
    let mut dq: VecDeque<usize> = VecDeque::with_capacity(2 * r + 2);
    for i in 0..n {
        let right = (i + r).min(n - 1);
        if i == 0 {
            for k in 0..=right {
                while dq.back().is_some_and(|&b| src[b] >= src[k]) {
                    dq.pop_back();
                }
                dq.push_back(k);
            }
        } else {
            let prev_right = (i - 1 + r).min(n - 1);
            if right > prev_right {
                while dq.back().is_some_and(|&b| src[b] >= src[right]) {
                    dq.pop_back();
                }
                dq.push_back(right);
            }
        }
        let left = i.saturating_sub(r);
        while dq.front().is_some_and(|&f| f < left) {
            dq.pop_front();
        }
        dst[i] = src[*dq.front().unwrap()];
    }
}

pub(crate) fn morph_dilate_box(img: &GrayImage, radius: usize) -> GrayImage {
    let (w, h) = (img.w, img.h);
    let mut tmp = vec![0u8; w * h];
    for y in 0..h {
        let row = &img.data[y * w..(y + 1) * w];
        sliding_max_1d(row, &mut tmp[y * w..(y + 1) * w], radius);
    }
    let mut out = vec![0u8; w * h];
    let mut col_in = vec![0u8; h];
    let mut col_out = vec![0u8; h];
    for x in 0..w {
        for y in 0..h {
            col_in[y] = tmp[y * w + x];
        }
        sliding_max_1d(&col_in, &mut col_out, radius);
        for y in 0..h {
            out[y * w + x] = col_out[y];
        }
    }
    GrayImage { w, h, data: out }
}

pub(crate) fn morph_erode_box(img: &GrayImage, radius: usize) -> GrayImage {
    let (w, h) = (img.w, img.h);
    let mut tmp = vec![0u8; w * h];
    for y in 0..h {
        let row = &img.data[y * w..(y + 1) * w];
        sliding_min_1d(row, &mut tmp[y * w..(y + 1) * w], radius);
    }
    let mut out = vec![0u8; w * h];
    let mut col_in = vec![0u8; h];
    let mut col_out = vec![0u8; h];
    for x in 0..w {
        for y in 0..h {
            col_in[y] = tmp[y * w + x];
        }
        sliding_min_1d(&col_in, &mut col_out, radius);
        for y in 0..h {
            out[y * w + x] = col_out[y];
        }
    }
    GrayImage { w, h, data: out }
}

/// Fast separable box blur using prefix sums.
pub fn box_blur_gray(img: &GrayImage, radius: usize) -> GrayImage {
    let (w, h) = (img.w, img.h);
    if w == 0 || h == 0 || radius == 0 {
        return img.clone();
    }
    let mut tmp = vec![0u8; w * h];
    let mut pref = vec![0u32; w + 1];
    for y in 0..h {
        pref[0] = 0;
        let row = &img.data[y * w..(y + 1) * w];
        for x in 0..w {
            pref[x + 1] = pref[x] + row[x] as u32;
        }
        let dst = &mut tmp[y * w..(y + 1) * w];
        for x in 0..w {
            let l = x.saturating_sub(radius);
            let r = (x + radius).min(w - 1);
            let sum = pref[r + 1] - pref[l];
            dst[x] = (sum / (r - l + 1) as u32) as u8;
        }
    }

    let mut out = vec![0u8; w * h];
    let mut pref_col = vec![0u32; h + 1];
    for x in 0..w {
        pref_col[0] = 0;
        for y in 0..h {
            pref_col[y + 1] = pref_col[y] + tmp[y * w + x] as u32;
        }
        for y in 0..h {
            let t = y.saturating_sub(radius);
            let b = (y + radius).min(h - 1);
            let sum = pref_col[b + 1] - pref_col[t];
            out[y * w + x] = (sum / (b - t + 1) as u32) as u8;
        }
    }
    GrayImage { w, h, data: out }
}

/// Normalize uneven or dark gray paper scans into crisp black ink on pure white
/// background (faithful port of `raster2dxf::normalize_scan_gray`).
pub fn normalize_scan_gray(gray: &GrayImage) -> GrayImage {
    let (w, h) = (gray.w, gray.h);
    if w < 4 || h < 4 {
        return gray.clone();
    }
    let k = (((w.min(h) as f64 * 0.03) as usize) | 1).clamp(21, 61);
    let r = k / 2;

    // Morphological closing = dilate then erode, smoothed with 2-pass box blur (~Gaussian)
    let dilated = morph_dilate_box(gray, r);
    let closed = morph_erode_box(&dilated, r);
    let bg = box_blur_gray(&box_blur_gray(&closed, r / 2 + 1), r / 2 + 1);

    let mut norm = vec![255u8; w * h];
    let mut hist = [0u32; 256];
    for i in 0..w * h {
        let g = gray.data[i] as u32;
        let b = (bg.data[i] as u32).max(1);
        let v = ((g * 255 + b / 2) / b).min(255) as u8;
        norm[i] = v;
        hist[v as usize] += 1;
    }

    // Percentile contrast stretch: 1st .. 92nd percentile -> 0..255
    let total = (w * h) as u64;
    let percentile = |pct: f64| -> f64 {
        let target = ((total as f64) * pct / 100.0) as u64;
        let mut acc = 0u64;
        for (val, &c) in hist.iter().enumerate() {
            acc += c as u64;
            if acc >= target {
                return val as f64;
            }
        }
        255.0
    };
    let p_low = percentile(1.0);
    let p_high = percentile(92.0);
    if p_high - p_low > 15.0 {
        let inv = 255.0 / (p_high - p_low).max(1.0);
        for v in &mut norm {
            let scaled = ((*v as f64) - p_low) * inv;
            *v = scaled.clamp(0.0, 255.0).round() as u8;
        }
    }

    GrayImage { w, h, data: norm }
}

/// Estimate small scan tilt angle near 0°/90° using dominant gradient edges
/// (weighted median folded to `[-45°, 45°)` within `±max_angle_deg`).
pub fn estimate_deskew_angle(gray: &GrayImage, max_angle_deg: f64) -> f64 {
    let (w, h) = (gray.w, gray.h);
    if w < 40 || h < 40 {
        return 0.0;
    }
    // Downsample step to keep estimation fast (~1000 px max dim)
    let step = (w.max(h) / 1000).max(1);
    let bins = 281usize; // 0.05 deg resolution across [-7, +7]
    let half = (bins / 2) as f64;
    let res = 0.05;
    let mut hist = vec![0.0f64; bins];
    let mut total_w = 0.0;

    let mut y = step;
    while y + step < h {
        let mut x = step;
        while x + step < w {
            let tl = gray.get(x - step, y - step) as f64;
            let tc = gray.get(x, y - step) as f64;
            let tr = gray.get(x + step, y - step) as f64;
            let ml = gray.get(x - step, y) as f64;
            let mr = gray.get(x + step, y) as f64;
            let bl = gray.get(x - step, y + step) as f64;
            let bc = gray.get(x, y + step) as f64;
            let br = gray.get(x + step, y + step) as f64;

            let gx = (tr + 2.0 * mr + br) - (tl + 2.0 * ml + bl);
            let gy = (bl + 2.0 * bc + br) - (tl + 2.0 * tc + tr);
            let mag = gx.hypot(gy);
            if mag > 120.0 {
                // Edge tangent is perpendicular to gradient (-gy, gx)
                let ang = gx.atan2(-gy).to_degrees();
                let mut dev = (ang + 45.0).rem_euclid(90.0) - 45.0;
                if dev < -45.0 {
                    dev += 90.0;
                }
                if dev.abs() <= max_angle_deg {
                    let b = ((dev / res) + half).round() as isize;
                    if b >= 0 && (b as usize) < bins {
                        hist[b as usize] += mag;
                        total_w += mag;
                    }
                }
            }
            x += step;
        }
        y += step;
    }

    if total_w < 1e4 {
        return 0.0;
    }

    // Smooth histogram slightly and take peak neighborhood weighted mean
    let mut best_i = bins / 2;
    let mut best_s = 0.0;
    for i in 1..bins - 1 {
        let s = hist[i - 1] * 0.25 + hist[i] * 0.5 + hist[i + 1] * 0.25;
        if s > best_s {
            best_s = s;
            best_i = i;
        }
    }
    let lo = best_i.saturating_sub(3);
    let hi = (best_i + 3).min(bins - 1);
    let mut num = 0.0;
    let mut den = 0.0;
    for i in lo..=hi {
        let deg = (i as f64 - half) * res;
        num += deg * hist[i];
        den += hist[i];
    }
    if den < total_w * 0.08 {
        return 0.0;
    }
    let est = num / den;
    if est.abs() < 0.15 {
        return 0.0;
    }
    (est * 1000.0).round() / 1000.0
}

/// Rotate grayscale image counter-clockwise by `angle_deg` (positive removes
/// clockwise tilt in y-down image coordinates), filling outside with white (255).
pub fn rotate_gray_white_bg(gray: &GrayImage, angle_deg: f64) -> GrayImage {
    if angle_deg.abs() < 0.05 {
        return gray.clone();
    }
    let (w, h) = (gray.w, gray.h);
    let cx = (w as f64 - 1.0) * 0.5;
    let cy = (h as f64 - 1.0) * 0.5;
    let rad = angle_deg.to_radians();
    let (sin_a, cos_a) = rad.sin_cos();

    let mut out = vec![255u8; w * h];
    for y in 0..h {
        let dy = y as f64 - cy;
        for x in 0..w {
            let dx = x as f64 - cx;
            // Inverse mapping of CCW rotation in y-down coords
            let sx = dx * cos_a - dy * sin_a + cx;
            let sy = dx * sin_a + dy * cos_a + cy;
            let x0 = sx.floor() as isize;
            let y0 = sy.floor() as isize;
            if x0 >= 0 && y0 >= 0 && (x0 + 1) < w as isize && (y0 + 1) < h as isize {
                let fx = sx - x0 as f64;
                let fy = sy - y0 as f64;
                let (ux, uy) = (x0 as usize, y0 as usize);
                let p00 = gray.get(ux, uy) as f64;
                let p10 = gray.get(ux + 1, uy) as f64;
                let p01 = gray.get(ux, uy + 1) as f64;
                let p11 = gray.get(ux + 1, uy + 1) as f64;
                let v = p00 * (1.0 - fx) * (1.0 - fy)
                    + p10 * fx * (1.0 - fy)
                    + p01 * (1.0 - fx) * fy
                    + p11 * fx * fy;
                out[y * w + x] = v.clamp(0.0, 255.0).round() as u8;
            }
        }
    }
    GrayImage { w, h, data: out }
}

/// Binary mask (`0` = paper, `255` = dark drawing ink) with background
/// illumination normalization, adaptive thresholding, and speckle cleanup.
pub fn binarize_drawing(gray: &GrayImage, sensitivity: f64) -> GrayImage {
    let norm = normalize_scan_gray(gray);
    binarize_normalized(&norm, sensitivity)
}

/// Binarize an already illumination-normalized grayscale image.
pub fn binarize_normalized(norm: &GrayImage, sensitivity: f64) -> GrayImage {
    let (w, h) = (norm.w, norm.h);
    let sens = sensitivity.clamp(0.0, 1.0);
    let c_val = (14.0 - sens * 9.0).round() as i32; // 14 (strict) .. 5 (sensitive)
    let global_thresh = (175.0 + sens * 55.0).round() as u8; // 175 .. 230
    let strong_ink_thresh = (95.0 + sens * 55.0).round() as u8; // 95 .. 150

    // Local mean over 17x17 window (radius = 8) + Canny-style hysteresis thresholding:
    // strong ink pixels seed the drawing, and faint 1-px gray strokes (up to ~235) are
    // recovered cleanly ONLY where 8-connected to strong ink (zero floating paper noise!).
    let local_mean = box_blur_gray(norm, 8);
    let weak_c = (c_val - 3).max(4);
    let weak_thresh = (global_thresh as u16 + 26).min(238) as u8;
    let mut strong = vec![0u8; w * h];
    let mut weak = vec![0u8; w * h];
    for i in 0..w * h {
        let v = norm.data[i];
        let lm = local_mean.data[i] as i32;
        let adapt_hit = (v as i32) < lm - c_val;
        let dark_hit = v < global_thresh;
        let strong_hit = v < strong_ink_thresh;
        if (adapt_hit && dark_hit) || strong_hit {
            strong[i] = 255;
            weak[i] = 255;
        } else if (v as i32) < lm - weak_c && v < weak_thresh {
            weak[i] = 255;
        }
    }

    // Propagate strong ink into connected weak pixels (BFS hysteresis)
    let mut binary = strong;
    let mut queue: VecDeque<usize> = VecDeque::new();
    for (i, &b) in binary.iter().enumerate() {
        if b != 0 {
            queue.push_back(i);
        }
    }
    while let Some(idx) = queue.pop_front() {
        let cx = idx % w;
        let cy = idx / w;
        let y0 = cy.saturating_sub(1);
        let y1 = (cy + 1).min(h - 1);
        let x0 = cx.saturating_sub(1);
        let x1 = (cx + 1).min(w - 1);
        for ny in y0..=y1 {
            let row = ny * w;
            for nx in x0..=x1 {
                let ni = row + nx;
                if binary[ni] == 0 && weak[ni] != 0 {
                    binary[ni] = 255;
                    queue.push_back(ni);
                }
            }
        }
    }

    // Remove isolated salt-and-pepper noise speckles without dropping short faint wall caps
    let (labels, stats) = connected_components_8(&binary, w, h);
    let mut clean = vec![0u8; w * h];
    for (i, &lbl) in labels.iter().enumerate() {
        if lbl > 0 {
            let st = &stats[lbl as usize];
            if st.area >= 5 || st.w.max(st.h) >= 4 {
                clean[i] = 255;
            }
        }
    }
    GrayImage { w, h, data: clean }
}

/// Create a clean binary ink mask on an illumination-normalized scan for
/// geometric verification (matches `ai_refiner::_make_ink_mask`).
pub fn make_ink_mask(gray: &GrayImage) -> GrayImage {
    let norm = normalize_scan_gray(gray);
    let local_mean = box_blur_gray(&norm, 8);
    let mut data = vec![0u8; norm.w * norm.h];
    for i in 0..norm.w * norm.h {
        let v = norm.data[i];
        if (v as i32) < (local_mean.data[i] as i32) - 8 && v < 215 {
            data[i] = 255;
        }
    }
    GrayImage { w: norm.w, h: norm.h, data }
}

/// Statistics for one 8-connected foreground component.
#[derive(Debug, Clone, Copy, Default)]
pub struct ComponentStat {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub area: usize,
}

/// Fast BFS 8-connected components on a binary `u8` mask (`!= 0` is foreground).
/// Returns `(labels, stats)` where label `0` is background and `stats[lbl]` holds
/// the bounding box and pixel area of component `lbl`.
pub fn connected_components_8(mask: &[u8], w: usize, h: usize) -> (Vec<u32>, Vec<ComponentStat>) {
    let mut labels = vec![0u32; w * h];
    let mut stats = vec![ComponentStat::default()];
    let mut queue = Vec::new();
    let mut cur_lbl = 0u32;

    for sy in 0..h {
        for sx in 0..w {
            let si = sy * w + sx;
            if mask[si] == 0 || labels[si] != 0 {
                continue;
            }
            cur_lbl += 1;
            labels[si] = cur_lbl;
            queue.clear();
            queue.push((sx, sy));
            let (mut min_x, mut max_x, mut min_y, mut max_y) = (sx, sx, sy, sy);
            let mut area = 0usize;
            let mut head = 0usize;
            while head < queue.len() {
                let (cx, cy) = queue[head];
                head += 1;
                area += 1;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);

                let y0 = cy.saturating_sub(1);
                let y1 = (cy + 1).min(h - 1);
                let x0 = cx.saturating_sub(1);
                let x1 = (cx + 1).min(w - 1);
                for ny in y0..=y1 {
                    let row_off = ny * w;
                    for nx in x0..=x1 {
                        let ni = row_off + nx;
                        if mask[ni] != 0 && labels[ni] == 0 {
                            labels[ni] = cur_lbl;
                            queue.push((nx, ny));
                        }
                    }
                }
            }
            stats.push(ComponentStat {
                x: min_x,
                y: min_y,
                w: max_x - min_x + 1,
                h: max_y - min_y + 1,
                area,
            });
        }
    }
    (labels, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_scan_is_enlarged() {
        let load = |w: u32, h: u32| {
            let img = image::DynamicImage::new_rgb8(w, h);
            let mut buf = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png).unwrap();
            let doc = load_file_bytes(&buf, "x.png", 0, false).unwrap();
            (doc.width_px, doc.height_px)
        };
        assert_eq!(load(1000, 700), (2000, 1400));
        assert_eq!(load(600, 400), (1500, 1000));
        assert_eq!(load(1500, 900), (1500, 900));
    }
}
