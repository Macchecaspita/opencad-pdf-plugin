// SPDX-License-Identifier: GPL-3.0-only
//! Native Rust port of the `raster2dxf` metric digitization pipeline.
//!
//! Converts scanned or vector PDFs and raster images (PNG, JPEG, BMP, TIFF,
//! WebP, GIF) into metrically calibrated, geometrically rectified CAD entities
//! in real metres (`1 CAD unit = 1 m`), with semantic architectural layers
//! (`MURI`, `SCALE`, `FINESTRE`, `PORTE`, `RETINI`, `QUOTE`, `TESTI`) and `HAWKE` /
//! `METRICO_M` dimension styling.

pub mod blocks;
pub mod cad_emit;
pub mod chains;
pub mod classifier;
pub mod furniture;
pub mod hatch;
pub mod joints;
pub mod level;
pub mod measures;
pub mod oblique;
pub mod ocr_text;
pub mod pillars;
pub mod preprocess;
pub mod refiner;
pub mod reread;
pub mod screen;
pub mod shade;
pub mod sheet;
pub mod solid;
pub mod solver;
pub mod vectorizer;
pub mod walls;

use std::collections::BTreeMap;

/// Vectorization strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorMode {
    Auto,
    Skeleton,
    Contours,
    PdfVector,
}

/// Source drawing unit selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitMode {
    Auto,
    Meters,
    Centimeters,
    Millimeters,
}

/// Resolved source drawing unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedUnit {
    Meters,
    Centimeters,
    Millimeters,
}

impl ResolvedUnit {
    pub fn as_str(self) -> &'static str {
        match self {
            ResolvedUnit::Meters => "m",
            ResolvedUnit::Centimeters => "cm",
            ResolvedUnit::Millimeters => "mm",
        }
    }
}

/// CAD dimension style preset matching `raster2dxf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DimStyleKind {
    Hawke,
    MetricoM,
}

/// Raw vectorized segment in image pixel coordinates (y-down).
#[derive(Debug, Clone)]
pub struct VectorSegment {
    pub id: String,
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub length_px: f64,
    pub angle_deg: f64,
    pub layer: String,
    pub source: String,
    pub enabled: bool,
}

/// Raw vectorized circle in image pixel coordinates (y-down).
#[derive(Debug, Clone)]
pub struct VectorCircle {
    pub id: String,
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
    pub layer: String,
    pub source: String,
    pub enabled: bool,
}

/// Text detected via PDF extraction or embedded OCR.
#[derive(Debug, Clone)]
pub struct DetectedText {
    pub id: String,
    pub raw_text: String,
    pub bbox: [[f64; 2]; 4],
    pub cx: f64,
    pub cy: f64,
    pub width_px: f64,
    pub height_px: f64,
    pub angle_deg: f64,
    pub confidence: f64,
    pub source: String,
    pub is_dimension: bool,
    pub enabled: bool,
}

/// Numeric dimension constraint extracted from a text label or dimension chain.
#[derive(Debug, Clone)]
pub struct DimensionConstraint {
    pub id: String,
    pub text_id: Option<String>,
    pub raw_text: String,
    pub raw_value: f64,
    pub unit: ResolvedUnit,
    pub unit_explicit: bool,
    pub value_meters: f64,
    pub cx: f64,
    pub cy: f64,
    pub bbox: [[f64; 2]; 4],
    pub orientation_deg: f64,
    pub segment_id: Option<String>,
    pub p1: Option<[f64; 2]>,
    pub p2: Option<[f64; 2]>,
    pub is_chain_dim: bool,
    pub wall1_id: Option<String>,
    pub wall2_id: Option<String>,
    pub chain_pos_px: Option<f64>,
    pub enabled: bool,
    pub confidence: f64,
    pub inferred_scale_m_per_px: Option<f64>,
    pub is_outlier: bool,
    pub is_diameter: bool,
    pub is_radius: bool,
}

/// Per-dimension accuracy report after solving.
#[derive(Debug, Clone)]
pub struct DimensionReport {
    pub id: String,
    pub raw_text: String,
    pub raw_value: f64,
    pub unit: ResolvedUnit,
    pub target_meters: f64,
    pub actual_meters: Option<f64>,
    pub error_mm: Option<f64>,
    pub segment_id: Option<String>,
    pub enabled: bool,
    pub status: String,
}

/// Rectified CAD segment in real metres (y-up).
#[derive(Debug, Clone)]
pub struct SolvedSegment {
    pub id: String,
    pub x1_m: f64,
    pub y1_m: f64,
    pub x2_m: f64,
    pub y2_m: f64,
    pub x1_px: f64,
    pub y1_px: f64,
    pub x2_px: f64,
    pub y2_px: f64,
    pub length_m: f64,
    pub target_length_m: Option<f64>,
    pub error_mm: Option<f64>,
    pub constrained: bool,
    pub layer: String,
}

/// Rectified CAD circle in real metres (y-up).
#[derive(Debug, Clone)]
pub struct SolvedCircle {
    pub id: String,
    pub cx_m: f64,
    pub cy_m: f64,
    pub r_m: f64,
    pub layer: String,
}

/// Rectified CAD linear dimension in real metres (y-up).
#[derive(Debug, Clone)]
pub struct SolvedDimension {
    pub id: String,
    pub x1_m: f64,
    pub y1_m: f64,
    pub x2_m: f64,
    pub y2_m: f64,
    pub length_m: f64,
    pub on_chain_line: bool,
    pub base_x_m: Option<f64>,
    pub base_y_m: Option<f64>,
    pub dim_angle_deg: Option<f64>,
}

/// Summary of the ink-guided local AI refiner actions.
#[derive(Debug, Clone, Default)]
pub struct AiRefinementReport {
    pub overshoots_trimmed: usize,
    pub corners_closed: usize,
    pub wall_caps_fixed: usize,
    pub texts_corrected: usize,
    pub dimensions_recovered: usize,
    pub notes: Vec<String>,
}

impl AiRefinementReport {
    pub fn to_summary_lines(&self) -> Vec<String> {
        let mut parts = Vec::new();
        if self.overshoots_trimmed > 0 {
            parts.push(format!("{} sporgenze rimosse", self.overshoots_trimmed));
        }
        if self.corners_closed > 0 {
            parts.push(format!("{} angoli chiusi", self.corners_closed));
        }
        if self.wall_caps_fixed > 0 {
            parts.push(format!("{} chiusure muro corrette/ricostruite", self.wall_caps_fixed));
        }
        if self.texts_corrected > 0 {
            parts.push(format!("{} testi corretti", self.texts_corrected));
        }
        if self.dimensions_recovered > 0 {
            parts.push(format!("{} quote recuperate", self.dimensions_recovered));
        }
        parts
    }
}

/// Solver configuration.
#[derive(Debug, Clone)]
pub struct SolveConfig {
    pub unit_mode: UnitMode,
    pub rectify_geometry: bool,
    pub ortho_snap_deg: f64,
    pub endpoint_snap_px: f64,
    pub manual_scale_m_per_px: Option<f64>,
    pub include_dimensions: bool,
    pub include_texts: bool,
    pub dimstyle: DimStyleKind,
}

impl Default for SolveConfig {
    fn default() -> Self {
        Self {
            unit_mode: UnitMode::Auto,
            rectify_geometry: true,
            ortho_snap_deg: 1.8,
            endpoint_snap_px: 2.2,
            manual_scale_m_per_px: None,
            include_dimensions: true,
            include_texts: true,
            dimstyle: DimStyleKind::Hawke,
        }
    }
}

/// Full pipeline options exposed to the Open CAD Studio dialog.
#[derive(Debug, Clone)]
pub struct PipelineOptions {
    pub vector_mode: VectorMode,
    pub min_line_length_px: f64,
    pub threshold_sensitivity: f64,
    pub deskew: bool,
    pub detect_circles: bool,
    pub merge_tolerance_px: f64,
    pub enable_ai_refiner: bool,
    pub classify_layers: bool,
    pub separate_drawn_dim_lines: bool,
    /// Optional architectural scale denominator (e.g. `100.0` for 1:100) used
    /// as fallback when no readable dimensions are found.
    pub known_scale_denom: Option<f64>,
    pub solve: SolveConfig,
}

impl Default for PipelineOptions {
    fn default() -> Self {
        Self {
            vector_mode: VectorMode::Auto,
            min_line_length_px: 10.0,
            threshold_sensitivity: 0.62,
            deskew: true,
            detect_circles: true,
            merge_tolerance_px: 3.0,
            enable_ai_refiner: true,
            classify_layers: true,
            separate_drawn_dim_lines: true,
            known_scale_denom: None,
            solve: SolveConfig::default(),
        }
    }
}

/// Solved metric geometry output.
#[derive(Debug, Clone)]
pub struct SolveResult {
    pub scale_m_per_px: f64,
    pub scale_x_m_per_px: f64,
    pub scale_y_m_per_px: f64,
    pub scale_source: String,
    pub inferred_unit: ResolvedUnit,
    pub unit_reason: String,
    pub width_m: f64,
    pub height_m: f64,
    pub min_x_m: f64,
    pub min_y_m: f64,
    pub solved_segments: Vec<SolvedSegment>,
    pub solved_circles: Vec<SolvedCircle>,
    pub solved_dimensions: Vec<SolvedDimension>,
    pub dimension_reports: Vec<DimensionReport>,
    pub max_error_mm: f64,
    pub mean_error_mm: f64,
    pub constrained_count: usize,
}

/// Complete result of digitizing one page or raster image.
#[derive(Debug, Clone)]
pub struct PipelineOutput {
    pub file_type: String,
    pub used_mode: VectorMode,
    pub width_px: usize,
    pub height_px: usize,
    pub deskew_angle_deg: f64,
    pub texts: Vec<DetectedText>,
    pub dimensions: Vec<DimensionConstraint>,
    pub solve_result: SolveResult,
    /// Hatched areas, in pixels.
    pub hatches: Vec<hatch::HatchArea>,
    pub layer_counts: BTreeMap<String, usize>,
    pub ai_summary: Vec<String>,
    pub warnings: Vec<String>,
}

/// Normalize segment angle into `[0, 180)`.
pub fn normalize_angle_deg(dx: f64, dy: f64) -> f64 {
    let mut ang = dy.atan2(dx).to_degrees().rem_euclid(180.0);
    if ang >= 179.999 {
        ang = 0.0;
    }
    (ang * 1000.0).round() / 1000.0
}

/// Minimal undirected angular difference in `[0, 90]`.
pub fn angle_diff_deg(a: f64, b: f64) -> f64 {
    let d = (a - b).abs().rem_euclid(180.0);
    d.min(180.0 - d)
}

/// Run the full `raster2dxf` digitization pipeline on a PDF page (0-based
/// `page_index`) or raster image.
pub fn process_bytes(
    bytes: &[u8],
    filename: &str,
    page_index: usize,
    opts: &PipelineOptions,
    reader: Option<&plan2dxf_core::ocr::Reader>,
) -> Result<PipelineOutput, String> {
    let mut doc = preprocess::load_file_bytes(bytes, filename, page_index, opts.deskew)?;

    let mut warnings = Vec::new();
    // Grey areas go before the reading, words included.
    // Dots have their own step, further on.
    let lifted = if doc.file_type == "pdf_vector" { None } else { shade::lift(&doc.gray) }.filter(|_| screen::lift(&doc.gray).is_none());
    let unshaded = lifted.is_some();
    if let Some(clear) = lifted {
        doc.gray = clear;
    }
    let mut texts = ocr_text::detect_texts(&doc.gray, &doc.pdf_texts, doc.file_type == "pdf_raster", reader);

    let mut ai_summary = Vec::new();
    if unshaded {
        ai_summary.push("Fondo grigio tolto prima della lettura".to_string());
    }
    if opts.enable_ai_refiner {
        let (refined_texts, txt_rep) = refiner::refine_texts_italian_ai(&texts);
        texts = refined_texts;
        ai_summary.extend(txt_rep.to_summary_lines());
    }

    // Walls filled in black are read by their outline.
    if doc.file_type != "pdf_vector" && opts.vector_mode != VectorMode::Contours {
        let words: Vec<[f64; 4]> = texts
            .iter()
            .map(|t| {
                let of = |k: usize| t.bbox.iter().map(move |p| p[k]);
                [of(0).fold(f64::MAX, f64::min), of(1).fold(f64::MAX, f64::min), of(0).fold(f64::MIN, f64::max), of(1).fold(f64::MIN, f64::max)]
            })
            .collect();
        if let Some(clear) = screen::lift(&doc.gray) {
            doc.gray = clear;
            ai_summary.push("Fondo a puntini tolto prima della lettura".to_string());
        }
        if let Some(outlined) = solid::outline(&doc.gray, &words) {
            doc.gray = outlined;
            ai_summary.push("Muri pieni in nero letti dal loro contorno".to_string());
        }
        let boxes = pillars::clear(&mut doc.gray);
        if !boxes.is_empty() {
            ai_summary.push(format!("{} pilastri e canne fumarie senza il segno interno", boxes.len()));
        }
    }

    let (mut segments, mut circles, used_mode) = vectorizer::vectorize_document(
        &doc,
        &texts,
        opts.vector_mode,
        opts.min_line_length_px,
        opts.threshold_sensitivity,
        opts.detect_circles,
        opts.merge_tolerance_px,
    );

    if opts.enable_ai_refiner && used_mode != VectorMode::PdfVector {
        oblique::recover_oblique_lines(&mut segments, &doc.gray);
        let (refined_segs, geom_rep) = refiner::refine_geometry_local_ai(&segments, &doc.gray, 4.5, true);
        segments = refined_segs;
        ai_summary.extend(geom_rep.to_summary_lines());
    }

    if segments.is_empty() && circles.is_empty() {
        warnings.push("Nessuna linea rilevata: prova ad aumentare la sensibilità soglia o cambiare modalità.".to_string());
    }

    let (mut dimensions, _, _) = ocr_text::extract_dimension_constraints(&texts, opts.solve.unit_mode);
    if dimensions.is_empty() {
        warnings.push("Nessuna quota numerica riconosciuta automaticamente: puoi usare P2D_CALIBRA (2 punti) o indicare una scala.".to_string());
    }

    // The writing of the scale bar is not a dimension of the drawing.
    let scale_bar = sheet::scale_bar_m_per_px(&doc.pdf_segments, &doc.pdf_texts);
    if scale_bar.is_some() {
        dimensions.retain(|d| !d.raw_text.trim().to_lowercase().ends_with("metri"));
        for t in texts.iter_mut().filter(|t| t.raw_text.trim().to_lowercase().ends_with("metri")) {
            t.is_dimension = false;
        }
    }

    let mut layer_counts = BTreeMap::new();
    if opts.classify_layers && used_mode != VectorMode::PdfVector {
        let (classified_segs, updated_dims, mut counts) =
            classifier::classify_drawing_layers(&segments, &dimensions, &texts, opts.separate_drawn_dim_lines);
        segments = classified_segs;
        dimensions = updated_dims;
        let sheet_lines = sheet::separate_sheet_frame(&mut segments, &mut counts, doc.width_px, doc.height_px);
        if sheet_lines > 0 {
            ai_summary.push(format!("{sheet_lines} linee di cornice e cartiglio sul layer CARTIGLIO"));
        }
        let chain_cnt = dimensions.iter().filter(|d| d.is_chain_dim).count();
        if let Some(&sc) = counts.get("SCALE") {
            if sc > 0 {
                ai_summary.push(format!("Layer SCALE: {sc} linee"));
            }
        }
        if let Some(&qd) = counts.get("QUOTE_DISEGNATE") {
            if qd > 0 {
                ai_summary.push(format!("{qd} linee quota separate ({chain_cnt} catene HAWKE)"));
            }
        }
        layer_counts = counts;
    } else {
        for s in &mut segments {
            s.layer = "MURI".to_string();
        }
        layer_counts.insert("MURI".to_string(), segments.len());
    }

    dimensions = solver::link_dimensions_to_segments(&dimensions, &segments, false, None);

    // Derive fallback paper-to-metres scale from user `known_scale_denom` OR
    // auto-detected sheet scale (`Scala 1:200`, `1:100`, etc.) + DPI / paper size (A4/A3)!
    // When an explicit sheet scale + paper format is detected on a cadastral planimetry,
    // ignore 1-2 stray bare header integers (e.g. parcel/protocol numbers) unless there are
    // genuine decimal / explicit-unit architectural dimensions.
    let mut solve_cfg = opts.solve.clone();
    // The scale bar printed on the border of the sheet is true even when the
    // sheet was shrunk to fit the paper, unlike a written "1:200".
    if solve_cfg.manual_scale_m_per_px.is_none() && opts.known_scale_denom.is_none() {
        if let Some(scale) = scale_bar {
            solve_cfg.manual_scale_m_per_px = Some(scale);
            ai_summary.push(format!("Scala presa dalla barra metrica del foglio ({scale:.5} m/px)"));
            // Numbers that say otherwise are not dimensions of this drawing.
            for d in &mut dimensions {
                let drawn = d
                    .segment_id
                    .as_ref()
                    .and_then(|id| segments.iter().find(|s| &s.id == id))
                    .map(|s| s.length_px)
                    .or_else(|| d.p1.zip(d.p2).map(|(a, b)| (b[0] - a[0]).hypot(b[1] - a[1])))
                    .map(|px| px * scale);
                if !drawn.is_some_and(|m| (m - d.value_meters).abs() <= d.value_meters * 0.1) {
                    d.enabled = false;
                }
            }
        }
    }
    // Walls told by the thickness of their strokes, on sheets that have two.
    let by_weight = opts.enable_ai_refiner && opts.classify_layers && used_mode == VectorMode::Skeleton;
    let mut rebuilt = false;
    // The lines of the hatches come back at the end as whole areas.
    let hatched = if by_weight { hatch::take(&mut segments) } else { Vec::new() };
    if !hatched.is_empty() {
        for d in &mut dimensions {
            for id in [&mut d.segment_id, &mut d.wall1_id, &mut d.wall2_id] {
                if id.as_ref().is_some_and(|i| !segments.iter().any(|s| &s.id == i)) {
                    *id = None;
                }
            }
        }
        dimensions = solver::link_dimensions_to_segments(&dimensions, &segments, false, None);
    }
    let recount = |segments: &[VectorSegment], counts: &mut BTreeMap<String, usize>| {
        for layer in ["MURI", "SCALE", "FINESTRE", "PORTE", furniture::LAYER, sheet::LAYER] {
            counts.insert(layer.to_string(), segments.iter().filter(|s| s.enabled && s.layer == layer).count());
        }
    };
    let weight_note = "Muri, porte e finestre riconosciuti dallo spessore dei tratti";
    // Where the words are, so that their strokes are not taken for walls.
    let words: Vec<[f64; 4]> = texts
        .iter()
        .map(|t| {
            let of = |k: usize| t.bbox.iter().map(move |p| p[k]);
            [of(0).fold(f64::MAX, f64::min), of(1).fold(f64::MAX, f64::min), of(0).fold(f64::MIN, f64::max), of(1).fold(f64::MIN, f64::max)]
        })
        .filter(|b| (b[2] - b[0]).min(b[3] - b[1]) <= 48.0)
        .collect();
    // Dimensions measured on the ink between their ticks, when enough agree.
    let mut agreed = None;
    if solve_cfg.manual_scale_m_per_px.is_none() && opts.known_scale_denom.is_none() && used_mode != VectorMode::PdfVector {
        let ink = preprocess::make_ink_mask(&doc.gray);
        let mut chain = chains::read(&ink, &dimensions, false);
        if let (None, Some(reader)) = (&chain, reader) {
            let more = reread::seek(&doc.gray, &ink, reader, &segments, &dimensions);
            if more.len() >= 3 {
                // The numbers on the lines tell the unit better than all the
                // figures of the sheet, room numbers included.
                let unit = more.iter().map(|d| d.unit).find(|u| *u != ResolvedUnit::Meters);
                let mut all: Vec<DimensionConstraint> = dimensions.clone();
                if let Some(unit) = unit {
                    for d in all.iter_mut().filter(|d| !d.unit_explicit && d.raw_value.fract() == 0.0) {
                        d.unit = unit;
                        d.value_meters = d.raw_value / if unit == ResolvedUnit::Millimeters { 1000.0 } else { 100.0 };
                    }
                }
                all.extend(more);
                chain = chains::read(&ink, &all, true);
                if chain.is_some() {
                    dimensions = all;
                }
            }
        }
        if let Some(mut found) = chain {
            let read = dimensions.iter().filter(|d| d.enabled).count();
            for d in &mut dimensions {
                d.enabled = false;
            }
            for m in &found.readings {
                let d = &mut dimensions[m.dim];
                d.enabled = true;
                d.is_outlier = false;
                d.is_chain_dim = true;
                (d.p1, d.p2) = (Some(m.p1), Some(m.p2));
                (d.segment_id, d.wall1_id, d.wall2_id) = (None, None, None);
            }
            solve_cfg.manual_scale_m_per_px = Some(found.m_per_px);
            if opts.classify_layers && opts.separate_drawn_dim_lines {
                let (mut aside, folds) = chains::set_aside(&mut segments, &found.lines, doc.width_px, doc.height_px);
                let thickness = if by_weight { walls::rebuild(&mut segments, &doc.gray, &words) } else { None };
                rebuilt = thickness.is_some();
                // Walls metres or millimetres thick: the unit was misread.
                let wall = thickness.unwrap_or(0.0) * found.m_per_px;
                let times = [0.01, 0.001, 100.0, 1000.0].into_iter().find(|k| (0.05..=1.0).contains(&(wall * k)));
                if let (true, Some(k)) = (wall > 0.0 && !(0.03..=1.5).contains(&wall), times) {
                    found.m_per_px *= k;
                    solve_cfg.manual_scale_m_per_px = Some(found.m_per_px);
                    for d in &mut dimensions {
                        d.value_meters *= k;
                        d.unit = match (d.unit, k < 1.0) {
                            (_, true) if k < 0.005 => ResolvedUnit::Millimeters,
                            (ResolvedUnit::Meters, true) => ResolvedUnit::Centimeters,
                            (u, true) => u,
                            _ => ResolvedUnit::Meters,
                        };
                    }
                }
                if rebuilt {
                    chains::drop_walls(&mut found.lines, &segments);
                    aside += chains::set_aside(&mut segments, &found.lines, doc.width_px, doc.height_px).0;
                    ai_summary.push(weight_note.to_string());
                } else {
                    aside += chains::set_loose_aside(&mut segments, &ink);
                    let joined = chains::bridge(&mut segments, &ink);
                    if joined > 0 {
                        ai_summary.push(format!("{joined} interruzioni dei muri chiuse seguendo l'inchiostro"));
                    }
                }
                let (reread, measured) =
                    reread::complete(&doc.gray, &ink, reader, &found, &segments, &folds, &mut dimensions, &mut texts);
                ai_summary.push(format!("{reread} quote rilette sulle tacche, {measured} non leggibili e misurate (segnate ~)"));
                chains::rub_out(&mut segments, &found.lines, &dimensions);
                if aside > 0 {
                    ai_summary.push(format!("{aside} linee di quota, titolo e pieghe sul layer CARTIGLIO"));
                }
                recount(&segments, &mut layer_counts);
            }
            agreed = Some(format!("Scala da {} quote concordi su {read} lette", found.readings.len()));
        }
    }
    let thickness = if by_weight && !rebuilt { walls::rebuild(&mut segments, &doc.gray, &words) } else { None };
    if let Some(thickness) = thickness {
        ai_summary.push(weight_note.to_string());
        recount(&segments, &mut layer_counts);
        // The lines the dimensions were tied to are others now.
        for d in &mut dimensions {
            if d.segment_id.as_ref().is_some_and(|id| !segments.iter().any(|s| &s.id == id)) {
                d.segment_id = None;
            }
        }
        dimensions = solver::link_dimensions_to_segments(&dimensions, &segments, false, None);
        // A number that would make the walls metres or millimetres thick is
        // the number of a room, not a dimension.
        for d in dimensions.iter_mut().filter(|d| d.enabled) {
            if d.inferred_scale_m_per_px.is_some_and(|s| thickness > 0.0 && !(0.05..=1.0).contains(&(s * thickness))) {
                d.enabled = false;
            }
        }
    }
    let mut hatches = if hatched.is_empty() {
        Vec::new()
    } else {
        let layer = (rebuilt || thickness.is_some()).then_some(sheet::LAYER);
        let found = hatch::areas(hatched, &mut segments, &doc.gray, layer);
        recount(&segments, &mut layer_counts);
        if !found.is_empty() {
            layer_counts.insert(hatch::LAYER.to_string(), found.len());
            ai_summary.push(format!("{} retini riconosciuti, dentro il loro contorno, sul layer RETINI", found.len()));
        }
        found
    };
    if rebuilt || thickness.is_some() {
        let n = furniture::collect(&mut segments, &circles, &doc.gray, &words);
        if n > 0 {
            ai_summary.push(format!("{n} arredi e sanitari sul layer {}", furniture::LAYER));
        }
        recount(&segments, &mut layer_counts);
    }
    // The measures written on the sheet, where they add up, go before the ink.
    if let (Some(source), Some(m_per_px), true) = (&mut agreed, solve_cfg.manual_scale_m_per_px, solve_cfg.rectify_geometry) {
        if let Some(r) = measures::settle(&mut segments, &mut circles, &mut dimensions, &mut texts, &mut hatches, m_per_px) {
            solve_cfg.manual_scale_m_per_px = Some(r.m_per_px);
            *source = format!("Scala da {} catene di quote che tornano", r.chains);
            let round = measures::round_openings(&mut segments, &r);
            ai_summary.push(format!(
                "{} catene di quote tornano: {} fili di muro sulle misure scritte, {} quote ricavate dalla somma, {} aperture a misura tonda",
                r.chains, r.faces, r.filled, round
            ));
            if r.wrong > 0 {
                warnings.push(format!("{} quote non concordano con le catene: sono segnate ~ con la misura del disegno", r.wrong));
            }
        }
    }
    let (detected_scale, detected_paper_mm) = ocr_text::detect_sheet_scale_and_paper(&texts);
    let has_sheet_scale_and_paper = opts.known_scale_denom.or(detected_scale).is_some()
        && (doc.dpi.is_some() || detected_paper_mm.is_some());
    let linked_dims: Vec<&DimensionConstraint> = dimensions
        .iter()
        .filter(|d| {
            d.enabled
                && !d.is_outlier
                && d.value_meters > 0.0
                && (d.segment_id.is_some() || (d.p1.is_some() && d.p2.is_some()))
        })
        .collect();
    let has_strong_linked_dim = if has_sheet_scale_and_paper {
        linked_dims.len() >= 3
            || linked_dims
                .iter()
                .any(|d| d.unit_explicit || (d.raw_value - d.raw_value.round()).abs() > 1e-4)
    } else {
        !linked_dims.is_empty()
    };
    if solve_cfg.manual_scale_m_per_px.is_none() && !has_strong_linked_dim {
        if has_sheet_scale_and_paper {
            // Clear spurious stray header integers so the solver honors the sheet scale cleanly
            for d in &mut dimensions {
                if !d.unit_explicit && (d.raw_value - d.raw_value.round()).abs() < 1e-4 {
                    d.enabled = false;
                }
            }
        }
        let eff_denom = opts.known_scale_denom.or(detected_scale);
        let eff_dpi = doc.dpi.or_else(|| {
            detected_paper_mm.map(|(pw_mm, ph_mm)| {
                let long_px = doc.width_px.max(doc.height_px) as f64;
                let long_mm = pw_mm.max(ph_mm);
                long_px / (long_mm / 25.4)
            })
        });
        if let (Some(denom), Some(dpi)) = (eff_denom, eff_dpi) {
            if denom > 0.0 && dpi > 10.0 {
                solve_cfg.manual_scale_m_per_px = Some((0.0254 / dpi) * denom);
                ai_summary.push(format!(
                    "Scala foglio 1:{denom:.0} rilevata ({dpi:.0} DPI → {:.5} m/px)",
                    (0.0254 / dpi) * denom
                ));
            }
        }
    }

    let (mut solve_result, final_dims) =
        solver::solve_geometry(&segments, &circles, &dimensions, doc.height_px, &solve_cfg, false);
    if let Some(source) = agreed {
        solve_result.scale_source = source;
    }

    Ok(PipelineOutput {
        file_type: doc.file_type,
        used_mode,
        width_px: doc.width_px,
        height_px: doc.height_px,
        deskew_angle_deg: doc.deskew_angle_deg,
        texts,
        dimensions: final_dims,
        solve_result,
        hatches,
        layer_counts,
        ai_summary,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster2dxf::classifier::classify_drawing_layers;
    use crate::raster2dxf::ocr_text::{infer_drawing_unit, parse_dimension_string};
    use crate::raster2dxf::preprocess::{binarize_drawing, GrayImage};
    use crate::raster2dxf::refiner::{auto_fillet_cad_lines, fillet_two_lines_r0, refine_texts_italian_ai};
    use crate::raster2dxf::solver::{link_dimensions_to_segments, solve_geometry};
    use crate::raster2dxf::vectorizer::{detect_circles, thin_zhang_suen, trace_skeleton_polylines};

    #[test]
    fn parses_italian_dimensions_and_rejects_non_dims() {
        let p = parse_dimension_string("m. 10,70").unwrap();
        assert!((p.raw_value - 10.7).abs() < 1e-6);
        assert_eq!(p.explicit_unit, Some(ResolvedUnit::Meters));
        assert!(p.unit_explicit);

        let p2 = parse_dimension_string("-m..3.50").unwrap();
        assert!((p2.raw_value - 3.5).abs() < 1e-6);
        assert_eq!(p2.explicit_unit, Some(ResolvedUnit::Meters));

        let p3 = parse_dimension_string("rn. 4,30").unwrap();
        assert!((p3.raw_value - 4.3).abs() < 1e-6);
        assert_eq!(p3.explicit_unit, Some(ResolvedUnit::Meters));

        let p4 = parse_dimension_string("350 cm").unwrap();
        assert!((p4.raw_value - 350.0).abs() < 1e-6);
        assert_eq!(p4.explicit_unit, Some(ResolvedUnit::Centimeters));

        let p5 = parse_dimension_string("Ø 250 mm").unwrap();
        assert!(p5.is_diameter);
        assert_eq!(p5.explicit_unit, Some(ResolvedUnit::Millimeters));

        // Non-dimensions must be rejected (areas, scales, elevations, ceiling heights, bare 1-digit numbers)
        assert!(parse_dimension_string("15 mq").is_none());
        assert!(parse_dimension_string("1:100").is_none());
        assert!(parse_dimension_string("+3.00").is_none());
        assert!(parse_dimension_string("100x200").is_none());
        assert!(parse_dimension_string("SOGGIORNO").is_none());
        assert!(parse_dimension_string("H.= 2,50 m").is_none());
        assert!(parse_dimension_string("H = 3.00").is_none());
        assert!(parse_dimension_string("1").is_none());
        assert!(parse_dimension_string("7").is_none());

        // Cadastral sheet scale & paper size detection
        let mk_t = |s: &str, cx: f64, cy: f64| DetectedText {
            id: "t".into(),
            raw_text: s.into(),
            bbox: [[cx - 20.0, cy - 6.0], [cx + 20.0, cy - 6.0], [cx + 20.0, cy + 6.0], [cx - 20.0, cy + 6.0]],
            cx,
            cy,
            width_px: 40.0,
            height_px: 12.0,
            angle_deg: 0.0,
            confidence: 0.9,
            source: "ocr".into(),
            is_dimension: false,
            enabled: true,
        };
        let (sc, paper) = ocr_text::detect_sheet_scale_and_paper(&[
            mk_t("Scheda n. 1", 80.0, 280.0),
            mk_t("200", 300.0, 282.0),
            mk_t("Formato stampa richiesto: A4(210x297)", 400.0, 1600.0),
        ]);
        assert_eq!(sc, Some(200.0));
        assert_eq!(paper, Some((210.0, 297.0)));
    }

    #[test]
    fn reads_handwritten_numbers_with_stray_signs() {
        for (text, value) in [("6.05.", 6.05), ("2.15:", 2.15), ("$4.12", 4.12), ("45!", 45.0), ("$.80", 5.8), ("s. 40", 5.4)] {
            assert_eq!(parse_dimension_string(text).map(|p| p.raw_value), Some(value), "{text}");
        }
        assert!(parse_dimension_string(".25").is_none());
        assert!(parse_dimension_string("110.").is_none());
        assert!(parse_dimension_string("-0.50").is_none());
    }

    #[test]
    fn metres_and_centimetres_on_the_same_sheet() {
        use crate::raster2dxf::ocr_text::{mixed_units, unit_of};
        let sheet = [("4.20", 4.2, false), ("6.05.", 6.05, false), ("26", 26.0, false), ("230", 230.0, false)];
        assert!(mixed_units(sheet.into_iter(), UnitMode::Auto));
        assert!(!mixed_units(sheet.into_iter(), UnitMode::Centimeters));
        assert!(!mixed_units([("26", 26.0, false), ("230", 230.0, false)].into_iter(), UnitMode::Auto));
        for (text, value, unit) in [("6.05.", 6.05, ResolvedUnit::Meters), ("26", 26.0, ResolvedUnit::Centimeters)] {
            assert_eq!(unit_of(text, value, ResolvedUnit::Centimeters, true), unit);
            assert_eq!(unit_of(text, value, ResolvedUnit::Meters, true), unit);
        }
    }

    #[test]
    fn infers_units_automatically() {
        let cm_items: Vec<_> = ["350", "420", "120", "80"]
            .into_iter()
            .filter_map(parse_dimension_string)
            .collect();
        assert_eq!(infer_drawing_unit(&cm_items, UnitMode::Auto).0, ResolvedUnit::Centimeters);

        let mm_items: Vec<_> = ["3500", "4200", "1200", "800"]
            .into_iter()
            .filter_map(parse_dimension_string)
            .collect();
        assert_eq!(infer_drawing_unit(&mm_items, UnitMode::Auto).0, ResolvedUnit::Millimeters);

        let m_items: Vec<_> = ["3.50", "4.20", "1.20"]
            .into_iter()
            .filter_map(parse_dimension_string)
            .collect();
        assert_eq!(infer_drawing_unit(&m_items, UnitMode::Auto).0, ResolvedUnit::Meters);
    }

    #[test]
    fn refines_italian_room_names_and_handwritten_dims() {
        let mk = |s: &str| DetectedText {
            id: "t".into(),
            raw_text: s.into(),
            bbox: [[0.0, 0.0], [50.0, 0.0], [50.0, 15.0], [0.0, 15.0]],
            cx: 25.0,
            cy: 7.5,
            width_px: 50.0,
            height_px: 15.0,
            angle_deg: 0.0,
            confidence: 0.9,
            source: "ocr".into(),
            is_dimension: false,
            enabled: true,
        };
        let (out, rep) = refine_texts_italian_ai(&[mk("m.1,z0"), mk("praRZO"), mk("BA9N0")]);
        assert_eq!(out[0].raw_text, "m. 1,70");
        assert!(out[0].is_dimension);
        assert_eq!(out[1].raw_text, "pranzo");
        assert_eq!(out[2].raw_text, "BAGNO");
        assert_eq!(rep.dimensions_recovered, 1);
        assert_eq!(rep.texts_corrected, 2);
    }

    #[test]
    fn fillet_r0_and_auto_fillet_close_corners() {
        let (a1, a2, b1, b2) = fillet_two_lines_r0([0.0, 0.0], [9.8, 0.0], [10.0, 0.3], [10.0, 5.0]).unwrap();
        assert!((a2[0] - 10.0).abs() < 1e-6 && a2[1].abs() < 1e-6);
        assert!((b1[0] - 10.0).abs() < 1e-6 && b1[1].abs() < 1e-6);
        assert!((a1[0]).abs() < 1e-6 && (b2[1] - 5.0).abs() < 1e-6);

        // Parallel lines must error
        assert!(fillet_two_lines_r0([0.0, 0.0], [10.0, 0.0], [0.0, 2.0], [10.0, 2.0]).is_err());

        let (fixed, closed) = auto_fillet_cad_lines(
            &[([0.0, 0.0], [4.92, 0.0]), ([5.0, 0.08], [5.0, 3.0])],
            0.15,
        );
        assert!(closed >= 1);
        assert!((fixed[0].1[0] - 5.0).abs() < 1e-6);
        assert!((fixed[1].0[1] - 0.0).abs() < 1e-6);
    }

    #[test]
    fn vectorizes_synthetic_rectangle_and_circle() {
        let mut img = GrayImage::new(300, 220, 240); // light gray paper
        // Draw crisp black rectangle (3px thick)
        for t in 0..3 {
            for x in 40..=180 {
                img.set(x, 40 + t, 20);
                img.set(x, 160 + t, 20);
            }
            for y in 40..=162 {
                img.set(40 + t, y, 20);
                img.set(180 + t, y, 20);
            }
        }
        // Draw circle centered at (240, 110), r = 30
        for deg in 0..720 {
            let rad = (deg as f64 * 0.5).to_radians();
            for dr in -1i32..=1 {
                let r = 30.0 + dr as f64;
                let x = (240.0 + r * rad.cos()).round() as usize;
                let y = (110.0 + r * rad.sin()).round() as usize;
                img.set(x, y, 20);
            }
        }

        let bin = binarize_drawing(&img, 0.55);
        let circles = detect_circles(&bin, 12.0);
        assert_eq!(circles.len(), 1);
        assert!((circles[0].cx - 240.0).abs() < 2.5);
        assert!((circles[0].cy - 110.0).abs() < 2.5);
        assert!((circles[0].r - 30.0).abs() < 2.5);

        let skel = thin_zhang_suen(&bin, 40);
        let segs = trace_skeleton_polylines(&skel, 1.9);
        assert!(segs.len() >= 4);
    }

    #[test]
    fn classifies_stairs_and_keeps_the_shape_of_a_quoted_room() {
        let mk_seg = |id: &str, x1: f64, y1: f64, x2: f64, y2: f64| VectorSegment {
            id: id.into(),
            x1,
            y1,
            x2,
            y2,
            length_px: (x2 - x1).hypot(y2 - y1),
            angle_deg: normalize_angle_deg(x2 - x1, y2 - y1),
            layer: "MURI".into(),
            source: "skeleton".into(),
            enabled: true,
        };

        // 4-wall room slightly off-square (~400 x 300 px -> target 4.00 m x 3.00 m)
        // plus a 6-tread staircase on the right!
        let mut segs = vec![
            mk_seg("s0", 100.0, 100.0, 505.0, 102.0), // top wall (~405 px -> target 4.00 m)
            mk_seg("s1", 505.0, 102.0, 503.0, 405.0), // right wall (~303 px -> target 3.00 m)
            mk_seg("s2", 503.0, 405.0, 100.0, 403.0), // bottom wall
            mk_seg("s3", 100.0, 403.0, 100.0, 100.0), // left wall
        ];
        // 6 horizontal stair treads spaced by 18 px
        for k in 0..6 {
            let y = 140.0 + k as f64 * 18.0;
            segs.push(mk_seg(&format!("st_{k}"), 360.0, y, 440.0, y));
        }

        let dims = vec![
            DimensionConstraint {
                id: "d0".into(),
                text_id: Some("t0".into()),
                raw_text: "m. 4,00".into(),
                raw_value: 4.0,
                unit: ResolvedUnit::Meters,
                unit_explicit: true,
                value_meters: 4.0,
                cx: 300.0,
                cy: 85.0,
                bbox: [[270.0, 75.0], [330.0, 75.0], [330.0, 95.0], [270.0, 95.0]],
                orientation_deg: 0.0,
                segment_id: None,
                p1: None,
                p2: None,
                is_chain_dim: false,
                wall1_id: None,
                wall2_id: None,
                chain_pos_px: None,
                enabled: true,
                confidence: 0.95,
                inferred_scale_m_per_px: None,
                is_outlier: false,
                is_diameter: false,
                is_radius: false,
            },
            DimensionConstraint {
                id: "d1".into(),
                text_id: Some("t1".into()),
                raw_text: "m. 3,00".into(),
                raw_value: 3.0,
                unit: ResolvedUnit::Meters,
                unit_explicit: true,
                value_meters: 3.0,
                cx: 525.0,
                cy: 250.0,
                bbox: [[515.0, 220.0], [535.0, 220.0], [535.0, 280.0], [515.0, 280.0]],
                orientation_deg: 90.0,
                segment_id: None,
                p1: None,
                p2: None,
                is_chain_dim: false,
                wall1_id: None,
                wall2_id: None,
                chain_pos_px: None,
                enabled: true,
                confidence: 0.95,
                inferred_scale_m_per_px: None,
                is_outlier: false,
                is_diameter: false,
                is_radius: false,
            },
        ];

        let (classified, dims, counts) = classify_drawing_layers(&segs, &dims, &[], true);
        assert_eq!(counts.get("SCALE").copied().unwrap_or(0), 6);

        let linked = link_dimensions_to_segments(&dims, &classified, false, None);
        let (res, _) = solve_geometry(&classified, &[], &linked, 600, &SolveConfig::default(), false);
        assert_eq!(res.constrained_count, 2);
        // One scale for both sides: the walls are not moved to fit the numbers.
        assert!(res.max_error_mm < 15.0, "{} mm", res.max_error_mm);
        assert_eq!(res.scale_x_m_per_px, res.scale_y_m_per_px);
        let ratio = res.width_m / res.height_m;
        assert!((ratio - 405.0 / 304.0).abs() < 0.02, "{ratio}");
    }

    #[test]
    fn end_to_end_pipeline_on_png_bytes() {
        // Encode a small synthetic PNG floorplan and run full process_bytes
        let mut img = image::GrayImage::from_pixel(320, 240, image::Luma([255u8]));
        for t in 0..3u32 {
            for x in 40..=260 {
                img.put_pixel(x, 40 + t, image::Luma([10u8]));
                img.put_pixel(x, 190 + t, image::Luma([10u8]));
            }
            for y in 40..=192 {
                img.put_pixel(40 + t, y, image::Luma([10u8]));
                img.put_pixel(260 + t, y, image::Luma([10u8]));
            }
        }
        let mut buf = Vec::new();
        image::DynamicImage::ImageLuma8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();

        let out = process_bytes(&buf, "test_plan.png", 0, &PipelineOptions::default(), None).unwrap();
        assert_eq!(out.file_type, "image");
        assert!(out.solve_result.solved_segments.len() >= 4);
        assert!(out.solve_result.width_m > 0.0 && out.solve_result.height_m > 0.0);
    }

    /// A page of 600 x 600 points: a border with a bar of 100 points marked
    /// "10 metri" and, if `scan`, a picture of a room in the middle.
    fn registry_pdf(scan: bool) -> Vec<u8> {
        let mut px = vec![255u8; 200 * 200];
        for k in 40..160 {
            for t in 0..2 {
                for (x, y) in [(k, 40 + t), (k, 158 + t), (40 + t, k), (158 + t, k)] {
                    px[y * 200 + x] = 0;
                }
            }
        }
        let mut content = String::from("1 w 30 30 540 540 re S 565 200 m 575 200 l S 565 300 m 575 300 l S\n");
        content.push_str("BT /F1 10 Tf 0 -1 1 0 578 268 Tm (10 metri) Tj ET\n");
        if scan {
            content.push_str("q 400 0 0 400 100 100 cm /Im1 Do Q\n");
        }
        let mut objs: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 600] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R >> >> >>".to_vec(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        ];
        let mut im = format!("<< /Type /XObject /Subtype /Image /Width 200 /Height 200 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {} >>\nstream\n", px.len()).into_bytes();
        im.extend(&px);
        im.extend(b"\nendstream");
        objs.push(im);
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n", i + 1).bytes());
            out.extend(o);
            out.extend(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).bytes());
        out
    }

    #[test]
    fn a_scan_inside_a_drawn_border_is_read_at_the_scale_of_its_bar() {
        let out = process_bytes(&registry_pdf(true), "scheda.pdf", 0, &PipelineOptions::default(), None).unwrap();
        assert_eq!((out.file_type.as_str(), out.used_mode), ("pdf_raster", VectorMode::Skeleton));
        // 100 points are 10 m, so the page of 600 points is 60 m.
        let page_m = out.solve_result.scale_m_per_px * out.width_px as f64;
        assert!((page_m - 60.0).abs() < 0.3, "{page_m}");
        // The room is there (24 m wide) and the border is not among the walls.
        let walls: Vec<_> = out.solve_result.solved_segments.iter().filter(|s| s.layer == "MURI").collect();
        assert!(walls.iter().any(|s| (s.length_m - 23.8).abs() < 0.6), "{walls:?}");
        assert!(walls.iter().all(|s| s.length_m < 30.0), "{walls:?}");
        assert!(out.layer_counts.get(sheet::LAYER).is_some_and(|&n| n >= 4));
    }

    #[test]
    fn a_drawn_page_is_still_read_as_drawn() {
        let out = process_bytes(&registry_pdf(false), "disegno.pdf", 0, &PipelineOptions::default(), None).unwrap();
        assert_eq!((out.file_type.as_str(), out.used_mode), ("pdf_vector", VectorMode::PdfVector));
    }
}
