// SPDX-License-Identifier: GPL-3.0-only
//! Local ink-guided geometric & Italian OCR AI refiner
//! (port of `raster2dxf/backend/ai_refiner.py`):
//! - Italian architectural room-name fuzzy OCR correction & handwritten dimension recovery
//! - AutoCAD-style Fillet R=0 (`fillet_two_lines_r0` / `fillet_two_segments_r0`)
//! - Ink-guided wall end-cap squaring, L/T corner Auto-Fillet R=0, overshoot trimming,
//!   and double-wall end-cap closing.

use crate::raster2dxf::ocr_text::parse_dimension_string;
use crate::raster2dxf::preprocess::{make_ink_mask, GrayImage};
use crate::raster2dxf::{normalize_angle_deg, AiRefinementReport, DetectedText, VectorSegment};

/// Curated Italian architectural & technical drawing lexicon for fuzzy OCR correction.
const ITALIAN_CAD_LEXICON: &[&str] = &[
    "camera",
    "camere",
    "cameretta",
    "bagno",
    "antibagno",
    "soggiorno",
    "salotto",
    "pranzo",
    "cucina",
    "cucinino",
    "cucinotto",
    "tinello",
    "entrata",
    "ingresso",
    "ripostiglio",
    "dispensa",
    "corridoio",
    "disimpegno",
    "balcone",
    "terrazzo",
    "terrazza",
    "loggia",
    "veranda",
    "portico",
    "porticato",
    "cantina",
    "garage",
    "autorimessa",
    "posto auto",
    "studio",
    "ufficio",
    "scala",
    "scale",
    "vano scala",
    "ascensore",
    "lavanderia",
    "centrale termica",
    "caldaia",
    "soffitta",
    "sottotetto",
    "mansarda",
    "taverna",
    "deposito",
    "magazzino",
    "archivio",
    "negozio",
    "locale",
    "cortile",
    "giardino",
    "pianta",
    "prospetto",
    "sezione",
    "planimetria",
    "piano terra",
    "piano primo",
    "piano secondo",
    "piano interrato",
    "seminterrato",
    "copertura",
    "tetto",
];

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn similarity_ratio(a: &str, b: &str) -> f64 {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let total = ac.len() + bc.len();
    if total == 0 {
        return 1.0;
    }
    let dist = levenshtein(&ac, &bc);
    // Approximate difflib SequenceMatcher ratio via Levenshtein
    let max_len = ac.len().max(bc.len());
    1.0 - (dist as f64 / max_len as f64)
}

/// Correct handwritten OCR misreads on Italian room names and explicit-unit
/// dimensions (e.g. `praRZO -> pranzo`, `m.1,z0 -> m. 1,70`).
pub fn refine_texts_italian_ai(texts: &[DetectedText]) -> (Vec<DetectedText>, AiRefinementReport) {
    let mut report = AiRefinementReport::default();
    let mut refined = Vec::with_capacity(texts.len());

    for t in texts {
        let mut tc = t.clone();
        let orig = tc.raw_text.trim().to_string();
        if orig.is_empty() {
            refined.push(tc);
            continue;
        }

        // 1. Recover explicit-unit Italian dimensions with handwritten digit OCR errors
        if parse_dimension_string(&orig).is_none() {
            let stripped = orig.trim_start_matches(|c: char| matches!(c, '-' | '–' | '—' | '·' | '•' | '.' | ' '));
            let low = stripped.to_ascii_lowercase();
            let mut matched_unit: Option<(&'static str, &str)> = None;
            for (pat, norm_u) in [
                ("mm", "mm"),
                ("cm", "cm"),
                ("mt", "mt"),
                ("rn", "m"),
                ("m", "m"),
            ] {
                if low.starts_with(pat) {
                    let after = stripped[pat.len()..].trim_start_matches(|c: char| matches!(c, '.' | ',' | ':' | ';' | ' '));
                    if !after.is_empty() && after.chars().count() <= 10 {
                        matched_unit = Some((norm_u, after));
                        break;
                    }
                }
            }
            if let Some((u, body)) = matched_unit {
                let valid_chars = body.chars().all(|c| {
                    c.is_ascii_digit()
                        || matches!(c, 'o' | 'O' | 'l' | 'I' | '|' | 'z' | 'Z' | 's' | 'S' | 'B' | '.' | ',' | ' ')
                });
                if valid_chars && body.chars().any(|c| c.is_ascii_digit()) {
                    let mut fixed = String::with_capacity(body.len());
                    for ch in body.chars() {
                        match ch {
                            'z' | 'Z' => fixed.push('7'),
                            'o' | 'O' => fixed.push('0'),
                            'l' | 'I' | '|' => fixed.push('1'),
                            's' | 'S' => fixed.push('5'),
                            'B' => fixed.push('8'),
                            c if c.is_whitespace() => {}
                            c => fixed.push(c),
                        }
                    }
                    let candidate = format!("{u}. {fixed}");
                    if parse_dimension_string(&candidate).is_some() {
                        tc.raw_text = candidate.clone();
                        tc.is_dimension = true;
                        report.dimensions_recovered += 1;
                        report.notes.push(format!("Quota corretta: \"{orig}\" → \"{candidate}\""));
                        refined.push(tc);
                        continue;
                    }
                }
            }
        }

        // 2. Fuzzy-correct Italian architectural room names (e.g. "praRZO" -> "pranzo", "BA9N0" -> "BAGNO")
        //    NEVER strip trailing numbers, colons, slashes, or field values (like "Scala 1:200" or "Sezione: B")!
        let has_struct_punct = orig.chars().any(|c| matches!(c, ':' | '/' | '='));
        let has_numeric_tok = orig
            .split_whitespace()
            .any(|tok| tok.chars().any(|c| c.is_ascii_digit()) && tok.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ':' | '-')));
        if !tc.is_dimension && parse_dimension_string(&orig).is_none() && !has_struct_punct && !has_numeric_tok {
            let cleaned_word = orig.trim();
            let low = cleaned_word.to_lowercase();
            let alpha_cnt = cleaned_word.chars().filter(|c| c.is_alphabetic()).count();
            if low.chars().count() >= 4
                && alpha_cnt >= 3
                && cleaned_word.split_whitespace().count() <= 2
                && !ITALIAN_CAD_LEXICON.contains(&low.as_str())
            {
                let norm_low: String = low
                    .chars()
                    .map(|c| match c {
                        '0' => 'o',
                        '1' | '|' => 'i',
                        '5' | '$' => 's',
                        '9' => 'g',
                        c => c,
                    })
                    .collect();
                let mut best_word = None;
                let mut best_sim = 0.79;
                for &w in ITALIAN_CAD_LEXICON {
                    let sim = similarity_ratio(&norm_low, w);
                    if sim >= best_sim {
                        best_sim = sim;
                        best_word = Some(w);
                    }
                }
                if let Some(best) = best_word {
                    let all_upper = cleaned_word.chars().all(|c| !c.is_alphabetic() || c.is_uppercase());
                    let title_case = {
                        let mut chars = cleaned_word.chars();
                        chars.next().is_some_and(|c| c.is_uppercase())
                            && chars.all(|c| !c.is_alphabetic() || c.is_lowercase())
                    };
                    let best_fmt = if all_upper {
                        best.to_uppercase()
                    } else if title_case {
                        let mut chars = best.chars();
                        chars.next().map(|f| f.to_uppercase().chain(chars).collect()).unwrap_or_default()
                    } else {
                        best.to_string()
                    };
                    if best_fmt != orig {
                        tc.raw_text = best_fmt.clone();
                        report.texts_corrected += 1;
                        report.notes.push(format!("Testo corretto: \"{orig}\" → \"{best_fmt}\""));
                    }
                }
            }
        }

        refined.push(tc);
    }

    (refined, report)
}

fn is_horiz(x1: f64, y1: f64, x2: f64, y2: f64, tol_deg: f64) -> bool {
    let ang = normalize_angle_deg(x2 - x1, y2 - y1);
    ang <= tol_deg || ang >= 180.0 - tol_deg
}

fn is_vert(x1: f64, y1: f64, x2: f64, y2: f64, tol_deg: f64) -> bool {
    let ang = normalize_angle_deg(x2 - x1, y2 - y1);
    (ang - 90.0).abs() <= tol_deg
}

/// Measure fraction of sample points along segment `(x1,y1)-(x2,y2)` that hit
/// real ink in `ink_mask`.
fn line_ink_coverage(ink_mask: &GrayImage, x1: f64, y1: f64, x2: f64, y2: f64, band: isize) -> f64 {
    let (w, h) = (ink_mask.w as isize, ink_mask.h as isize);
    let dist = (x2 - x1).hypot(y2 - y1);
    let steps = (dist.ceil() as usize).max(3);
    let mut hits = 0usize;
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let px = (x1 + (x2 - x1) * t).round() as isize;
        let py = (y1 + (y2 - y1) * t).round() as isize;
        let x_lo = (px - band).max(0);
        let x_hi = (px + band).min(w - 1);
        let y_lo = (py - band).max(0);
        let y_hi = (py + band).min(h - 1);
        let mut hit = false;
        'scan: for y in y_lo..=y_hi {
            let row = (y as usize) * ink_mask.w;
            for x in x_lo..=x_hi {
                if ink_mask.data[row + x as usize] != 0 {
                    hit = true;
                    break 'scan;
                }
            }
        }
        if hit {
            hits += 1;
        }
    }
    hits as f64 / (steps + 1) as f64
}

/// Exact intersection of infinite lines `(a1, a2)` and `(b1, b2)`, or `None` if nearly parallel (`< 5°`).
pub fn line_intersection(a1: [f64; 2], a2: [f64; 2], b1: [f64; 2], b2: [f64; 2]) -> Option<[f64; 2]> {
    let (dx1, dy1) = (a2[0] - a1[0], a2[1] - a1[1]);
    let (dx2, dy2) = (b2[0] - b1[0], b2[1] - b1[1]);
    let det = dx1 * dy2 - dy1 * dx2;
    let len1 = dx1.hypot(dy1);
    let len2 = dx2.hypot(dy2);
    if len1 < 1e-6 || len2 < 1e-6 {
        return None;
    }
    if det.abs() / (len1 * len2) < 0.087 {
        return None;
    }
    let t = ((b1[0] - a1[0]) * dy2 - (b1[1] - a1[1]) * dx2) / det;
    Some([a1[0] + t * dx1, a1[1] + t * dy1])
}

/// AutoCAD-style FILLET with Radius = 0 on two 2D line segments: trims or
/// extends the nearer endpoint of each line to their exact sharp intersection.
pub fn fillet_two_lines_r0(
    a1: [f64; 2],
    a2: [f64; 2],
    b1: [f64; 2],
    b2: [f64; 2],
) -> Result<([f64; 2], [f64; 2], [f64; 2], [f64; 2]), String> {
    let Some([ix, iy]) = line_intersection(a1, a2, b1, b2) else {
        return Err("Le due linee selezionate sono parallele: impossibile applicare Fillet R=0.".into());
    };
    let snap = |p1: [f64; 2], p2: [f64; 2]| -> Result<([f64; 2], [f64; 2]), String> {
        let d1 = (p1[0] - ix).hypot(p1[1] - iy);
        let d2 = (p2[0] - ix).hypot(p2[1] - iy);
        let (n1, n2) = if d1 <= d2 { ([ix, iy], p2) } else { (p1, [ix, iy]) };
        if (n2[0] - n1[0]).hypot(n2[1] - n1[1]) < 1e-5 {
            return Err("Il Fillet R=0 annullerebbe una delle due linee.".into());
        }
        Ok((n1, n2))
    };
    let (na1, na2) = snap(a1, a2)?;
    let (nb1, nb2) = snap(b1, b2)?;
    Ok((na1, na2, nb1, nb2))
}

/// AutoCAD-style Fillet R=0 on `VectorSegment`s.
pub fn fillet_two_segments_r0(s1: &VectorSegment, s2: &VectorSegment) -> Result<(VectorSegment, VectorSegment), String> {
    let (a1, a2, b1, b2) = fillet_two_lines_r0([s1.x1, s1.y1], [s1.x2, s1.y2], [s2.x1, s2.y1], [s2.x2, s2.y2])?;
    let rebuild = |orig: &VectorSegment, p1: [f64; 2], p2: [f64; 2]| {
        let mut out = orig.clone();
        out.x1 = (p1[0] * 100.0).round() / 100.0;
        out.y1 = (p1[1] * 100.0).round() / 100.0;
        out.x2 = (p2[0] * 100.0).round() / 100.0;
        out.y2 = (p2[1] * 100.0).round() / 100.0;
        out.length_px = ((p2[0] - p1[0]).hypot(p2[1] - p1[1]) * 100.0).round() / 100.0;
        out.angle_deg = normalize_angle_deg(p2[0] - p1[0], p2[1] - p1[1]);
        out
    };
    Ok((rebuild(s1, a1, a2), rebuild(s2, b1, b2)))
}

/// Pure-geometry Auto-Fillet R=0 for Open CAD Studio `Line` entities (closes
/// orthogonal L-corners and T-junctions within `max_gap` drawing units).
pub fn auto_fillet_cad_lines(lines: &[([f64; 2], [f64; 2])], max_gap: f64) -> (Vec<([f64; 2], [f64; 2])>, usize) {
    let mut work: Vec<([f64; 2], [f64; 2])> = lines.to_vec();
    let horiz: Vec<usize> = work
        .iter()
        .enumerate()
        .filter(|(_, (a, b))| is_horiz(a[0], a[1], b[0], b[1], 5.0))
        .map(|(i, _)| i)
        .collect();
    let vert: Vec<usize> = work
        .iter()
        .enumerate()
        .filter(|(_, (a, b))| is_vert(a[0], a[1], b[0], b[1], 5.0))
        .map(|(i, _)| i)
        .collect();

    let mut closed = 0usize;
    let eps = max_gap * 0.01;
    for &hi in &horiz {
        let (mut a, mut b) = work[hi];
        let hy = (a[1] + b[1]) * 0.5;
        let (mut hx_min, mut hx_max) = (a[0].min(b[0]), a[0].max(b[0]));
        if hx_max - hx_min < eps {
            continue;
        }
        for &vi in &vert {
            let (mut c, mut d) = work[vi];
            let vx = (c[0] + d[0]) * 0.5;
            let (mut vy_min, mut vy_max) = (c[1].min(d[1]), c[1].max(d[1]));
            if vy_max - vy_min < eps {
                continue;
            }
            let mut h_dx = if (hx_min..=hx_max).contains(&vx) {
                0.0
            } else {
                (vx - hx_min).abs().min((vx - hx_max).abs())
            };
            let v_dy = if (vy_min..=vy_max).contains(&hy) {
                0.0
            } else {
                (hy - vy_min).abs().min((hy - vy_max).abs())
            };
            if h_dx > max_gap || v_dy > max_gap {
                continue;
            }
            if h_dx > eps && h_dx <= max_gap && v_dy <= max_gap {
                let near_x = if (vx - hx_min).abs() < (vx - hx_max).abs() { hx_min } else { hx_max };
                if (a[0] - near_x).abs() < (b[0] - near_x).abs() {
                    a = [vx, hy];
                } else {
                    b = [vx, hy];
                }
                work[hi] = (a, b);
                hx_min = a[0].min(b[0]);
                hx_max = a[0].max(b[0]);
                h_dx = 0.0;
                closed += 1;
            }
            if v_dy > eps && v_dy <= max_gap && h_dx <= max_gap * 0.35 {
                let near_y = if (hy - vy_min).abs() < (hy - vy_max).abs() { vy_min } else { vy_max };
                if (c[1] - near_y).abs() < (d[1] - near_y).abs() {
                    c = [vx, hy];
                } else {
                    d = [vx, hy];
                }
                work[vi] = (c, d);
                vy_min = c[1].min(d[1]);
                vy_max = c[1].max(d[1]);
                let _ = (vy_min, vy_max);
                closed += 1;
            }
        }
    }
    (work, closed)
}

/// Ink-guided local geometric AI refiner (faithful port of `refine_geometry_local_ai`):
/// 1. Squares slanted micro-caps on parallel walls
/// 2. Auto Fillet R=0 on L-corners & T-junctions (closes gaps & trims inkless overshoots)
/// 3. Closes nearby parallel double-wall faces with orthogonal end-caps where ink bridges them
pub fn refine_geometry_local_ai(
    segments: &[VectorSegment],
    gray: &GrayImage,
    max_fillet_gap_px: f64,
    close_walls: bool,
) -> (Vec<VectorSegment>, AiRefinementReport) {
    let mut report = AiRefinementReport::default();
    if segments.len() < 2 {
        return (segments.to_vec(), report);
    }

    let ink_mask = make_ink_mask(gray);
    let mut work: Vec<VectorSegment> = segments.to_vec();

    // --- Pass 1: Straighten tiny slanted end-caps (4..20 px) bridging parallel walls ---
    for seg in &mut work {
        if !seg.enabled {
            continue;
        }
        let len = (seg.x2 - seg.x1).hypot(seg.y2 - seg.y1);
        if !(4.0..=20.0).contains(&len) {
            continue;
        }
        if is_horiz(seg.x1, seg.y1, seg.x2, seg.y2, 2.0) || is_vert(seg.x1, seg.y1, seg.x2, seg.y2, 2.0) {
            continue;
        }
        let dx = (seg.x2 - seg.x1).abs();
        let dy = (seg.y2 - seg.y1).abs();
        if dx > dy * 2.5 && dy <= 4.0 {
            let y_mid = (seg.y1 + seg.y2) * 0.5;
            let best_y = [seg.y1, y_mid, seg.y2]
                .into_iter()
                .max_by(|&a, &b| {
                    line_ink_coverage(&ink_mask, seg.x1, a, seg.x2, a, 1)
                        .total_cmp(&line_ink_coverage(&ink_mask, seg.x1, b, seg.x2, b, 1))
                })
                .unwrap_or(y_mid);
            if line_ink_coverage(&ink_mask, seg.x1, best_y, seg.x2, best_y, 1) >= 0.72 {
                seg.y1 = best_y;
                seg.y2 = best_y;
                report.wall_caps_fixed += 1;
            }
        } else if dy > dx * 2.5 && dx <= 4.0 {
            let x_mid = (seg.x1 + seg.x2) * 0.5;
            let best_x = [seg.x1, x_mid, seg.x2]
                .into_iter()
                .max_by(|&a, &b| {
                    line_ink_coverage(&ink_mask, a, seg.y1, a, seg.y2, 1)
                        .total_cmp(&line_ink_coverage(&ink_mask, b, seg.y1, b, seg.y2, 1))
                })
                .unwrap_or(x_mid);
            if line_ink_coverage(&ink_mask, best_x, seg.y1, best_x, seg.y2, 1) >= 0.72 {
                seg.x1 = best_x;
                seg.x2 = best_x;
                report.wall_caps_fixed += 1;
            }
        }
    }

    // --- Pass 2: Conservative ink-verified Auto Fillet R=0 (preserves slanted walls & window openings!) ---
    let horiz_idx: Vec<usize> = work
        .iter()
        .enumerate()
        .filter(|(_, s)| s.enabled && is_horiz(s.x1, s.y1, s.x2, s.y2, 2.0))
        .map(|(i, _)| i)
        .collect();
    let vert_idx: Vec<usize> = work
        .iter()
        .enumerate()
        .filter(|(_, s)| s.enabled && is_vert(s.x1, s.y1, s.x2, s.y2, 2.0))
        .map(|(i, _)| i)
        .collect();

    let max_gap_px = max_fillet_gap_px.clamp(3.0, 5.5);
    let max_ink_gap_px = max_gap_px.max(7.5);
    let max_overshoot_px = 6.0;

    // Helper: checks whether a point already touches ANY other segment within `tol`.
    // Prevents an already-closed interior wall from being extended a second time across a double-wall cavity!
    let pt_touches_other = |segs: &[VectorSegment], skip: usize, px: f64, py: f64, tol: f64| -> bool {
        for (k, s) in segs.iter().enumerate() {
            if k == skip || !s.enabled {
                continue;
            }
            let (dx, dy) = (s.x2 - s.x1, s.y2 - s.y1);
            let l2 = dx * dx + dy * dy;
            let t = if l2 < 1e-6 { 0.0 } else { (((px - s.x1) * dx + (py - s.y1) * dy) / l2).clamp(0.0, 1.0) };
            if (px - (s.x1 + t * dx)).hypot(py - (s.y1 + t * dy)) <= tol {
                return true;
            }
        }
        false
    };

    // Pass 2A-H: For each horizontal segment, extend each DANGLING endpoint to the SINGLE CLOSEST vertical line!
    for &hi in &horiz_idx {
        let hy = (work[hi].y1 + work[hi].y2) * 0.5;
        let (hx_min, hx_max) = (work[hi].x1.min(work[hi].x2), work[hi].x1.max(work[hi].x2));
        if hx_max - hx_min < 6.0 {
            continue;
        }
        for is_left in [true, false] {
            let near_x = if is_left { hx_min } else { hx_max };
            if pt_touches_other(&work, hi, near_x, hy, 1.3) {
                continue;
            }
            let mut best: Option<(f64, f64)> = None; // (gap, target_vx)
            for &vi in &vert_idx {
                let vx = (work[vi].x1 + work[vi].x2) * 0.5;
                let (vy_min, vy_max) = (work[vi].y1.min(work[vi].y2), work[vi].y1.max(work[vi].y2));
                if vy_max - vy_min < 6.0 {
                    continue;
                }
                let h_dx = if is_left { near_x - vx } else { vx - near_x };
                if !(0.4..=max_ink_gap_px).contains(&h_dx) {
                    continue;
                }
                let v_dy = if (vy_min..=vy_max).contains(&hy) {
                    0.0
                } else {
                    (hy - vy_min).abs().min((hy - vy_max).abs())
                };
                if v_dy > max_gap_px {
                    continue;
                }
                let near_y = if (hy - vy_min).abs() < (hy - vy_max).abs() { vy_min } else { vy_max };
                let h_ink_req = if h_dx > max_gap_px { 0.68 } else { 0.60 };
                let h_ok = h_dx <= 1.2 || line_ink_coverage(&ink_mask, near_x, hy, vx, hy, 1) >= h_ink_req;
                let v_ok = v_dy <= 1.2 || line_ink_coverage(&ink_mask, vx, near_y, vx, hy, 1) >= 0.60;
                if h_ok && v_ok && best.is_none_or(|b| h_dx < b.0) {
                    best = Some((h_dx, vx));
                }
            }
            if let Some((_, vx)) = best {
                if (work[hi].x1 - near_x).abs() < (work[hi].x2 - near_x).abs() {
                    work[hi].x1 = vx;
                    work[hi].y1 = hy;
                } else {
                    work[hi].x2 = vx;
                    work[hi].y2 = hy;
                }
                report.corners_closed += 1;
            }
        }
    }

    // Pass 2A-V: For each vertical segment, extend each DANGLING endpoint to the SINGLE CLOSEST horizontal line!
    for &vi in &vert_idx {
        let vx = (work[vi].x1 + work[vi].x2) * 0.5;
        let (vy_min, vy_max) = (work[vi].y1.min(work[vi].y2), work[vi].y1.max(work[vi].y2));
        if vy_max - vy_min < 6.0 {
            continue;
        }
        for is_top in [true, false] {
            let near_y = if is_top { vy_min } else { vy_max };
            if pt_touches_other(&work, vi, vx, near_y, 1.3) {
                continue;
            }
            let mut best: Option<(f64, f64)> = None; // (gap, target_hy)
            for &hi in &horiz_idx {
                let hy = (work[hi].y1 + work[hi].y2) * 0.5;
                let (hx_min, hx_max) = (work[hi].x1.min(work[hi].x2), work[hi].x1.max(work[hi].x2));
                if hx_max - hx_min < 6.0 {
                    continue;
                }
                let v_dy = if is_top { near_y - hy } else { hy - near_y };
                if !(0.4..=max_ink_gap_px).contains(&v_dy) {
                    continue;
                }
                let h_dx = if (hx_min..=hx_max).contains(&vx) {
                    0.0
                } else {
                    (vx - hx_min).abs().min((vx - hx_max).abs())
                };
                if h_dx > 2.5 {
                    continue;
                }
                let v_ink_req = if v_dy > max_gap_px { 0.68 } else { 0.60 };
                let v_ok = v_dy <= 1.2 || line_ink_coverage(&ink_mask, vx, near_y, vx, hy, 1) >= v_ink_req;
                if v_ok && best.is_none_or(|b| v_dy < b.0) {
                    best = Some((v_dy, hy));
                }
            }
            if let Some((_, hy)) = best {
                if (work[vi].y1 - near_y).abs() < (work[vi].y2 - near_y).abs() {
                    work[vi].x1 = vx;
                    work[vi].y1 = hy;
                } else {
                    work[vi].x2 = vx;
                    work[vi].y2 = hy;
                }
                report.corners_closed += 1;
            }
        }
    }

    // Pass 2B/C: Trim tiny inkless overshoots (< 35% ink)
    for &hi in &horiz_idx {
        let hy = (work[hi].y1 + work[hi].y2) * 0.5;
        let (mut hx_min, mut hx_max) = (work[hi].x1.min(work[hi].x2), work[hi].x1.max(work[hi].x2));
        if hx_max - hx_min < 6.0 {
            continue;
        }
        for &vi in &vert_idx {
            let vx = (work[vi].x1 + work[vi].x2) * 0.5;
            let (mut vy_min, mut vy_max) = (work[vi].y1.min(work[vi].y2), work[vi].y1.max(work[vi].y2));
            if vy_max - vy_min < 6.0 {
                continue;
            }
            // B) Trim tiny vertical inkless overshoots only (< 35% ink)
            if vx >= hx_min - 2.0 && vx <= hx_max + 2.0 {
                let over_top = hy - vy_min;
                if (1.5..=max_overshoot_px).contains(&over_top) && (vy_max - hy) >= 12.0 {
                    if line_ink_coverage(&ink_mask, vx, vy_min, vx, hy - 1.5, 1) < 0.35 {
                        if work[vi].y1 < work[vi].y2 {
                            work[vi].y1 = hy;
                        } else {
                            work[vi].y2 = hy;
                        }
                        vy_min = hy;
                        report.overshoots_trimmed += 1;
                    }
                }
                let over_bot = vy_max - hy;
                if (1.5..=max_overshoot_px).contains(&over_bot) && (hy - vy_min) >= 12.0 {
                    if line_ink_coverage(&ink_mask, vx, hy + 1.5, vx, vy_max, 1) < 0.35 {
                        if work[vi].y1 > work[vi].y2 {
                            work[vi].y1 = hy;
                        } else {
                            work[vi].y2 = hy;
                        }
                        vy_max = hy;
                        report.overshoots_trimmed += 1;
                    }
                }
            }

            // C) Trim tiny horizontal inkless overshoots only (< 35% ink)
            if hy >= vy_min - 2.0 && hy <= vy_max + 2.0 {
                let over_left = vx - hx_min;
                if (1.5..=max_overshoot_px).contains(&over_left) && (hx_max - vx) >= 12.0 {
                    if line_ink_coverage(&ink_mask, hx_min, hy, vx - 1.5, hy, 1) < 0.35 {
                        if work[hi].x1 < work[hi].x2 {
                            work[hi].x1 = vx;
                        } else {
                            work[hi].x2 = vx;
                        }
                        hx_min = vx;
                        report.overshoots_trimmed += 1;
                    }
                }
                let over_right = hx_max - vx;
                if (1.5..=max_overshoot_px).contains(&over_right) && (vx - hx_min) >= 12.0 {
                    if line_ink_coverage(&ink_mask, vx + 1.5, hy, hx_max, hy, 1) < 0.35 {
                        if work[hi].x1 > work[hi].x2 {
                            work[hi].x1 = vx;
                        } else {
                            work[hi].x2 = vx;
                        }
                        hx_max = vx;
                        report.overshoots_trimmed += 1;
                    }
                }
            }
        }
    }

    // --- Pass 2d: General-angle L-corners, T-junctions & overshoot trimming (handles slanted walls!) ---
    let n_work = work.len();
    for i in 0..n_work {
        if !work[i].enabled {
            continue;
        }
        let ang_i = normalize_angle_deg(work[i].x2 - work[i].x1, work[i].y2 - work[i].y1);
        let len_i = (work[i].x2 - work[i].x1).hypot(work[i].y2 - work[i].y1);
        if len_i < 8.0 {
            continue;
        }
        // Only need general-angle pass when at least one segment is non-orthogonal (> 2 deg)
        let i_ortho = is_horiz(work[i].x1, work[i].y1, work[i].x2, work[i].y2, 2.0)
            || is_vert(work[i].x1, work[i].y1, work[i].x2, work[i].y2, 2.0);
        for j in (i + 1)..n_work {
            if !work[j].enabled {
                continue;
            }
            let j_ortho = is_horiz(work[j].x1, work[j].y1, work[j].x2, work[j].y2, 2.0)
                || is_vert(work[j].x1, work[j].y1, work[j].x2, work[j].y2, 2.0);
            if i_ortho && j_ortho {
                continue;
            }
            let ang_j = normalize_angle_deg(work[j].x2 - work[j].x1, work[j].y2 - work[j].y1);
            let adiff = {
                let d = (ang_i - ang_j).abs().rem_euclid(180.0);
                d.min(180.0 - d)
            };
            if adiff < 22.0 {
                continue;
            }
            let len_j = (work[j].x2 - work[j].x1).hypot(work[j].y2 - work[j].y1);
            if len_j < 8.0 {
                continue;
            }
            let a1 = [work[i].x1, work[i].y1];
            let a2 = [work[i].x2, work[i].y2];
            let b1 = [work[j].x1, work[j].y1];
            let b2 = [work[j].x2, work[j].y2];
            let Some([ix, iy]) = line_intersection(a1, a2, b1, b2) else { continue };

            // Signed parameter along each segment (0..len)
            let param_info = |p1: [f64; 2], p2: [f64; 2], len: f64| -> (f64, f64) {
                let ux = (p2[0] - p1[0]) / len;
                let uy = (p2[1] - p1[1]) / len;
                let t = (ix - p1[0]) * ux + (iy - p1[1]) * uy;
                let gap = if t < 0.0 {
                    -t
                } else if t > len {
                    t - len
                } else {
                    0.0
                };
                (t, gap)
            };
            let (ti, gapi) = param_info(a1, a2, len_i);
            let (tj, gapj) = param_info(b1, b2, len_j);
            let gen_gap = 7.0;
            if gapi > gen_gap || gapj > gen_gap {
                continue;
            }

            // Close L-corner or T-junction gap
            if gapi > 0.3 && gapi <= gen_gap {
                let near = if ti < 0.0 { a1 } else { a2 };
                if gapi <= 3.0 || line_ink_coverage(&ink_mask, near[0], near[1], ix, iy, 1) >= 0.50 {
                    if ti < 0.0 {
                        work[i].x1 = ix;
                        work[i].y1 = iy;
                    } else {
                        work[i].x2 = ix;
                        work[i].y2 = iy;
                    }
                    report.corners_closed += 1;
                }
            }
            if gapj > 0.3 && gapj <= gen_gap {
                let near = if tj < 0.0 { b1 } else { b2 };
                if gapj <= 3.0 || line_ink_coverage(&ink_mask, near[0], near[1], ix, iy, 1) >= 0.50 {
                    if tj < 0.0 {
                        work[j].x1 = ix;
                        work[j].y1 = iy;
                    } else {
                        work[j].x2 = ix;
                        work[j].y2 = iy;
                    }
                    report.corners_closed += 1;
                }
            }

            // Trim tiny dangling overshoot past the intersection on either segment (e.g. slanted wall stub)
            if ti > 1.2 && ti <= 7.0 && (len_i - ti) >= 12.0 && gapj <= 3.0 {
                if line_ink_coverage(&ink_mask, a1[0], a1[1], ix, iy, 1) < 0.48 {
                    work[i].x1 = ix;
                    work[i].y1 = iy;
                    report.overshoots_trimmed += 1;
                }
            } else if (len_i - ti) > 1.2 && (len_i - ti) <= 7.0 && ti >= 12.0 && gapj <= 3.0 {
                if line_ink_coverage(&ink_mask, ix, iy, a2[0], a2[1], 1) < 0.48 {
                    work[i].x2 = ix;
                    work[i].y2 = iy;
                    report.overshoots_trimmed += 1;
                }
            }
            if tj > 1.2 && tj <= 7.0 && (len_j - tj) >= 12.0 && gapi <= 3.0 {
                if line_ink_coverage(&ink_mask, b1[0], b1[1], ix, iy, 1) < 0.48 {
                    work[j].x1 = ix;
                    work[j].y1 = iy;
                    report.overshoots_trimmed += 1;
                }
            } else if (len_j - tj) > 1.2 && (len_j - tj) <= 7.0 && tj >= 12.0 && gapi <= 3.0 {
                if line_ink_coverage(&ink_mask, ix, iy, b2[0], b2[1], 1) < 0.48 {
                    work[j].x2 = ix;
                    work[j].y2 = iy;
                    report.overshoots_trimmed += 1;
                }
            }
        }
    }

    // --- Pass 2e: Ink-verified collinear bridge (heals faint 1-px threshold breaks & oblique walls) ---
    // Bridges two disjoint collinear segments ONLY when real dark ink spans the gap between them
    // (never closes empty white doorways!).
    for _bridge_pass in 0..2 {
        let mut bridged_any = false;
        let nw = work.len();
        for i in 0..nw {
            if !work[i].enabled {
                continue;
            }
            let (ax1, ay1, ax2, ay2) = (work[i].x1, work[i].y1, work[i].x2, work[i].y2);
            let alen = (ax2 - ax1).hypot(ay2 - ay1);
            if alen < 6.0 {
                continue;
            }
            let (ux, uy) = ((ax2 - ax1) / alen, (ay2 - ay1) / alen);
            let (nx, ny) = (-uy, ux);
            let a_ang = normalize_angle_deg(ax2 - ax1, ay2 - ay1);
            let a_oblique = !is_horiz(ax1, ay1, ax2, ay2, 2.0) && !is_vert(ax1, ay1, ax2, ay2, 2.0);
            let max_bridge = if a_oblique { 56.0 } else { 14.0 };
            let min_ink = if a_oblique { 0.55 } else { 0.50 };

            let mut best: Option<(usize, f64, f64, f64)> = None; // (j, gap, t_min, t_max)
            for j in (i + 1)..nw {
                if !work[j].enabled {
                    continue;
                }
                let (bx1, by1, bx2, by2) = (work[j].x1, work[j].y1, work[j].x2, work[j].y2);
                let blen = (bx2 - bx1).hypot(by2 - by1);
                if blen < 6.0 {
                    continue;
                }
                let b_ang = normalize_angle_deg(bx2 - bx1, by2 - by1);
                let adiff = {
                    let d = (a_ang - b_ang).abs().rem_euclid(180.0);
                    d.min(180.0 - d)
                };
                if adiff > 3.5 {
                    continue;
                }
                let dn1 = (bx1 - ax1) * nx + (by1 - ay1) * ny;
                let dn2 = (bx2 - ax1) * nx + (by2 - ay1) * ny;
                if dn1.abs().max(dn2.abs()) > 2.2 {
                    continue;
                }
                let t1 = (bx1 - ax1) * ux + (by1 - ay1) * uy;
                let t2 = (bx2 - ax1) * ux + (by2 - ay1) * uy;
                let (bt_min, bt_max) = (t1.min(t2), t1.max(t2));
                let (gap, gx0, gx1) = if bt_min > alen {
                    (bt_min - alen, alen, bt_min)
                } else if bt_max < 0.0 {
                    (-bt_max, bt_max, 0.0)
                } else {
                    continue;
                };
                if gap < 0.5 || gap > max_bridge {
                    continue;
                }
                let p0x = ax1 + ux * gx0;
                let p0y = ay1 + uy * gx0;
                let p1x = ax1 + ux * gx1;
                let p1y = ay1 + uy * gx1;
                if line_ink_coverage(&ink_mask, p0x, p0y, p1x, p1y, 1) >= min_ink
                    && best.is_none_or(|b| gap < b.1)
                {
                    best = Some((j, gap, bt_min.min(0.0), bt_max.max(alen)));
                }
            }
            if let Some((j, _, new_lo, new_hi)) = best {
                let (bx1, by1, bx2, by2) = (work[j].x1, work[j].y1, work[j].x2, work[j].y2);
                let blen = (bx2 - bx1).hypot(by2 - by1);
                let dn1 = (bx1 - ax1) * nx + (by1 - ay1) * ny;
                let dn2 = (bx2 - ax1) * nx + (by2 - ay1) * ny;
                let avg_n = ((dn1 + dn2) * 0.5 * blen) / (alen + blen).max(1e-6);
                work[i].x1 = ax1 + ux * new_lo + nx * avg_n;
                work[i].y1 = ay1 + uy * new_lo + ny * avg_n;
                work[i].x2 = ax1 + ux * new_hi + nx * avg_n;
                work[i].y2 = ay1 + uy * new_hi + ny * avg_n;
                work[j].enabled = false;
                report.corners_closed += 1;
                bridged_any = true;
            }
        }
        if !bridged_any {
            break;
        }
    }

    // --- Pass 3: Connect nearby parallel wall faces with orthogonal end-caps (door jambs & wall ends!) ---
    let mut new_caps: Vec<VectorSegment> = Vec::new();
    if close_walls {
        // Endpoint connectivity helper: checks if a point already touches any non-parallel segment
        let endpoint_is_open = |work: &[VectorSegment], caps: &[VectorSegment], px: f64, py: f64, skip_a: usize, skip_b: usize| {
            for (idx, s) in work.iter().enumerate() {
                if idx == skip_a || idx == skip_b || !s.enabled {
                    continue;
                }
                let (dx, dy) = (s.x2 - s.x1, s.y2 - s.y1);
                let l2 = dx * dx + dy * dy;
                let t = if l2 < 1e-6 { 0.0 } else { (((px - s.x1) * dx + (py - s.y1) * dy) / l2).clamp(0.0, 1.0) };
                if (px - (s.x1 + t * dx)).hypot(py - (s.y1 + t * dy)) <= 3.2 {
                    return false;
                }
            }
            for s in caps {
                if (px - s.x1).hypot(py - s.y1) <= 3.2 || (px - s.x2).hypot(py - s.y2) <= 3.2 {
                    return false;
                }
            }
            true
        };

        let has_existing_cap = |work: &[VectorSegment], caps: &[VectorSegment], ax: f64, ay: f64, bx: f64, by: f64| {
            for s in work.iter().chain(caps.iter()) {
                if !s.enabled {
                    continue;
                }
                let d1 = (s.x1 - ax).hypot(s.y1 - ay) + (s.x2 - bx).hypot(s.y2 - by);
                let d2 = (s.x1 - bx).hypot(s.y1 - by) + (s.x2 - ax).hypot(s.y2 - ay);
                if d1.min(d2) <= 6.5 {
                    return true;
                }
            }
            false
        };

        // 3a. Horizontal parallel double walls (2.2..36 px thick) -> vertical closing cap
        for idx_a in 0..horiz_idx.len() {
            let ia = horiz_idx[idx_a];
            let ya = (work[ia].y1 + work[ia].y2) * 0.5;
            let (xa1, xa2) = (work[ia].x1.min(work[ia].x2), work[ia].x1.max(work[ia].x2));
            if xa2 - xa1 < 7.5 {
                continue;
            }
            for idx_b in (idx_a + 1)..horiz_idx.len() {
                let ib = horiz_idx[idx_b];
                let yb = (work[ib].y1 + work[ib].y2) * 0.5;
                let (xb1, xb2) = (work[ib].x1.min(work[ib].x2), work[ib].x1.max(work[ib].x2));
                if xb2 - xb1 < 7.5 {
                    continue;
                }
                let wall_t = (yb - ya).abs();
                if !(2.2..=36.0).contains(&wall_t) || (xa2.min(xb2) - xa1.max(xb1)) < 6.0 {
                    continue;
                }
                for end_side in 0..2 {
                    let (ex_a, ex_b) = if end_side == 0 { (xa1, xb1) } else { (xa2, xb2) };
                    if (ex_a - ex_b).abs() > 7.5 {
                        continue;
                    }
                    let cap_x = (ex_a + ex_b) * 0.5;
                    if has_existing_cap(&work, &new_caps, cap_x, ya, cap_x, yb) {
                        continue;
                    }
                    let both_open = endpoint_is_open(&work, &new_caps, ex_a, ya, ia, ib)
                        && endpoint_is_open(&work, &new_caps, ex_b, yb, ia, ib);
                    let ink = line_ink_coverage(&ink_mask, cap_x, ya, cap_x, yb, 1);
                    if ink >= 0.45 || (both_open && wall_t <= 12.0 && ink >= 0.18) {
                        if end_side == 0 {
                            if work[ia].x1 < work[ia].x2 { work[ia].x1 = cap_x; work[ia].y1 = ya; } else { work[ia].x2 = cap_x; work[ia].y2 = ya; }
                            if work[ib].x1 < work[ib].x2 { work[ib].x1 = cap_x; work[ib].y1 = yb; } else { work[ib].x2 = cap_x; work[ib].y2 = yb; }
                        } else {
                            if work[ia].x1 > work[ia].x2 { work[ia].x1 = cap_x; work[ia].y1 = ya; } else { work[ia].x2 = cap_x; work[ia].y2 = ya; }
                            if work[ib].x1 > work[ib].x2 { work[ib].x1 = cap_x; work[ib].y1 = yb; } else { work[ib].x2 = cap_x; work[ib].y2 = yb; }
                        }
                        new_caps.push(VectorSegment {
                            id: format!("seg_cap_{}", work.len() + new_caps.len()),
                            x1: cap_x,
                            y1: ya,
                            x2: cap_x,
                            y2: yb,
                            length_px: wall_t,
                            angle_deg: 90.0,
                            layer: "MURI".to_string(),
                            source: "ai_refiner".to_string(),
                            enabled: true,
                        });
                        report.wall_caps_fixed += 1;
                    }
                }
            }
        }

        // 3b. Vertical parallel double walls (2.2..36 px thick) -> horizontal closing cap
        for idx_a in 0..vert_idx.len() {
            let ia = vert_idx[idx_a];
            let xa = (work[ia].x1 + work[ia].x2) * 0.5;
            let (ya1, ya2) = (work[ia].y1.min(work[ia].y2), work[ia].y1.max(work[ia].y2));
            if ya2 - ya1 < 7.5 {
                continue;
            }
            for idx_b in (idx_a + 1)..vert_idx.len() {
                let ib = vert_idx[idx_b];
                let xb = (work[ib].x1 + work[ib].x2) * 0.5;
                let (yb1, yb2) = (work[ib].y1.min(work[ib].y2), work[ib].y1.max(work[ib].y2));
                if yb2 - yb1 < 7.5 {
                    continue;
                }
                let wall_t = (xb - xa).abs();
                if !(2.2..=36.0).contains(&wall_t) || (ya2.min(yb2) - ya1.max(yb1)) < 6.0 {
                    continue;
                }
                for end_side in 0..2 {
                    let (ey_a, ey_b) = if end_side == 0 { (ya1, yb1) } else { (ya2, yb2) };
                    if (ey_a - ey_b).abs() > 7.5 {
                        continue;
                    }
                    let cap_y = (ey_a + ey_b) * 0.5;
                    if has_existing_cap(&work, &new_caps, xa, cap_y, xb, cap_y) {
                        continue;
                    }
                    let both_open = endpoint_is_open(&work, &new_caps, xa, ey_a, ia, ib)
                        && endpoint_is_open(&work, &new_caps, xb, ey_b, ia, ib);
                    let ink = line_ink_coverage(&ink_mask, xa, cap_y, xb, cap_y, 1);
                    if ink >= 0.45 || (both_open && wall_t <= 12.0 && ink >= 0.18) {
                        if end_side == 0 {
                            if work[ia].y1 < work[ia].y2 { work[ia].y1 = cap_y; work[ia].x1 = xa; } else { work[ia].y2 = cap_y; work[ia].x2 = xa; }
                            if work[ib].y1 < work[ib].y2 { work[ib].y1 = cap_y; work[ib].x1 = xb; } else { work[ib].y2 = cap_y; work[ib].x2 = xb; }
                        } else {
                            if work[ia].y1 > work[ia].y2 { work[ia].y1 = cap_y; work[ia].x1 = xa; } else { work[ia].y2 = cap_y; work[ia].x2 = xa; }
                            if work[ib].y1 > work[ib].y2 { work[ib].y1 = cap_y; work[ib].x1 = xb; } else { work[ib].y2 = cap_y; work[ib].x2 = xb; }
                        }
                        new_caps.push(VectorSegment {
                            id: format!("seg_cap_{}", work.len() + new_caps.len()),
                            x1: xa,
                            y1: cap_y,
                            x2: xb,
                            y2: cap_y,
                            length_px: wall_t,
                            angle_deg: 0.0,
                            layer: "MURI".to_string(),
                            source: "ai_refiner".to_string(),
                            enabled: true,
                        });
                        report.wall_caps_fixed += 1;
                    }
                }
            }
        }

        // Lock collinear horizontal/vertical wall axes FIRST so enclosing wall faces are
        // 100% straight and parallel before constructing window glass & full-depth jambs!
        align_collinear_ortho_runs(&mut work, 2.0, 2.2);

        // 3c. Close window jambs (spallette) at both ends of any centered glass line inside a genuine
        //     structural double wall, and align glass line parallel to walls!
        let mut window_jambs: Vec<VectorSegment> = Vec::new();
        let n_now = work.len();
        for i in 0..n_now {
            if !work[i].enabled {
                continue;
            }
            let s = work[i].clone();
            let slen = (s.x2 - s.x1).hypot(s.y2 - s.y1);
            let max_win_len = ((gray.w.max(gray.h) as f64) * 0.055).clamp(65.0, 140.0);
            if !(12.0..=max_win_len).contains(&slen) {
                continue;
            }
            let (ux, uy) = ((s.x2 - s.x1) / slen, (s.y2 - s.y1) / slen);
            let (nx, ny) = (-uy, ux);
            let s_ang = normalize_angle_deg(s.x2 - s.x1, s.y2 - s.y1);

            let mut best_pos: Option<(usize, f64)> = None;
            let mut best_neg: Option<(usize, f64)> = None;
            let min_wall_len = slen * 0.90;
            let mut is_collinear_wall_piece = false;
            let mut stair_stack_cnt = 0usize;

            for j in 0..n_now {
                if j == i || !work[j].enabled {
                    continue;
                }
                let t = &work[j];
                let tlen = (t.x2 - t.x1).hypot(t.y2 - t.y1);
                let t_ang = normalize_angle_deg(t.x2 - t.x1, t.y2 - t.y1);
                let adiff = {
                    let d = (s_ang - t_ang).abs().rem_euclid(180.0);
                    d.min(180.0 - d)
                };
                if adiff > 4.5 {
                    continue;
                }
                let d1 = (t.x1 - s.x1) * nx + (t.y1 - s.y1) * ny;
                let d2 = (t.x2 - s.x1) * nx + (t.y2 - s.y1) * ny;
                let t1 = (t.x1 - s.x1) * ux + (t.y1 - s.y1) * uy;
                let t2 = (t.x2 - s.x1) * ux + (t.y2 - s.y1) * uy;
                let (tmin, tmax) = (t1.min(t2), t1.max(t2));
                let ov = slen.min(tmax) - 0.0f64.max(tmin);

                // Count stacked parallel segments within ±64 px (staircase treads & U-turn landing arrows!)
                // Note: no upper length cap so half-treads or shorter landing bars still see the full stair stack!
                let avg_d_all = 0.5 * (d1 + d2);
                if (4.0..=64.0).contains(&avg_d_all.abs()) && ov >= slen * 0.60 && tlen >= slen * 0.60 {
                    stair_stack_cnt += 1;
                }

                // A split segment of a continuous structural wall face (e.g. bottom wall
                // behind a staircase) has collinear wall continuations right next to its
                // endpoints at the same transverse coordinate; a true window glass midline
                // terminates at both jambs with empty wall cavity outside!
                if d1.abs().max(d2.abs()) <= 1.5 && tlen >= 12.0 {
                    let near_lo = (tmax >= -6.0 && tmax <= 4.0) && tmin < -8.0;
                    let near_hi = (tmin >= slen - 4.0 && tmin <= slen + 6.0) && tmax > slen + 8.0;
                    if near_lo || near_hi {
                        is_collinear_wall_piece = true;
                        break;
                    }
                }

                if tlen < min_wall_len {
                    continue;
                }
                if d1 * d2 <= 0.0 {
                    continue;
                }
                let avg_d = 0.5 * (d1 + d2);
                if !(1.5..=16.0).contains(&avg_d.abs()) {
                    continue;
                }
                if ov < slen * 0.72 {
                    continue;
                }
                if avg_d > 0.0 {
                    if best_pos.is_none_or(|b| avg_d < b.1) {
                        best_pos = Some((j, avg_d));
                    }
                } else if best_neg.is_none_or(|b| avg_d.abs() < b.1.abs()) {
                    best_neg = Some((j, avg_d));
                }
            }

            if is_collinear_wall_piece || stair_stack_cnt >= 4 {
                continue;
            }

            if let (Some((jp, dp)), Some((jn, dn))) = (best_pos, best_neg) {
                let wall_t = dp - dn; // dn < 0, dp > 0
                let balance = dp.min(dn.abs()) / dp.max(dn.abs()).max(1e-6);
                let jp_len = (work[jp].x2 - work[jp].x1).hypot(work[jp].y2 - work[jp].y1);
                let jn_len = (work[jn].x2 - work[jn].x1).hypot(work[jn].y2 - work[jn].y1);
                // Reject wide non-wall cavities (e.g. stair landing > 18 px) AND equal-length
                // 3-line interior partition/counter walls where no enclosing wall extends past the span!
                let max_wt = if jp_len.max(jn_len) >= slen * 1.5 { 28.0 } else { 18.0 };
                let enclosed_in_longer_wall = jp_len.max(jn_len) >= slen * 1.22;
                if (4.0..=max_wt).contains(&wall_t) && balance >= 0.25 && enclosed_in_longer_wall {
                    // Use the exact wall direction from the longer enclosing wall face so the
                    // window glass line and BOTH jambs are 100% parallel / perpendicular to the wall!
                    let wf = &work[jp];
                    let wlen = (wf.x2 - wf.x1).hypot(wf.y2 - wf.y1).max(1e-6);
                    let (mut wux, mut wuy) = ((wf.x2 - wf.x1) / wlen, (wf.y2 - wf.y1) / wlen);
                    if wux * ux + wuy * uy < 0.0 {
                        wux = -wux;
                        wuy = -wuy;
                    }
                    let (wnx, wny) = (-wuy, wux);
                    // Project wall face coordinates along wall normal (wnx, wny)
                    let n_pos = 0.5 * ((work[jp].x1 * wnx + work[jp].y1 * wny) + (work[jp].x2 * wnx + work[jp].y2 * wny));
                    let n_neg = 0.5 * ((work[jn].x1 * wnx + work[jn].y1 * wny) + (work[jn].x2 * wnx + work[jn].y2 * wny));
                    let n_mid = 0.5 * (n_pos + n_neg);
                    let u1 = s.x1 * wux + s.y1 * wuy;
                    let u2 = s.x2 * wux + s.y2 * wuy;
                    let (mut u_lo, mut u_hi) = (u1.min(u2), u1.max(u2));

                    // Replace only short partial jamb stubs near either end; NEVER disable long
                    // structural corner walls or add a duplicate jamb right beside a slanted corner!
                    // Only TRANSVERSE segments (>= 40 deg from window) can bound a window end!
                    for (end_idx, u_end) in [u_lo, u_hi].into_iter().enumerate() {
                        let ax = wux * u_end + wnx * n_neg;
                        let ay = wuy * u_end + wny * n_neg;
                        let bx = wux * u_end + wnx * n_pos;
                        let by = wuy * u_end + wny * n_pos;
                        let mx = 0.5 * (ax + bx);
                        let my = 0.5 * (ay + by);
                        let mut already_bounded_by_wall: Option<[f64; 2]> = None;
                        for k in 0..n_now {
                            if k == i || k == jp || k == jn || !work[k].enabled {
                                continue;
                            }
                            let sk = &work[k];
                            let k_ang = normalize_angle_deg(sk.x2 - sk.x1, sk.y2 - sk.y1);
                            let kadiff = {
                                let d = (s_ang - k_ang).abs().rem_euclid(180.0);
                                d.min(180.0 - d)
                            };
                            if kadiff < 40.0 {
                                continue;
                            }
                            let klen = (sk.x2 - sk.x1).hypot(sk.y2 - sk.y1);
                            let (dx, dy) = (sk.x2 - sk.x1, sk.y2 - sk.y1);
                            let l2 = dx * dx + dy * dy;
                            let t_raw = if l2 < 1e-6 { 0.0 } else { ((mx - sk.x1) * dx + (my - sk.y1) * dy) / l2 };
                            let margin_t = if klen > wall_t * 2.5 { (wall_t / klen).min(0.25) } else { 0.0 };
                            let t = t_raw.clamp(-margin_t, 1.0 + margin_t);
                            let d_mid = (mx - (sk.x1 + t * dx)).hypot(my - (sk.y1 + t * dy));
                            if klen > wall_t * 1.45 {
                                if d_mid <= 4.2 {
                                    // Intersect this transverse structural wall with the window midline
                                    let m1 = [wux * u_lo + wnx * n_mid, wuy * u_lo + wny * n_mid];
                                    let m2 = [wux * u_hi + wnx * n_mid, wuy * u_hi + wny * n_mid];
                                    already_bounded_by_wall =
                                        line_intersection(m1, m2, [sk.x1, sk.y1], [sk.x2, sk.y2]).or(Some([mx, my]));
                                }
                                continue;
                            }
                            let kmx = 0.5 * (sk.x1 + sk.x2);
                            let kmy = 0.5 * (sk.y1 + sk.y2);
                            if (kmx - mx).hypot(kmy - my) <= 3.5 {
                                work[k].enabled = false;
                            }
                        }
                        if let Some([ix, iy]) = already_bounded_by_wall {
                            let u_snap = ix * wux + iy * wuy;
                            if end_idx == 0 {
                                u_lo = u_snap;
                            } else {
                                u_hi = u_snap;
                            }
                        } else if !has_existing_cap(&window_jambs, &[], ax, ay, bx, by) {
                            window_jambs.push(VectorSegment {
                                id: format!("seg_wjamb_{}", work.len() + new_caps.len() + window_jambs.len()),
                                x1: ax,
                                y1: ay,
                                x2: bx,
                                y2: by,
                                length_px: (n_pos - n_neg).abs(),
                                angle_deg: normalize_angle_deg(bx - ax, by - ay),
                                layer: "FINESTRE".to_string(),
                                source: "window_jamb".to_string(),
                                enabled: true,
                            });
                            report.wall_caps_fixed += 1;
                        }
                    }

                    // Snap glass line cleanly onto exact wall midline & parallel to walls
                    work[i].x1 = wux * u_lo + wnx * n_mid;
                    work[i].y1 = wuy * u_lo + wny * n_mid;
                    work[i].x2 = wux * u_hi + wnx * n_mid;
                    work[i].y2 = wuy * u_hi + wny * n_mid;
                    work[i].layer = "FINESTRE".to_string();
                }
            }
        }
        // 3d. Oblique double-wall continuity & slanted window detector:
        //     On 15°–75° slanted walls (e.g. 20° exterior walls), 3 parallel slanted lines
        //     only 3 px apart often fuse during skeletonization, breaking the inner wall face
        //     and hiding the slanted window. For any long oblique wall pair, align/complete
        //     the inner wall parallel to the outer wall, clean trapped skeleton debris, and
        //     detect real dark-ink window glass runs directly on the normalized grayscale!
        let norm_gray = crate::raster2dxf::preprocess::normalize_scan_gray(gray);
        // First unite any split collinear oblique wall runs (e.g. a 20° outer wall split by a slanted window)
        for _op in 0..2 {
            let nw = work.len();
            let mut merged_ob = false;
            for i in 0..nw {
                if !work[i].enabled
                    || is_horiz(work[i].x1, work[i].y1, work[i].x2, work[i].y2, 2.5)
                    || is_vert(work[i].x1, work[i].y1, work[i].x2, work[i].y2, 2.5)
                {
                    continue;
                }
                let (ax1, ay1, ax2, ay2) = (work[i].x1, work[i].y1, work[i].x2, work[i].y2);
                let alen = (ax2 - ax1).hypot(ay2 - ay1);
                if alen < 18.0 {
                    continue;
                }
                let (ux, uy) = ((ax2 - ax1) / alen, (ay2 - ay1) / alen);
                let (nx, ny) = (-uy, ux);
                let a_ang = normalize_angle_deg(ax2 - ax1, ay2 - ay1);
                for j in (i + 1)..nw {
                    if !work[j].enabled {
                        continue;
                    }
                    let (bx1, by1, bx2, by2) = (work[j].x1, work[j].y1, work[j].x2, work[j].y2);
                    let blen = (bx2 - bx1).hypot(by2 - by1);
                    if blen < 14.0 {
                        continue;
                    }
                    let b_ang = normalize_angle_deg(bx2 - bx1, by2 - by1);
                    let adiff = {
                        let d = (a_ang - b_ang).abs().rem_euclid(180.0);
                        d.min(180.0 - d)
                    };
                    if adiff > 4.5 {
                        continue;
                    }
                    let dn1 = (bx1 - ax1) * nx + (by1 - ay1) * ny;
                    let dn2 = (bx2 - ax1) * nx + (by2 - ay1) * ny;
                    if dn1.abs().max(dn2.abs()) > 2.6 {
                        continue;
                    }
                    let t1 = (bx1 - ax1) * ux + (by1 - ay1) * uy;
                    let t2 = (bx2 - ax1) * ux + (by2 - ay1) * uy;
                    let (bt_min, bt_max) = (t1.min(t2), t1.max(t2));
                    let gap = (bt_min - alen).max(-bt_max).max(0.0);
                    if gap <= 48.0 {
                        let new_lo = bt_min.min(0.0);
                        let new_hi = bt_max.max(alen);
                        let avg_n = ((dn1 + dn2) * 0.5 * blen) / (alen + blen).max(1e-6);
                        work[i].x1 = ax1 + ux * new_lo + nx * avg_n;
                        work[i].y1 = ay1 + uy * new_lo + ny * avg_n;
                        work[i].x2 = ax1 + ux * new_hi + nx * avg_n;
                        work[i].y2 = ay1 + uy * new_hi + ny * avg_n;
                        work[j].enabled = false;
                        merged_ob = true;
                        break;
                    }
                }
            }
            if !merged_ob {
                break;
            }
        }
        let oblique_idxs: Vec<usize> = (0..work.len())
            .filter(|&i| {
                work[i].enabled
                    && !is_horiz(work[i].x1, work[i].y1, work[i].x2, work[i].y2, 2.5)
                    && !is_vert(work[i].x1, work[i].y1, work[i].x2, work[i].y2, 2.5)
                    && (work[i].x2 - work[i].x1).hypot(work[i].y2 - work[i].y1) >= 28.0
            })
            .collect();
        let mut oblique_done = vec![false; work.len()];
        let mut oblique_windows: Vec<VectorSegment> = Vec::new();

        for &ia in &oblique_idxs {
            if !work[ia].enabled || oblique_done[ia] {
                continue;
            }
            let sa = work[ia].clone();
            let alen = (sa.x2 - sa.x1).hypot(sa.y2 - sa.y1);
            let (ux, uy) = ((sa.x2 - sa.x1) / alen, (sa.y2 - sa.y1) / alen);
            let (nx, ny) = (-uy, ux);
            let a_ang = normalize_angle_deg(sa.x2 - sa.x1, sa.y2 - sa.y1);
            let na = sa.x1 * nx + sa.y1 * ny;
            let ua1 = sa.x1 * ux + sa.y1 * uy;
            let ua2 = sa.x2 * ux + sa.y2 * uy;
            let (ua_lo, ua_hi) = (ua1.min(ua2), ua1.max(ua2));

            // Find parallel oblique inner wall segment(s) on the same side (4.5..18 px away)
            let mut inner_cands: Vec<(usize, f64, f64, f64, f64)> = Vec::new(); // (idx, signed_d, u_lo, u_hi, len)
            for j in 0..work.len() {
                if j == ia || !work[j].enabled || oblique_done[j] {
                    continue;
                }
                let sb = &work[j];
                let blen = (sb.x2 - sb.x1).hypot(sb.y2 - sb.y1);
                if blen < 10.0 {
                    continue;
                }
                let b_ang = normalize_angle_deg(sb.x2 - sb.x1, sb.y2 - sb.y1);
                let adiff = {
                    let d = (a_ang - b_ang).abs().rem_euclid(180.0);
                    d.min(180.0 - d)
                };
                if adiff > 8.5 {
                    continue;
                }
                let d1 = (sb.x1 - sa.x1) * nx + (sb.y1 - sa.y1) * ny;
                let d2 = (sb.x2 - sa.x1) * nx + (sb.y2 - sa.y1) * ny;
                if d1 * d2 <= 0.0 {
                    continue;
                }
                let avg_d = 0.5 * (d1 + d2);
                if !(4.5..=18.0).contains(&avg_d.abs()) {
                    continue;
                }
                let ub1 = sb.x1 * ux + sb.y1 * uy;
                let ub2 = sb.x2 * ux + sb.y2 * uy;
                let (ub_lo, ub_hi) = (ub1.min(ub2), ub1.max(ub2));
                let ov = ua_hi.min(ub_hi) - ua_lo.max(ub_lo);
                if ov >= blen * 0.55 {
                    inner_cands.push((j, avg_d, ub_lo, ub_hi, blen));
                }
            }
            if inner_cands.is_empty() {
                continue;
            }
            // Pick the dominant side (longest total inner wall length)
            let pos_len: f64 = inner_cands.iter().filter(|c| c.1 > 0.0).map(|c| c.4).sum();
            let neg_len: f64 = inner_cands.iter().filter(|c| c.1 < 0.0).map(|c| c.4).sum();
            let side_pos = pos_len >= neg_len;
            let side_cands: Vec<(usize, f64, f64, f64, f64)> = inner_cands
                .into_iter()
                .filter(|c| (c.1 > 0.0) == side_pos)
                .collect();
            let total_inner: f64 = side_cands.iter().map(|c| c.4).sum();
            if total_inner < alen * 0.35 {
                continue;
            }
            let w_d: f64 = side_cands.iter().map(|c| c.1 * c.4).sum::<f64>() / total_inner.max(1e-6);
            let nb = na + w_d;
            let ib_lo = side_cands.iter().map(|c| c.2).fold(f64::MAX, f64::min);
            let ib_hi = side_cands.iter().map(|c| c.3).fold(f64::MIN, f64::max);
            // Keep inner wall straight & continuous across any fused slanted window!
            let primary_b = side_cands.iter().max_by(|a, b| a.4.total_cmp(&b.4)).unwrap().0;
            work[primary_b].x1 = ux * ib_lo + nx * nb;
            work[primary_b].y1 = uy * ib_lo + ny * nb;
            work[primary_b].x2 = ux * ib_hi + nx * nb;
            work[primary_b].y2 = uy * ib_hi + ny * nb;
            oblique_done[ia] = true;
            oblique_done[primary_b] = true;
            for &(j, _, _, _, _) in &side_cands {
                if j != primary_b {
                    work[j].enabled = false;
                    oblique_done[j] = true;
                }
            }

            // Disable short jagged skeleton debris (< 20 px) trapped inside/on this oblique cavity
            let n_lo = na.min(nb);
            let n_hi = na.max(nb);
            let u_cav_lo = ua_lo.max(ib_lo) + 2.0;
            let u_cav_hi = ua_hi.min(ib_hi) - 2.0;
            if u_cav_hi - u_cav_lo < 18.0 {
                continue;
            }
            for k in 0..work.len() {
                if k == ia || k == primary_b || !work[k].enabled {
                    continue;
                }
                let sk = &work[k];
                let klen = (sk.x2 - sk.x1).hypot(sk.y2 - sk.y1);
                if klen > 22.0 {
                    continue;
                }
                let ku1 = sk.x1 * ux + sk.y1 * uy;
                let ku2 = sk.x2 * ux + sk.y2 * uy;
                let kn1 = sk.x1 * nx + sk.y1 * ny;
                let kn2 = sk.x2 * nx + sk.y2 * ny;
                if ku1.min(ku2) >= u_cav_lo - 2.0
                    && ku1.max(ku2) <= u_cav_hi + 2.0
                    && kn1.min(kn2) >= n_lo - 2.5
                    && kn1.max(kn2) <= n_hi + 2.5
                {
                    work[k].enabled = false;
                }
            }

            // Sample normalized grayscale directly along the oblique wall midline (n_mid)
            // to detect genuine slanted window glass runs!
            let n_mid = 0.5 * (na + nb);
            let steps = ((u_cav_hi - u_cav_lo).floor() as usize).max(1);
            let mut dark_run = vec![false; steps];
            for s_idx in 0..steps {
                let u = u_cav_lo + s_idx as f64;
                let px = ux * u + nx * n_mid;
                let py = uy * u + ny * n_mid;
                let mut min_v = 255u8;
                // The glass may be off centre: look at the middle of the cavity,
                // well away from both wall faces.
                let half = ((n_hi - n_lo) * 0.22).max(0.8);
                for dn in [-half, -half * 0.5, 0.0, half * 0.5, half] {
                    let sx = (px + nx * dn).round() as isize;
                    let sy = (py + ny * dn).round() as isize;
                    if sx >= 0 && sy >= 0 && (sx as usize) < norm_gray.w && (sy as usize) < norm_gray.h {
                        min_v = min_v.min(norm_gray.data[sy as usize * norm_gray.w + sx as usize]);
                    }
                }
                dark_run[s_idx] = min_v < 210;
            }
            // Bridge tiny 1-2 px anti-aliasing dips inside a window glass run
            for s_idx in 1..steps.saturating_sub(2) {
                if !dark_run[s_idx] && dark_run[s_idx - 1] && (dark_run[s_idx + 1] || dark_run[s_idx + 2]) {
                    dark_run[s_idx] = true;
                }
            }
            let mut pos = 0usize;
            while pos < steps {
                if !dark_run[pos] {
                    pos += 1;
                    continue;
                }
                let start = pos;
                while pos < steps && dark_run[pos] {
                    pos += 1;
                }
                let run_len = (pos - start) as f64;
                if (14.0..=95.0).contains(&run_len) {
                    let w_lo = u_cav_lo + start as f64;
                    let w_hi = u_cav_lo + (pos - 1) as f64;
                    let base_id = work.len() + new_caps.len() + window_jambs.len() + oblique_windows.len();
                    // Glass midline (100% parallel to slanted wall)
                    oblique_windows.push(VectorSegment {
                        id: format!("seg_owin_{base_id}"),
                        x1: ux * w_lo + nx * n_mid,
                        y1: uy * w_lo + ny * n_mid,
                        x2: ux * w_hi + nx * n_mid,
                        y2: uy * w_hi + ny * n_mid,
                        length_px: w_hi - w_lo,
                        angle_deg: a_ang,
                        layer: "FINESTRE".to_string(),
                        source: "oblique_window".to_string(),
                        enabled: true,
                    });
                    // Both perpendicular jambs (spallette) spanning exact wall thickness
                    for (ji, u_end) in [w_lo, w_hi].into_iter().enumerate() {
                        let ax = ux * u_end + nx * n_lo;
                        let ay = uy * u_end + ny * n_lo;
                        let bx = ux * u_end + nx * n_hi;
                        let by = uy * u_end + ny * n_hi;
                        oblique_windows.push(VectorSegment {
                            id: format!("seg_owjamb_{base_id}_{ji}"),
                            x1: ax,
                            y1: ay,
                            x2: bx,
                            y2: by,
                            length_px: (n_hi - n_lo).abs(),
                            angle_deg: normalize_angle_deg(bx - ax, by - ay),
                            layer: "FINESTRE".to_string(),
                            source: "window_jamb".to_string(),
                            enabled: true,
                        });
                    }
                    report.wall_caps_fixed += 2;
                }
            }
        }
        new_caps.extend(window_jambs);
        new_caps.extend(oblique_windows);
    }

    work.extend(new_caps);

    // --- Pass 4: Axis-preserving T-junction extension/trim (ONLY along each segment's own line!) ---
    // Never shifts a segment sideways: computes exact line-line intersection so orthogonal walls stay 100% straight!
    let n_final = work.len();
    let is_connected = |segs: &[VectorSegment], skip: usize, px: f64, py: f64| -> bool {
        for (k, s) in segs.iter().enumerate() {
            if k == skip || !s.enabled {
                continue;
            }
            let (dx, dy) = (s.x2 - s.x1, s.y2 - s.y1);
            let l2 = dx * dx + dy * dy;
            let t = if l2 < 1e-6 { 0.0 } else { (((px - s.x1) * dx + (py - s.y1) * dy) / l2).clamp(0.0, 1.0) };
            if (px - (s.x1 + t * dx)).hypot(py - (s.y1 + t * dy)) <= 1.2 {
                return true;
            }
        }
        false
    };

    for i in 0..n_final {
        if !work[i].enabled || work[i].source == "window_jamb" || work[i].source == "oblique_window" {
            continue;
        }
        let a1 = [work[i].x1, work[i].y1];
        let a2 = [work[i].x2, work[i].y2];
        let len_i = (a2[0] - a1[0]).hypot(a2[1] - a1[1]);
        if len_i < 3.0 {
            continue;
        }
        let ang_i = normalize_angle_deg(a2[0] - a1[0], a2[1] - a1[1]);
        let (ux, uy) = ((a2[0] - a1[0]) / len_i, (a2[1] - a1[1]) / len_i);

        for end_k in 0..2 {
            let p = if end_k == 0 { a1 } else { a2 };
            if is_connected(&work, i, p[0], p[1]) {
                continue;
            }
            let mut best: Option<([f64; 2], f64)> = None;
            for j in 0..n_final {
                if j == i || !work[j].enabled {
                    continue;
                }
                let b1 = [work[j].x1, work[j].y1];
                let b2 = [work[j].x2, work[j].y2];
                let ang_j = normalize_angle_deg(b2[0] - b1[0], b2[1] - b1[1]);
                let adiff = {
                    let d = (ang_i - ang_j).abs().rem_euclid(180.0);
                    d.min(180.0 - d)
                };
                if adiff < 35.0 {
                    continue;
                }
                let Some([ix, iy]) = line_intersection(a1, a2, b1, b2) else { continue };
                let dist = (ix - p[0]).hypot(iy - p[1]);
                if dist <= 0.05 || dist > 3.6 {
                    continue;
                }
                // Intersection must lie ON segment j (within 2 px margin)
                let (jdx, jdy) = (b2[0] - b1[0], b2[1] - b1[1]);
                let jlen = jdx.hypot(jdy);
                if jlen < 1e-6 {
                    continue;
                }
                let jt = ((ix - b1[0]) * jdx + (iy - b1[1]) * jdy) / jlen;
                if jt < -2.0 || jt > jlen + 2.0 {
                    continue;
                }
                // Must extend or tiny-trim without collapsing segment i, and require ink if extending > 1.3 px
                let it = (ix - a1[0]) * ux + (iy - a1[1]) * uy;
                let ok_dir = if end_k == 0 { it < len_i - 3.0 } else { it > 3.0 };
                let is_ext = if end_k == 0 { it < 0.0 } else { it > len_i };
                let ink_ok = !is_ext || dist <= 1.3 || line_ink_coverage(&ink_mask, p[0], p[1], ix, iy, 1) >= 0.55;
                if ok_dir && ink_ok && best.is_none_or(|b| dist < b.1) {
                    best = Some(([ix, iy], dist));
                }
            }
            if let Some(([ix, iy], _)) = best {
                if end_k == 0 {
                    work[i].x1 = ix;
                    work[i].y1 = iy;
                } else {
                    work[i].x2 = ix;
                    work[i].y2 = iy;
                }
                report.corners_closed += 1;
            }
        }
    }

    // --- Pass 5: Global Collinear Axis Locking (eliminates all micro-divergences along straight walls!) ---
    align_collinear_ortho_runs(&mut work, 2.0, 2.2);

    let out = work
        .into_iter()
        .filter_map(|mut s| {
            if !s.enabled {
                return None;
            }
            let len = (s.x2 - s.x1).hypot(s.y2 - s.y1);
            if len < 2.0 {
                return None;
            }
            s.x1 = (s.x1 * 100.0).round() / 100.0;
            s.y1 = (s.y1 * 100.0).round() / 100.0;
            s.x2 = (s.x2 * 100.0).round() / 100.0;
            s.y2 = (s.y2 * 100.0).round() / 100.0;
            s.length_px = (len * 100.0).round() / 100.0;
            s.angle_deg = normalize_angle_deg(s.x2 - s.x1, s.y2 - s.y1);
            Some(s)
        })
        .collect();

    (out, report)
}

/// Lock every nearly-horizontal or nearly-vertical collinear wall run onto a
/// single length-weighted exact coordinate (`Y` for horizontal runs, `X` for
/// vertical runs), and update any perpendicular endpoints touching that run.
/// Guarantees razor-straight parallel walls with zero kinks at T-junctions or windows!
fn align_collinear_ortho_runs(work: &mut [VectorSegment], angle_tol_deg: f64, coord_tol_px: f64) {
    let n = work.len();
    for is_horiz_pass in [true, false] {
        // Collect (idx, coord, span_min, span_max, len)
        let mut items: Vec<(usize, f64, f64, f64, f64)> = Vec::new();
        for (i, s) in work.iter().enumerate() {
            if !s.enabled {
                continue;
            }
            let len = (s.x2 - s.x1).hypot(s.y2 - s.y1);
            if len < 3.0 {
                continue;
            }
            // Keep strict angle tolerance (never snap 5° slanted wall segments to 90°!)
            let tol = angle_tol_deg;
            let ok = if is_horiz_pass {
                is_horiz(s.x1, s.y1, s.x2, s.y2, tol)
            } else {
                is_vert(s.x1, s.y1, s.x2, s.y2, tol)
            };
            if !ok {
                continue;
            }
            let (coord, smin, smax) = if is_horiz_pass {
                (0.5 * (s.y1 + s.y2), s.x1.min(s.x2), s.x1.max(s.x2))
            } else {
                (0.5 * (s.x1 + s.x2), s.y1.min(s.y2), s.y1.max(s.y2))
            };
            items.push((i, coord, smin, smax, len));
        }

        // Longest segments seed each collinear axis cluster
        items.sort_by(|a, b| b.4.total_cmp(&a.4));
        let mut used = vec![false; items.len()];

        for a in 0..items.len() {
            if used[a] {
                continue;
            }
            used[a] = true;
            let mut members = vec![a];
            let mut w_sum = items[a].4;
            let mut c_sum = items[a].1 * items[a].4;
            let mut span_lo = items[a].2;
            let mut span_hi = items[a].3;

            let mut grew = true;
            while grew {
                grew = false;
                let cur_c = c_sum / w_sum;
                for b in (a + 1)..items.len() {
                    if used[b] {
                        continue;
                    }
                    if (items[b].1 - cur_c).abs() > coord_tol_px {
                        continue;
                    }
                    // Never collapse a real thin double wall (>= 2.1 px apart), while still
                    // merging duplicate 1..2 px skeleton traces of a single thick glass/wall stroke!
                    let overlap = items[b].3.min(span_hi) - items[b].2.max(span_lo);
                    if overlap >= 4.0 && (items[b].1 - cur_c).abs() >= 2.1 {
                        continue;
                    }
                    // Must sit along the same wall line (touching or separated by at most a doorway/window <= 80 px)
                    if items[b].2 <= span_hi + 80.0 && items[b].3 >= span_lo - 80.0 {
                        used[b] = true;
                        members.push(b);
                        c_sum += items[b].1 * items[b].4;
                        w_sum += items[b].4;
                        span_lo = span_lo.min(items[b].2);
                        span_hi = span_hi.max(items[b].3);
                        grew = true;
                    }
                }
            }

            let locked_c = c_sum / w_sum;
            for &mi in &members {
                let idx = items[mi].0;
                if is_horiz_pass {
                    work[idx].y1 = locked_c;
                    work[idx].y2 = locked_c;
                } else {
                    work[idx].x1 = locked_c;
                    work[idx].x2 = locked_c;
                }
            }

            // Keep perpendicular segment endpoints that touched this run dead-flush with locked_c!
            for s in work.iter_mut() {
                if !s.enabled {
                    continue;
                }
                let perp_ok = if is_horiz_pass {
                    !is_horiz(s.x1, s.y1, s.x2, s.y2, 15.0)
                } else {
                    !is_vert(s.x1, s.y1, s.x2, s.y2, 15.0)
                };
                if !perp_ok {
                    continue;
                }
                if is_horiz_pass {
                    if s.x1 >= span_lo - 2.5 && s.x1 <= span_hi + 2.5 && (s.y1 - locked_c).abs() <= coord_tol_px {
                        s.y1 = locked_c;
                    }
                    if s.x2 >= span_lo - 2.5 && s.x2 <= span_hi + 2.5 && (s.y2 - locked_c).abs() <= coord_tol_px {
                        s.y2 = locked_c;
                    }
                } else {
                    if s.y1 >= span_lo - 2.5 && s.y1 <= span_hi + 2.5 && (s.x1 - locked_c).abs() <= coord_tol_px {
                        s.x1 = locked_c;
                    }
                    if s.y2 >= span_lo - 2.5 && s.y2 <= span_hi + 2.5 && (s.x2 - locked_c).abs() <= coord_tol_px {
                        s.x2 = locked_c;
                    }
                }
            }
        }
        let _ = n;
    }
}
