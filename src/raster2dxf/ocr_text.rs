// SPDX-License-Identifier: GPL-3.0-only
//! Text detection (PDF native + embedded `ocrs` reader on horizontal and 90°
//! vertical word boxes), Italian architectural dimension grammar parser, and
//! automatic drawing unit inference (port of `raster2dxf/backend/ocr_dimensions.py`).

use crate::raster2dxf::preprocess::{connected_components_8, normalize_scan_gray, GrayImage};
use crate::raster2dxf::{DetectedText, DimensionConstraint, ResolvedUnit, UnitMode};

/// Parsed dimension string result.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedDimension {
    pub raw_value: f64,
    pub explicit_unit: Option<ResolvedUnit>,
    pub unit_explicit: bool,
    pub has_decimal: bool,
    pub is_diameter: bool,
    pub is_radius: bool,
}

/// Convert a dimension value from `unit` into metres.
pub fn to_meters(value: f64, unit: ResolvedUnit) -> f64 {
    match unit {
        ResolvedUnit::Meters => value,
        ResolvedUnit::Centimeters => value / 100.0,
        ResolvedUnit::Millimeters => value / 1000.0,
    }
}

fn contains_word(haystack_lower: &str, word: &str) -> bool {
    let bytes = haystack_lower.as_bytes();
    let wlen = word.len();
    if wlen == 0 || bytes.len() < wlen {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = haystack_lower[start..].find(word) {
        let abs = start + pos;
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let after = abs + wlen;
        let after_ok = after >= bytes.len() || !bytes[after].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Patterns that reject non-dimension strings (areas, scales, dates, room codes, ceiling heights).
pub fn is_rejected_non_dimension(raw: &str) -> bool {
    let low = raw.to_lowercase();
    if raw.contains('°') || low.contains("m²") || low.contains("cm²") || low.contains("mm²") || low.contains("m^2") {
        return true;
    }
    // Ceiling / room height annotations: "H.= 2,50 m", "H = 2.70", "h. 3,00", "H.max", "H.min"
    let compact: String = low.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.starts_with("h=")
        || compact.starts_with("h.=")
        || compact.starts_with("h:")
        || compact.starts_with("h.=")
        || compact.starts_with("hmax")
        || compact.starts_with("hmin")
        || compact.starts_with("h.max")
        || compact.starts_with("h.min")
        || (compact.starts_with("h.") && compact[2..].chars().next().is_some_and(|c| c.is_ascii_digit() || c == '='))
    {
        return true;
    }
    for kw in [
        "mq", "m2", "cm2", "mm2", "scala", "scale", "tav", "fig", "sez", "quota", "sup", "piano", "liv",
        "foglio", "particella", "subalterno", "scheda", "protocoll", "data",
    ] {
        if contains_word(&low, kw) {
            return true;
        }
    }
    if contains_word(&low, "n") && low.contains("n.") {
        return true;
    }
    // Scale pattern like "1:100" or "1 : 200"
    if let Some(pos) = compact.find("1:") {
        if compact[pos + 2..].chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    // Dimension product like "100x200" or "210x297"
    let chars: Vec<char> = compact.chars().collect();
    for i in 1..chars.len().saturating_sub(1) {
        if (chars[i] == 'x' || chars[i] == '×')
            && chars[i - 1].is_ascii_digit()
            && chars[i + 1].is_ascii_digit()
        {
            return true;
        }
    }
    false
}

/// Detect architectural scale denominator (e.g. `Scala 1:200` -> `Some(200.0)`)
/// and optional standard paper size in mm (e.g. `A4(210x297)` -> `Some((210.0, 297.0))`)
/// from OCR / PDF text labels on the drawing.
pub fn detect_sheet_scale_and_paper(texts: &[DetectedText]) -> (Option<f64>, Option<(f64, f64)>) {
    let mut scale_denom: Option<f64> = None;
    let mut paper_mm: Option<(f64, f64)> = None;

    let valid_denom = |v: f64| -> bool {
        [10.0, 20.0, 25.0, 50.0, 100.0, 200.0, 250.0, 500.0, 1000.0, 2000.0, 5000.0]
            .iter()
            .any(|&s| (v - s).abs() < 0.5)
    };

    for t in texts {
        let low = t.raw_text.to_lowercase();
        let compact: String = low.chars().filter(|c| !c.is_whitespace()).collect();

        // Paper format detection (A4 / A3 / explicit WxH in mm)
        if paper_mm.is_none() {
            if compact.contains("210x297") || compact.contains("297x210") || contains_word(&low, "a4") {
                paper_mm = Some((210.0, 297.0));
            } else if compact.contains("297x420") || compact.contains("420x297") || contains_word(&low, "a3") {
                paper_mm = Some((297.0, 420.0));
            }
        }

        // Scale pattern "1:200", "1 : 100", "scala 1 200", "scala 1:50"
        if scale_denom.is_none() {
            if let Some(pos) = compact.find("1:") {
                let digits: String = compact[pos + 2..].chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(v) = digits.parse::<f64>() {
                    if valid_denom(v) {
                        scale_denom = Some(v);
                    }
                }
            } else if low.contains("scala") || low.contains("ala 1") {
                // Handle OCR missing ':' as "Scala 1 200"
                let nums: Vec<f64> = low
                    .split(|c: char| !c.is_ascii_digit())
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse::<f64>().ok())
                    .collect();
                for w in nums.windows(2) {
                    if (w[0] - 1.0).abs() < 0.1 && valid_denom(w[1]) {
                        scale_denom = Some(w[1]);
                        break;
                    }
                }
            }
        }
    }

    // Also handle split OCR boxes on the same horizontal row: e.g. "Scala 1" / "ala 1" + "200",
    // OR Italian Catasto Fabbricati header box where "200" sits in the top-left scale cell (y < 25%, x < 45%).
    if scale_denom.is_none() {
        for a in texts {
            let al = a.raw_text.to_lowercase();
            if al.contains("scala") || al.contains("ala 1") || al.contains("cheda") {
                for b in texts {
                    if (b.cy - a.cy).abs() <= a.height_px.max(12.0) * 1.6
                        && b.cx > a.cx
                        && (b.cx - a.cx) < a.width_px + 280.0
                    {
                        let digits: String = b.raw_text.chars().filter(|c| c.is_ascii_digit()).collect();
                        if let Ok(v) = digits.parse::<f64>() {
                            if valid_denom(v) {
                                scale_denom = Some(v);
                                break;
                            }
                        }
                    }
                }
            }
            if scale_denom.is_some() {
                break;
            }
        }
    }

    (scale_denom, paper_mm)
}

fn strip_unit_prefix(s: &str) -> (Option<&'static str>, &str) {
    let low = s.to_ascii_lowercase();
    for (pat, unit) in [
        ("mm", "mm"),
        ("cm", "cm"),
        ("dm", "dm"),
        ("mt", "mt"),
        ("ml", "ml"),
        ("rn", "m"), // common OCR misread of "m"
        ("m", "m"),
    ] {
        if let Some(rest_low) = low.strip_prefix(pat) {
            let orig_rest = &s[pat.len()..];
            // Must be followed by punctuation, whitespace, or a digit (not another letter like "mq")
            if let Some(first) = rest_low.chars().next() {
                if first.is_ascii_digit() || matches!(first, '.' | ',' | ':' | ';' | ' ' | '\t') {
                    let after = orig_rest.trim_start_matches(|c: char| matches!(c, '.' | ',' | ':' | ';' | ' ' | '\t'));
                    if after.chars().next().is_some_and(|c| c.is_ascii_digit() || matches!(c, 'o' | 'O' | 'l' | 'I' | '|')) {
                        return (Some(unit), after);
                    }
                }
            }
        }
    }
    (None, s)
}

fn strip_unit_suffix(s: &str) -> (Option<&'static str>, &str) {
    let trimmed = s.trim_end();
    let low = trimmed.to_ascii_lowercase();
    for (pat, unit) in [
        ("mm", "mm"),
        ("cm", "cm"),
        ("dm", "dm"),
        ("mt", "mt"),
        ("ml", "ml"),
        ("m", "m"),
    ] {
        if low.ends_with(pat) {
            let head = &trimmed[..trimmed.len() - pat.len()];
            if !head.is_empty() && !head.chars().last().unwrap().is_ascii_alphabetic() {
                return (Some(unit), head.trim_end());
            }
        }
    }
    (None, trimmed)
}

/// A handwritten 5 is often read as "$" or "s": "$.80" is 5.80.
fn mend_five(s: &str) -> String {
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let mut it = compact.chars();
    let five = matches!(it.next(), Some('$' | 's' | 'S'));
    let rest = it.as_str();
    let decimals = rest.strip_prefix(['.', ',']).map(|r| r.trim_end_matches(['.', ':', '!']));
    match decimals {
        Some(d) if five && d.len() == 2 && d.bytes().all(|b| b.is_ascii_digit()) => format!("5.{d}"),
        _ => s.to_string(),
    }
}

/// Digits after the decimal point, 0 for a whole number.
fn decimals(raw: &str) -> usize {
    let raw = raw.trim_end_matches(|c: char| !c.is_ascii_digit());
    raw.rfind(['.', ','])
        .map_or(0, |p| raw[p + 1..].chars().take_while(|c| c.is_ascii_digit() || c.is_whitespace()).filter(|c| c.is_ascii_digit()).count())
}

/// Unit of one number. Many Italian drawings write 4.20 for metres and 26 for
/// centimetres side by side: there the way it is written decides.
pub fn unit_of(raw_text: &str, value: f64, inferred: ResolvedUnit, mixed: bool) -> ResolvedUnit {
    if !mixed || inferred == ResolvedUnit::Millimeters {
        return inferred;
    }
    if decimals(raw_text) == 2 && value < 100.0 {
        ResolvedUnit::Meters
    } else if value >= 10.0 && value.fract() == 0.0 {
        ResolvedUnit::Centimeters
    } else {
        inferred
    }
}

/// Numbers with two decimals and whole ones from 10 up, together and with no
/// unit written: `(text, value, unit written)`.
pub fn mixed_units<'a>(items: impl Iterator<Item = (&'a str, f64, bool)>, unit_mode: UnitMode) -> bool {
    let (mut metres, mut whole) = (0, 0);
    for (text, value, explicit) in items {
        if explicit {
            return false;
        }
        if decimals(text) == 2 && value < 100.0 {
            metres += 1;
        } else if value >= 10.0 && value.fract() == 0.0 {
            whole += 1;
        }
    }
    unit_mode == UnitMode::Auto && metres >= 2 && whole >= 2
}

/// Parse a raw text string into a numeric dimension if valid (faithful port of
/// `raster2dxf/backend/ocr_dimensions.py::parse_dimension_string`).
pub fn parse_dimension_string(raw_text: &str) -> Option<ParsedDimension> {
    let trimmed = raw_text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 22 {
        return None;
    }
    if is_rejected_non_dimension(trimmed) {
        return None;
    }

    // Reject elevation marks like "+3.00", "-0.50", "±0.00" (sign immediately before a digit),
    // while allowing stray leading dash before unit prefix like "-m..3.50".
    {
        let mut it = trimmed.chars().peekable();
        if let Some(&first) = it.peek() {
            if matches!(first, '+' | '-' | '±') {
                it.next();
                while it.peek().is_some_and(|c| c.is_whitespace()) {
                    it.next();
                }
                if it.peek().is_some_and(|c| c.is_ascii_digit()) {
                    return None;
                }
            }
        }
    }

    // Strip surrounding quotes/brackets and the ticks read as signs ("6.05.", "2.15:", "45!")
    let mended = mend_five(trimmed);
    let mut s = mended
        .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '\'' | '"' | '`' | '~' | '_' | '$' | '!') || c.is_whitespace())
        .trim_end_matches(|c: char| matches!(c, '.' | ',' | ':' | ';' | '-' | '\'') || c.is_whitespace());
    if !s.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    // "110." is an item of a list, "6.05." a dimension.
    if trimmed.ends_with('.') && s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }

    // Strip stray leading punctuation/dash before an Italian unit prefix ("-m..3.50", "·m. 4,30")
    let after_lead = s.trim_start_matches(|c: char| matches!(c, '-' | '–' | '—' | '·' | '•' | '.' | ' '));
    let lead_low = after_lead.to_ascii_lowercase();
    if lead_low.starts_with("rn")
        || lead_low.starts_with("mt")
        || lead_low.starts_with("cm")
        || lead_low.starts_with("mm")
        || lead_low.starts_with('m')
    {
        s = after_lead;
    }

    // Optional prefix symbol: Ø, ø, Φ, φ, R, D, L, B, W (with optional '=').
    // Note: 'H' is intentionally excluded because Italian drawings use "H.= 2,50 m" / "H=2.70"
    // for ceiling heights rather than horizontal wall lengths!
    let mut is_diameter = false;
    let mut is_radius = false;
    let mut rest = s;
    if let Some(first) = rest.chars().next() {
        let up = first.to_ascii_uppercase();
        let after = &rest[first.len_utf8()..];
        let after_trim = after.trim_start();
        let has_eq = after_trim.starts_with('=');
        let after_sym = if has_eq { after_trim[1..].trim_start() } else { after_trim };
        let sym_ok = matches!(first, 'Ø' | 'ø' | 'Φ' | 'φ')
            || (matches!(up, 'R' | 'D' | 'L' | 'B' | 'W')
                && (has_eq
                    || after_sym.chars().next().is_some_and(|c| c.is_ascii_digit())
                    || after.starts_with(' ')));
        if sym_ok {
            if matches!(first, 'Ø' | 'ø' | 'Φ' | 'φ') || up == 'D' {
                is_diameter = true;
            } else if up == 'R' {
                is_radius = true;
            }
            rest = after_sym;
        }
    }

    let (pre_unit, after_pre) = strip_unit_prefix(rest);
    let (post_unit, body_raw) = strip_unit_suffix(after_pre);

    // Fix OCR letter/digit confusions in numeric body ("O" -> "0", "l/I/|" -> "1", spaces around decimal)
    let alpha_cnt = body_raw.chars().filter(|c| c.is_alphabetic()).count();
    let digit_cnt = body_raw.chars().filter(|c| c.is_ascii_digit()).count();
    if alpha_cnt > 2 || digit_cnt == 0 {
        return None;
    }
    let mut cleaned_body = String::with_capacity(body_raw.len());
    for ch in body_raw.chars() {
        match ch {
            'o' | 'O' => cleaned_body.push('0'),
            'l' | 'I' | '|' => cleaned_body.push('1'),
            ',' => cleaned_body.push('.'),
            c if c.is_whitespace() => {}
            c => cleaned_body.push(c),
        }
    }
    if cleaned_body.is_empty()
        || !cleaned_body.chars().next()?.is_ascii_digit()
        || !cleaned_body.chars().last()?.is_ascii_digit()
        || !cleaned_body.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return None;
    }
    let dot_count = cleaned_body.matches('.').count();
    if dot_count > 1 {
        return None;
    }
    if let Some(dot_pos) = cleaned_body.find('.') {
        let dec_len = cleaned_body.len() - dot_pos - 1;
        if !(1..=3).contains(&dec_len) {
            return None;
        }
    }

    let val: f64 = cleaned_body.parse().ok()?;
    if val <= 0.0 || val > 100_000.0 {
        return None;
    }

    let unit_raw = pre_unit.or(post_unit);
    let unit_explicit = unit_raw.is_some();
    if unit_raw == Some("dm") {
        return Some(ParsedDimension {
            raw_value: val / 10.0,
            explicit_unit: Some(ResolvedUnit::Meters),
            unit_explicit: true,
            has_decimal: true,
            is_diameter,
            is_radius,
        });
    }
    let explicit_unit = match unit_raw {
        Some("m" | "mt" | "ml") => Some(ResolvedUnit::Meters),
        Some("cm") => Some(ResolvedUnit::Centimeters),
        Some("mm") => Some(ResolvedUnit::Millimeters),
        _ => None,
    };

    let has_decimal = dot_count == 1;
    // Reject bare single-digit integers (1..9) with no decimal point and no explicit unit:
    // on architectural/cadastral sheets these are almost always sheet/floor/subalterno/step numbers!
    if !unit_explicit && !has_decimal && val < 10.0 {
        return None;
    }

    Some(ParsedDimension {
        raw_value: val,
        explicit_unit,
        unit_explicit,
        has_decimal,
        is_diameter,
        is_radius,
    })
}

/// Infer drawing unit (`m` / `cm` / `mm`) from parsed dimensions or honor override.
pub fn infer_drawing_unit(items: &[ParsedDimension], unit_mode: UnitMode) -> (ResolvedUnit, String) {
    match unit_mode {
        UnitMode::Meters => return (ResolvedUnit::Meters, "Unità impostata manualmente: metri (m)".into()),
        UnitMode::Centimeters => return (ResolvedUnit::Centimeters, "Unità impostata manualmente: centimetri (cm → ÷100 in m)".into()),
        UnitMode::Millimeters => return (ResolvedUnit::Millimeters, "Unità impostata manualmente: millimetri (mm → ÷1000 in m)".into()),
        UnitMode::Auto => {}
    }
    if items.is_empty() {
        return (ResolvedUnit::Meters, "Nessuna quota rilevata: unità predefinita metri (m)".into());
    }

    let mut m_cnt = 0usize;
    let mut cm_cnt = 0usize;
    let mut mm_cnt = 0usize;
    for it in items {
        if it.unit_explicit {
            match it.explicit_unit {
                Some(ResolvedUnit::Meters) => m_cnt += 1,
                Some(ResolvedUnit::Centimeters) => cm_cnt += 1,
                Some(ResolvedUnit::Millimeters) => mm_cnt += 1,
                None => {}
            }
        }
    }
    if m_cnt + cm_cnt + mm_cnt > 0 {
        let winner = if m_cnt >= cm_cnt && m_cnt >= mm_cnt {
            ResolvedUnit::Meters
        } else if cm_cnt >= mm_cnt {
            ResolvedUnit::Centimeters
        } else {
            ResolvedUnit::Millimeters
        };
        return (winner, format!("Unità rilevata esplicitamente dalle quote ({})", winner.as_str()));
    }

    let mut vals: Vec<f64> = items.iter().map(|it| it.raw_value).collect();
    vals.sort_by(f64::total_cmp);
    let median_val = vals[vals.len() / 2];
    let max_val = *vals.last().unwrap_or(&0.0);
    let dec_ratio = items.iter().filter(|it| it.has_decimal).count() as f64 / items.len() as f64;

    if dec_ratio >= 0.45 && median_val < 50.0 {
        return (
            ResolvedUnit::Meters,
            format!("Quote decimali rilevate (mediana {median_val:.2}): interpretate in metri (m)"),
        );
    }
    if median_val >= 800.0 || (max_val >= 2500.0 && median_val >= 350.0 && dec_ratio < 0.25) {
        return (
            ResolvedUnit::Millimeters,
            format!("Quote intere elevate (mediana {median_val:.0}): interpretate in millimetri e scalate in metri (÷1000)"),
        );
    }
    if median_val >= 20.0 && dec_ratio < 0.45 {
        return (
            ResolvedUnit::Centimeters,
            format!("Quote intere (mediana {median_val:.0}): interpretate in centimetri e convertite in metri (÷100)"),
        );
    }
    (
        ResolvedUnit::Meters,
        format!("Quote compatibili con metri (mediana {median_val:.2}): interpretate in metri (m)"),
    )
}

/// Extract numeric dimension constraints from detected texts.
pub fn extract_dimension_constraints(
    texts: &[DetectedText],
    unit_mode: UnitMode,
) -> (Vec<DimensionConstraint>, ResolvedUnit, String) {
    let mut parsed_pairs: Vec<(&DetectedText, ParsedDimension)> = Vec::new();
    for t in texts {
        if let Some(p) = parse_dimension_string(&t.raw_text) {
            parsed_pairs.push((t, p));
        }
    }
    let parsed_only: Vec<ParsedDimension> = parsed_pairs.iter().map(|(_, p)| p.clone()).collect();
    let (inferred_unit, reason) = infer_drawing_unit(&parsed_only, unit_mode);
    let mixed = mixed_units(
        parsed_pairs.iter().map(|(t, p)| (t.raw_text.as_str(), p.raw_value, p.unit_explicit)),
        unit_mode,
    );

    let constraints = parsed_pairs
        .into_iter()
        .enumerate()
        .map(|(idx, (t, p))| {
            let eff_unit = if p.unit_explicit {
                p.explicit_unit.unwrap_or(inferred_unit)
            } else {
                unit_of(&t.raw_text, p.raw_value, inferred_unit, mixed)
            };
            let val_m = (to_meters(p.raw_value, eff_unit) * 1_000_000.0).round() / 1_000_000.0;
            DimensionConstraint {
                id: format!("dim_{idx}"),
                text_id: Some(t.id.clone()),
                raw_text: t.raw_text.clone(),
                raw_value: p.raw_value,
                unit: eff_unit,
                unit_explicit: p.unit_explicit,
                value_meters: val_m,
                cx: t.cx,
                cy: t.cy,
                bbox: t.bbox,
                orientation_deg: t.angle_deg,
                segment_id: None,
                p1: None,
                p2: None,
                is_chain_dim: false,
                wall1_id: None,
                wall2_id: None,
                chain_pos_px: None,
                enabled: true,
                confidence: t.confidence,
                inferred_scale_m_per_px: None,
                is_outlier: false,
                is_diameter: p.is_diameter,
                is_radius: p.is_radius,
            }
        })
        .collect();

    (constraints, inferred_unit, reason)
}

// ── Word-box detection + embedded ocrs reading ──────────────────────────────

#[derive(Clone, Copy)]
struct GlyphBox {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl GlyphBox {
    fn w(self) -> f64 { self.x1 - self.x0 }
    fn h(self) -> f64 { self.y1 - self.y0 }
}

/// Dedicated gentle binarization for OCR word-box extraction that preserves
/// thin 1-px serif/monospace letters (`i`, `l`, `1`, `r`) and punctuation (`.`, `,`, `:`, `=`).
fn binarize_for_ocr(norm: &GrayImage) -> GrayImage {
    let (w, h) = (norm.w, norm.h);
    let local_mean = crate::raster2dxf::preprocess::box_blur_gray(norm, 8);
    let mut data = vec![0u8; w * h];
    for i in 0..w * h {
        let v = norm.data[i];
        let adapt_hit = (v as i32) < (local_mean.data[i] as i32) - 7;
        if (adapt_hit && v < 214) || v < 140 {
            data[i] = 255;
        }
    }
    GrayImage { w, h, data }
}

/// Group character-sized connected components into crisp word-level boxes
/// (with orientation voting so horizontal and vertical runs never duplicate)
/// suitable for `plan2dxf_core::ocr::Reader::read`.
fn find_word_boxes(binary: &GrayImage) -> Vec<plan2dxf_core::ocr::Boxed> {
    let (w, h) = (binary.w, binary.h);
    if w < 20 || h < 20 {
        return Vec::new();
    }
    let (_, stats) = connected_components_8(&binary.data, w, h);
    let max_glyph = ((w.max(h) as f64) * 0.045).clamp(36.0, 96.0);

    let mut glyphs: Vec<GlyphBox> = Vec::new();
    let mut puncts: Vec<GlyphBox> = Vec::new();
    for st in stats.iter().skip(1) {
        let bw = st.w as f64;
        let bh = st.h as f64;
        if bw > max_glyph || bh > max_glyph {
            continue;
        }
        let long_side = bw.max(bh);
        let short_side = bw.min(bh).max(1.0);
        // Reject long thin drawing lines while preserving slender letters (`I`, `l`, `1`)
        if long_side > 18.0 && (long_side / short_side) > 5.8 {
            continue;
        }
        if long_side <= 7.0 && st.area >= 2 && long_side < 5.0 {
            puncts.push(GlyphBox {
                x0: st.x as f64,
                y0: st.y as f64,
                x1: (st.x + st.w) as f64,
                y1: (st.y + st.h) as f64,
            });
            continue;
        }
        if long_side >= 4.0 && st.area >= 4 {
            glyphs.push(GlyphBox {
                x0: st.x as f64,
                y0: st.y as f64,
                x1: (st.x + st.w) as f64,
                y1: (st.y + st.h) as f64,
            });
        }
    }

    if glyphs.is_empty() {
        return Vec::new();
    }

    let n = glyphs.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let union = |p: &mut [usize], a: usize, b: usize| {
        let ra = find(p, a);
        let rb = find(p, b);
        if ra != rb {
            p[rb] = ra;
        }
    };

    // Pass 1: horizontal intra-word links (tight gap ~0.52 * h -> single crisp words)
    let mut has_horiz = vec![false; n];
    {
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| glyphs[a].x0.total_cmp(&glyphs[b].x0));
        for (pos, &i) in order.iter().enumerate() {
            let a = glyphs[i];
            let ha = a.h().max(1.0);
            for &j in &order[(pos + 1)..] {
                let b = glyphs[j];
                if b.x0 > a.x1 + max_glyph * 0.65 {
                    break;
                }
                let hb = b.h().max(1.0);
                let (small, big) = (ha.min(hb), ha.max(hb));
                if big > 2.3 * small {
                    continue;
                }
                let gap = (b.x0 - a.x1).max(0.0);
                let cross_ov = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
                if gap <= big * 0.52 && cross_ov >= small * 0.45 {
                    union(&mut parent, i, j);
                    has_horiz[i] = true;
                    has_horiz[j] = true;
                }
            }
        }
    }

    // Pass 2: vertical intra-word links ONLY among glyphs that do NOT belong to a
    // horizontal word — prevents stacked horizontal lines (e.g. Compilata / Bresolin)
    // from ever gluing vertically, and keeps adjacent vertical margin lines separate!
    let mut is_vert_glyph = vec![false; n];
    {
        let mut order: Vec<usize> = (0..n).filter(|&i| !has_horiz[i]).collect();
        order.sort_by(|&a, &b| glyphs[a].y0.total_cmp(&glyphs[b].y0));
        for (pos, &i) in order.iter().enumerate() {
            let a = glyphs[i];
            let wa = a.w().max(1.0);
            for &j in &order[(pos + 1)..] {
                let b = glyphs[j];
                if b.y0 > a.y1 + max_glyph * 0.65 {
                    break;
                }
                let wb = b.w().max(1.0);
                let (small, big) = (wa.min(wb), wa.max(wb));
                if big > 2.3 * small {
                    continue;
                }
                let gap = (b.y0 - a.y1).max(0.0);
                let cross_ov = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
                if gap <= big * 0.52 && cross_ov >= small * 0.45 {
                    union(&mut parent, i, j);
                    is_vert_glyph[i] = true;
                    is_vert_glyph[j] = true;
                }
            }
        }
    }

    // Ordered, so that the same sheet always reads the same.
    let mut clusters: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for i in 0..n {
        clusters.entry(find(&mut parent, i)).or_default().push(i);
    }

    // Build initial word boxes (multi-glyph words + singletons saved separately)
    #[derive(Clone)]
    struct WordCand {
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        th: f64,
        upright: bool,
        glyph_cnt: usize,
    }

    let mut words: Vec<WordCand> = Vec::new();
    let mut singles: Vec<WordCand> = Vec::new();

    for members in clusters.values() {
        let upright = members.iter().any(|&i| is_vert_glyph[i]);
        let (mut x0, mut y0, mut x1, mut y1, mut th) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN, 0.0f64);
        for &i in members {
            let g = glyphs[i];
            x0 = x0.min(g.x0);
            y0 = y0.min(g.y0);
            x1 = x1.max(g.x1);
            y1 = y1.max(g.y1);
            th = th.max(if upright { g.w() } else { g.h() });
        }
        let bw = x1 - x0;
        let bh = y1 - y0;
        if bw > (w as f64) * 0.65 || bh > (h as f64) * 0.65 {
            continue;
        }
        let cand = WordCand { x0, y0, x1, y1, th: th.max(6.0), upright, glyph_cnt: members.len() };
        if members.len() >= 2 {
            words.push(cand);
        } else if (5.0..=32.0).contains(&bw.max(bh)) {
            singles.push(cand);
        }
    }

    // Rescue isolated single-character tokens (`B`, `5`, `7`, `1`, `m`) aligned
    // on the exact same baseline next to an existing multi-character word!
    let multi_snapshot = words.clone();
    for s in singles {
        for mw in &multi_snapshot {
            let (aligned, gap, h_ok) = if !mw.upright {
                let sh = s.y1 - s.y0;
                let mh = mw.y1 - mw.y0;
                let ov = (s.y1.min(mw.y1) - s.y0.max(mw.y0)).max(0.0);
                let g = (s.x0.max(mw.x0) - s.x1.min(mw.x1)).max(0.0);
                (ov >= sh.min(mh) * 0.45, g, sh.max(mh) <= sh.min(mh).max(1.0) * 2.1)
            } else {
                let sw = s.x1 - s.x0;
                let mw_t = mw.x1 - mw.x0;
                let ov = (s.x1.min(mw.x1) - s.x0.max(mw.x0)).max(0.0);
                let g = (s.y0.max(mw.y0) - s.y1.min(mw.y1)).max(0.0);
                (ov >= sw.min(mw_t) * 0.45, g, sw.max(mw_t) <= sw.min(mw_t).max(1.0) * 2.1)
            };
            if aligned && h_ok && gap <= mw.th * 3.0 {
                let mut rescued = s.clone();
                rescued.upright = mw.upright;
                rescued.th = mw.th;
                words.push(rescued);
                break;
            }
        }
    }

    // Attach dots, commas, colons, apostrophes, equals signs (`H.=`, `2,50`, `n.`) to nearby words
    for p in &puncts {
        let psize = p.w().max(p.h());
        let mut best: Option<(usize, f64)> = None;
        for (idx, wb) in words.iter().enumerate() {
            if psize > wb.th * 0.65 {
                continue;
            }
            let m = wb.th * 0.58;
            if p.x0 + m >= wb.x0 && p.x1 <= wb.x1 + m && p.y0 + m >= wb.y0 && p.y1 <= wb.y1 + m {
                let dx = (p.x0.max(wb.x0) - p.x1.min(wb.x1)).max(0.0);
                let dy = (p.y0.max(wb.y0) - p.y1.min(wb.y1)).max(0.0);
                let d = dx.hypot(dy);
                if best.is_none_or(|b| d < b.1) {
                    best = Some((idx, d));
                }
            }
        }
        if let Some((idx, _)) = best {
            let wb = &mut words[idx];
            wb.x0 = wb.x0.min(p.x0);
            wb.y0 = wb.y0.min(p.y0);
            wb.x1 = wb.x1.max(p.x1);
            wb.y1 = wb.y1.max(p.y1);
        }
    }

    // Emit boxes; split overly long horizontal clusters (> 16x aspect) softly isn't needed
    // because intra-word gap = 0.58 * h already produces single-word boxes!
    words
        .into_iter()
        .filter(|wb| {
            let bw = wb.x1 - wb.x0;
            let bh = wb.y1 - wb.y0;
            if wb.glyph_cnt == 1 {
                bw >= 3.0 && bh >= 5.0
            } else if !wb.upright {
                bw >= bh * 0.65
            } else {
                bh >= bw * 0.65
            }
        })
        .map(|wb| plan2dxf_core::ocr::Boxed {
            x0: wb.x0 as f32,
            y0: wb.y0 as f32,
            x1: wb.x1 as f32,
            y1: wb.y1 as f32,
            upright: wb.upright,
        })
        .collect()
}

/// Merge adjacent OCR words sitting on the same horizontal or vertical text line
/// into clean complete phrases (e.g. `"H.="` + `"2,50"` + `"m"` -> `"H.= 2,50 m"`,
/// `"PIANO"` + `"TERRA"` -> `"PIANO TERRA"`, `"Scala"` + `"1:200"` -> `"Scala 1:200"`),
/// while keeping separate table columns and independent dimensions distinct!
fn merge_same_line_texts(texts: Vec<DetectedText>) -> Vec<DetectedText> {
    if texts.len() < 2 {
        return texts;
    }

    let mut horiz: Vec<DetectedText> = Vec::new();
    let mut vert: Vec<DetectedText> = Vec::new();
    for t in texts {
        if (45.0..=135.0).contains(&t.angle_deg) {
            vert.push(t);
        } else {
            horiz.push(t);
        }
    }

    let is_unit_token = |s: &str| {
        let low = s.trim().to_ascii_lowercase();
        matches!(low.as_str(), "m" | "m." | "mt" | "mt." | "cm" | "mm" | "mq" | "h." | "h.=" | "h=")
    };
    let is_field_label = |s: &str| {
        let low = s.trim().to_ascii_lowercase();
        low.ends_with(':')
            || low.ends_with("n.")
            || low.ends_with("nr.")
            || low.ends_with("h.")
            || low.ends_with("h.=")
            || low.ends_with("sezione")
            || low.ends_with("foglio")
            || low.ends_with("particella")
            || low.ends_with("subalterno")
            || low.ends_with("scala")
            || low.ends_with("scheda")
            || low.ends_with("prov")
            || low.ends_with("prov.")
    };

    let merge_group = |mut items: Vec<DetectedText>, upright: bool| -> Vec<DetectedText> {
        if items.len() < 2 {
            return items;
        }
        sort_reading_order(&mut items, upright);
        let mut merged: Vec<DetectedText> = Vec::new();
        for cand in items {
            let mut attached = false;
            if let Some(prev) = merged.last_mut() {
                if prev.source == cand.source {
                    let (px0, py0, px1, py1) = box_aabb(&prev.bbox);
                    let (cx0, cy0, cx1, cy1) = box_aabb(&cand.bbox);
                    let (p_h, c_h, gap, cross_ov, cy_diff) = if !upright {
                        let ph = (py1 - py0).max(6.0);
                        let ch = (cy1 - cy0).max(6.0);
                        let g = cx0 - px1;
                        let ov = (py1.min(cy1) - py0.max(cy0)).max(0.0);
                        (ph, ch, g, ov, (prev.cy - cand.cy).abs())
                    } else {
                        let pw = (px1 - px0).max(6.0);
                        let cw = (cx1 - cx0).max(6.0);
                        let g = py0 - cy1; // reading upward: cand is above prev
                        let ov = (px1.min(cx1) - px0.max(cx0)).max(0.0);
                        (pw, cw, g, ov, (prev.cx - cand.cx).abs())
                    };
                    let min_h = p_h.min(c_h);
                    let max_h = p_h.max(c_h);
                    let same_line = cross_ov >= min_h * 0.35 || cy_diff <= max_h * 0.45;
                    let size_ok = max_h <= min_h * 1.75;
                    // Never glue two separate standalone dimensions (e.g. "3.50" and "4.20")
                    let both_dims = prev.is_dimension && cand.is_dimension && !is_unit_token(&prev.raw_text) && !is_unit_token(&cand.raw_text);
                    // Allow slight overlap (-0.35*h) up to a normal word space (1.45*h), or wider
                    // spacing (up to 3.4*h) right after a cadastral field label ("Particella:", "N.", "Scala", "H.=")
                    let max_space = if is_field_label(&prev.raw_text) {
                        max_h * 3.4
                    } else if is_unit_token(&prev.raw_text) || is_unit_token(&cand.raw_text) {
                        max_h * 1.9
                    } else {
                        max_h * 1.45
                    };
                    if same_line && size_ok && !both_dims && gap >= -max_h * 0.35 && gap <= max_space {
                        let nx0 = px0.min(cx0);
                        let ny0 = py0.min(cy0);
                        let nx1 = px1.max(cx1);
                        let ny1 = py1.max(cy1);
                        let join_sep = if prev.raw_text.ends_with('-') || cand.raw_text.starts_with('-') {
                            " "
                        } else if gap <= max_h * 0.12 && (prev.raw_text.ends_with('.') || prev.raw_text.ends_with(':') || prev.raw_text.ends_with('=')) {
                            " "
                        } else {
                            " "
                        };
                        prev.raw_text = format!("{}{join_sep}{}", prev.raw_text.trim(), cand.raw_text.trim());
                        prev.bbox = [[nx0, ny0], [nx1, ny0], [nx1, ny1], [nx0, ny1]];
                        prev.cx = (nx0 + nx1) * 0.5;
                        prev.cy = (ny0 + ny1) * 0.5;
                        prev.width_px = (nx1 - nx0).max(1.0);
                        prev.height_px = (ny1 - ny0).max(1.0);
                        prev.confidence = prev.confidence.min(cand.confidence);
                        prev.is_dimension = parse_dimension_string(&prev.raw_text).is_some();
                        attached = true;
                    }
                }
            }
            if !attached {
                merged.push(cand);
            }
        }
        merged
    };

    let mut out = merge_group(horiz, false);
    out.extend(merge_group(vert, true));
    out
}

/// Reading order. Horizontal texts: rows from the top, each from the left.
/// Upright ones (read upwards): columns from the left, each from the bottom.
fn sort_reading_order(items: &mut Vec<DetectedText>, upright: bool) {
    let across = |t: &DetectedText| if upright { t.cx } else { t.cy };
    let size = |t: &DetectedText| {
        let (x0, y0, x1, y1) = box_aabb(&t.bbox);
        (if upright { x1 - x0 } else { y1 - y0 }).max(6.0)
    };
    items.sort_by(|a, b| across(a).total_cmp(&across(b)));
    // Rows first, then the order inside each: comparing two texts at a time
    // "on the same row, more or less" is not an order (a~b, b~c, a<c).
    let mut rows: Vec<Vec<DetectedText>> = Vec::new();
    let (mut mean, mut height) = (0.0, 0.0f64);
    for t in items.drain(..) {
        let (pos, h) = (across(&t), size(&t));
        match rows.last_mut() {
            Some(row) if pos - mean <= height.max(h) * 0.45 => {
                mean += (pos - mean) / (row.len() + 1) as f64;
                height = height.max(h);
                row.push(t);
            }
            _ => {
                (mean, height) = (pos, h);
                rows.push(vec![t]);
            }
        }
    }
    for mut row in rows {
        row.sort_by(|a, b| {
            let (ax0, _, _, ay1) = box_aabb(&a.bbox);
            let (bx0, _, _, by1) = box_aabb(&b.bbox);
            if upright { by1.total_cmp(&ay1) } else { ax0.total_cmp(&bx0) }
        });
        items.extend(row);
    }
}
fn box_aabb(b: &[[f64; 2]; 4]) -> (f64, f64, f64, f64) {
    let mut x0 = f64::MAX;
    let mut y0 = f64::MAX;
    let mut x1 = f64::MIN;
    let mut y1 = f64::MIN;
    for p in b {
        x0 = x0.min(p[0]);
        y0 = y0.min(p[1]);
        x1 = x1.max(p[0]);
        y1 = y1.max(p[1]);
    }
    (x0, y0, x1, y1)
}

fn overlap_metrics(b1: &[[f64; 2]; 4], b2: &[[f64; 2]; 4]) -> (f64, f64) {
    let (x10, y10, x11, y11) = box_aabb(b1);
    let (x20, y20, x21, y21) = box_aabb(b2);
    let ix = (x11.min(x21) - x10.max(x20)).max(0.0);
    let iy = (y11.min(y21) - y10.max(y20)).max(0.0);
    let inter = ix * iy;
    if inter <= 0.0 {
        return (0.0, 0.0);
    }
    let a1 = ((x11 - x10) * (y11 - y10)).max(1e-6);
    let a2 = ((x21 - x20) * (y21 - y20)).max(1e-6);
    (inter / (a1 + a2 - inter), inter / a1.min(a2))
}

/// Detect texts & dimensions combining native PDF text and embedded `ocrs` OCR.
pub fn detect_texts(
    gray: &GrayImage,
    pdf_texts: &[DetectedText],
    scanned: bool,
    reader: Option<&plan2dxf_core::ocr::Reader>,
) -> Vec<DetectedText> {
    let mut collected: Vec<DetectedText> = Vec::new();
    for t in pdf_texts {
        let mut tc = t.clone();
        tc.is_dimension = parse_dimension_string(&tc.raw_text).is_some();
        collected.push(tc);
    }

    // A scan can have a few real texts around it: the rest is still to be read.
    let run_ocr = scanned || pdf_texts.len() < 2;
    if run_ocr {
        if let Some(ocr) = reader {
            let norm = normalize_scan_gray(gray);
            let binary = binarize_for_ocr(&norm);
            let boxes = find_word_boxes(&binary);
            if !boxes.is_empty() {
                let p2d_gray = norm.to_plan2dxf_gray();
                // Add 1 px margin strictly along reading axis (never cross-axis where
                // table border lines sit right above/below header rows like "Scala 1:200").
                let padded_boxes: Vec<plan2dxf_core::ocr::Boxed> = boxes
                    .iter()
                    .map(|b| {
                        if !b.upright {
                            plan2dxf_core::ocr::Boxed {
                                x0: (b.x0 - 1.0).max(0.0),
                                y0: b.y0,
                                x1: (b.x1 + 1.0).min(norm.w as f32),
                                y1: b.y1,
                                upright: false,
                            }
                        } else {
                            plan2dxf_core::ocr::Boxed {
                                x0: b.x0,
                                y0: (b.y0 - 1.0).max(0.0),
                                x1: b.x1,
                                y1: (b.y1 + 1.0).min(norm.h as f32),
                                upright: true,
                            }
                        }
                    })
                    .collect();
                let reads = ocr.read(&p2d_gray, &padded_boxes);
                let mut ocr_words: Vec<DetectedText> = Vec::new();
                for (bx, res) in boxes.iter().zip(reads) {
                    let Some(r) = res else { continue };
                    let txt_clean = r.text.trim();
                    if txt_clean.is_empty() {
                        continue;
                    }
                    let (x0, y0, x1, y1) = (bx.x0 as f64, bx.y0 as f64, bx.x1 as f64, bx.y1 as f64);
                    let (mx, my) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
                    if pdf_texts.iter().any(|t| {
                        (mx - t.cx).abs() <= t.width_px * 0.5 + 4.0 && (my - t.cy).abs() <= t.height_px * 0.5 + 4.0
                    }) {
                        continue;
                    }
                    let bw = (x1 - x0).max(1.0);
                    let bh = (y1 - y0).max(1.0);
                    // Trust `bx.upright` directly so narrow horizontal digits (`1`) stay at 0°!
                    let ang = if bx.upright { 90.0 } else { 0.0 };
                    let is_dim = parse_dimension_string(txt_clean).is_some();
                    ocr_words.push(DetectedText {
                        id: String::new(),
                        raw_text: txt_clean.to_string(),
                        bbox: [[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
                        cx: (x0 + x1) * 0.5,
                        cy: (y0 + y1) * 0.5,
                        width_px: bw,
                        height_px: bh,
                        angle_deg: ang,
                        confidence: 0.85,
                        source: "ocr".to_string(),
                        is_dimension: is_dim,
                        enabled: true,
                    });
                }
                // Assemble adjacent word reads on the same line into crisp complete phrases
                collected.extend(merge_same_line_texts(ocr_words));
            }
        }
    }

    // Filter OCR garbage specks using Italian CAD lexicon + `plan2dxf_core::ocr::worth_writing`
    let mut cleaned: Vec<DetectedText> = Vec::new();
    for t in collected {
        let s = t.raw_text.trim();
        if s.is_empty() {
            continue;
        }
        let is_dim = parse_dimension_string(s).is_some();
        if is_dim {
            if s.chars().count() == 1 && t.confidence < 0.75 {
                continue;
            }
            cleaned.push(t);
        } else if t.source == "pdf_text" || is_rejected_non_dimension(s) {
            cleaned.push(t);
        } else {
            // Keep multi-word phrases or individual words validated by `worth_writing`
            let alnum_cnt = s.chars().filter(|c| c.is_alphanumeric()).count();
            let has_space = s.contains(' ');
            if (has_space && alnum_cnt >= 3) || plan2dxf_core::ocr::worth_writing(s) {
                cleaned.push(t);
            }
        }
    }

    // Rank & deduplicate overlapping detections
    cleaned.sort_by(|a, b| {
        let rank = |t: &DetectedText| -> (u8, u8, u8, usize) {
            let is_pdf = u8::from(t.source == "pdf_text");
            let parsed = parse_dimension_string(&t.raw_text);
            let has_exp = u8::from(parsed.as_ref().is_some_and(|p| p.unit_explicit));
            let is_dim = u8::from(parsed.is_some());
            let alnum = t.raw_text.chars().filter(|c| c.is_alphanumeric()).count().min(16);
            (is_pdf, has_exp, is_dim, alnum)
        };
        rank(b).cmp(&rank(a)).then_with(|| b.confidence.total_cmp(&a.confidence))
    });

    let mut deduped: Vec<DetectedText> = Vec::new();
    for mut cand in cleaned {
        let mut dup = false;
        for kept in &deduped {
            let (iou, contain) = overlap_metrics(&cand.bbox, &kept.bbox);
            if iou > 0.28 || contain > 0.62 {
                dup = true;
                break;
            }
            let min_dim = cand
                .width_px
                .min(cand.height_px)
                .min(kept.width_px)
                .min(kept.height_px);
            if (cand.cx - kept.cx).hypot(cand.cy - kept.cy) < (min_dim * 0.65).max(12.0) {
                dup = true;
                break;
            }
        }
        if !dup {
            cand.id = format!("txt_{}", deduped.len());
            deduped.push(cand);
        }
    }

    deduped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(x: f64, y: f64, h: f64) -> DetectedText {
        DetectedText {
            id: String::new(),
            raw_text: "muro".to_string(),
            bbox: [[x, y - h / 2.0], [x + 30.0, y - h / 2.0], [x + 30.0, y + h / 2.0], [x, y + h / 2.0]],
            cx: x + 15.0,
            cy: y,
            width_px: 30.0,
            height_px: h,
            angle_deg: 0.0,
            confidence: 0.9,
            source: "ocr".to_string(),
            is_dimension: false,
            enabled: true,
        }
    }

    #[test]
    fn many_crooked_words_are_sorted_without_errors() {
        // Words of many sizes on rows that run into one another.
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as f64
        };
        for _ in 0..200 {
            let mut words: Vec<_> = (0..120).map(|_| word(next(2000), next(300), 6.0 + next(40))).collect();
            sort_reading_order(&mut words, false);
            assert_eq!(words.len(), 120);
        }
    }

    #[test]
    fn a_slightly_tilted_row_reads_from_left_to_right() {
        let mut words = vec![word(200.0, 98.0, 20.0), word(0.0, 104.0, 20.0), word(100.0, 101.0, 20.0), word(50.0, 160.0, 20.0)];
        sort_reading_order(&mut words, false);
        assert_eq!(words.iter().map(|w| w.cx as i32).collect::<Vec<_>>(), [15, 115, 215, 65]);
    }
}
