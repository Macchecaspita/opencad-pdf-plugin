// SPDX-License-Identifier: GPL-3.0-only
//! Emits a solved `raster2dxf` [`PipelineOutput`] directly into Open CAD Studio
//! using `prototipo.dwg` semantic layers (`MURI`, `FINESTRE`, `PORTE`, `SCALE`,
//! `QUOTE`, `TESTI`), `BYLAYER` colours & lineweights, `ROMANS` text style,
//! `BLK1` architectural tick block, and `HAWKE` / `METRICO_M` dimension styles.

use ocs_plugin_api::host::codec;
use ocs_plugin_api::host::{HostApi, LayerConfig, TableOperation, TextStyleConfig};

use codec::entities::{Circle, Dimension, DimensionLinear, Line, Text};
use codec::{Color, EntityType, Handle, LineWeight, Vector3};

use crate::raster2dxf::{sheet, DimStyleKind, PipelineOutput, SolveConfig};

const PROTOTIPO_LAYERS: &[(&str, u8, Option<i16>)] = &[
    ("MURI", 7, Some(40)),
    ("FINESTRE", 34, None),
    ("PORTE", 34, None),
    ("SCALE", 2, None),
    ("QUOTE", 1, None),
    ("TESTI", 1, None),
];

fn ensure_prototipo_layer(host: &mut dyn HostApi, name: &str, aci: u8, lw: Option<i16>) {
    if host.document().layers.get(name).is_some() {
        return;
    }
    let config = || LayerConfig {
        name: name.to_string(),
        color: Some(Color::from_index(aci as i16)),
        lineweight: lw.map(LineWeight::Value),
        ..Default::default()
    };
    if host.add_layer(config()).is_none() {
        let _ = host.table_operation(TableOperation::LayerCreate { config: config() });
    }
}

/// Ensure `ROMANS` text style, `BLK1` architectural tick block, and `HAWKE` or
/// `METRICO_M` dimension style exist in the drawing.
pub fn ensure_prototipo_styles_and_blocks(
    host: &mut dyn HostApi,
    kind: DimStyleKind,
    max_span_m: f64,
) -> String {
    // 1. Standard prototipo layers
    for &(name, aci, lw) in PROTOTIPO_LAYERS {
        ensure_prototipo_layer(host, name, aci, lw);
    }

    // 2. ROMANS text style
    if !host.document().text_styles.iter().any(|t| t.name.eq_ignore_ascii_case("ROMANS")) {
        let _ = host.table_operation(TableOperation::TextStyleCreate {
            config: TextStyleConfig {
                name: "ROMANS".to_string(),
                font_file: Some("romans.shx".to_string()),
                ..Default::default()
            },
        });
    }

    // 3. Exact BLK1 architectural tick block from prototipo.dwg (3 lines on layer "0", ByBlock)
    let has_blk1 = host
        .document()
        .block_records
        .iter()
        .any(|b| b.name.eq_ignore_ascii_case("BLK1"));
    if !has_blk1 {
        let mut blk_lines = Vec::new();
        for (a, b) in [
            ([-0.5, -0.5, 0.0], [0.5, 0.5, 0.0]),
            ([0.0, 1.0, 0.0], [0.0, -1.0, 0.0]),
            ([-1.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
        ] {
            let mut l = Line::new();
            l.start = Vector3::new(a[0], a[1], a[2]);
            l.end = Vector3::new(b[0], b[1], b[2]);
            l.common.layer = "0".to_string();
            l.common.color = Color::ByBlock;
            blk_lines.push(EntityType::Line(l));
        }
        let handles = host.add_entities(blk_lines);
        if !handles.is_empty() {
            let _ = host.table_operation(TableOperation::BlockCreate {
                name: "BLK1".to_string(),
                entities: handles,
                base_point: [0.0, 0.0, 0.0],
                erase_originals: true,
                description: Some("Architectural tick block (HAWKE)".to_string()),
            });
        }
    }

    let has_romans = host
        .document()
        .text_styles
        .iter()
        .any(|t| t.name.eq_ignore_ascii_case("ROMANS"));
    let has_blk1_now = host
        .document()
        .block_records
        .iter()
        .any(|b| b.name.eq_ignore_ascii_case("BLK1"));

    match kind {
        DimStyleKind::Hawke => {
            let name = "HAWKE".to_string();
            if !host.document().dim_styles.iter().any(|s| s.name == name) {
                let base_props = r#"{"dimasz":0.08,"dimexo":0.05,"dimdli":0.0,"dimexe":0.0,"dimtad":1,"dimtxt":0.14,"dimgap":0.05,"dimdec":2,"dimdsep":46,"dimscale":1.0,"dimlfac":1.0,"dimclrd":256,"dimclre":256,"dimclrt":256}"#;
                let _ = host.table_operation(TableOperation::DimStyleCreate {
                    name: name.clone(),
                    copy_from: None,
                    properties: base_props.to_string(),
                });
                for prop in [
                    r#"{"dimse1":true}"#,
                    r#"{"dimse2":true}"#,
                    r#"{"dimtix":true}"#,
                ] {
                    let _ = host.table_operation(TableOperation::DimStyleModify {
                        name: name.clone(),
                        properties: prop.to_string(),
                    });
                }
                if has_romans {
                    let _ = host.table_operation(TableOperation::DimStyleModify {
                        name: name.clone(),
                        properties: r#"{"dimtxsty":"ROMANS"}"#.to_string(),
                    });
                }
                if has_blk1_now {
                    for prop in [r#"{"dimblk1":"BLK1"}"#, r#"{"dimblk2":"BLK1"}"#] {
                        let _ = host.table_operation(TableOperation::DimStyleModify {
                            name: name.clone(),
                            properties: prop.to_string(),
                        });
                    }
                } else {
                    let _ = host.table_operation(TableOperation::DimStyleModify {
                        name: name.clone(),
                        properties: r#"{"dimtsz":0.08}"#.to_string(),
                    });
                }
            }
            name
        }
        DimStyleKind::MetricoM => {
            let name = "METRICO_M".to_string();
            let dim_txt_h = (max_span_m * 0.022).clamp(0.015, 0.26);
            let props = format!(
                r#"{{"dimtxt":{dim_txt_h},"dimasz":{},"dimtsz":{},"dimdec":2,"dimdsep":46,"dimtad":1,"dimgap":{},"dimexo":{},"dimexe":{},"dimscale":1.0,"dimlfac":1.0,"dimclrd":256,"dimclre":256,"dimclrt":256}}"#,
                dim_txt_h * 0.7,
                dim_txt_h * 0.5,
                dim_txt_h * 0.35,
                dim_txt_h * 0.3,
                dim_txt_h * 0.4,
            );
            if host
                .table_operation(TableOperation::DimStyleCreate {
                    name: name.clone(),
                    copy_from: None,
                    properties: props.clone(),
                })
                .is_err()
            {
                let _ = host.table_operation(TableOperation::DimStyleModify {
                    name: name.clone(),
                    properties: props,
                });
            }
            if has_romans {
                let _ = host.table_operation(TableOperation::DimStyleModify {
                    name: name.clone(),
                    properties: r#"{"dimtxsty":"ROMANS"}"#.to_string(),
                });
            }
            name
        }
    }
}

/// Emit all solved segments, circles, dimensions, and texts of `out` into the
/// active Open CAD Studio document shifted by `(offset_x_m, offset_y_m)`, and
/// return the handles of every created entity.
pub fn emit_to_host(
    host: &mut dyn HostApi,
    out: &PipelineOutput,
    cfg: &SolveConfig,
    offset_x_m: f64,
    offset_y_m: f64,
    tag: &str,
) -> Vec<Handle> {
    let sr = &out.solve_result;
    let max_span = sr.width_m.max(sr.height_m).max(1.0);
    let dimstyle_name = ensure_prototipo_styles_and_blocks(host, cfg.dimstyle, max_span);
    let has_romans = host
        .document()
        .text_styles
        .iter()
        .any(|t| t.name.eq_ignore_ascii_case("ROMANS"));

    let dim_txt_h = match cfg.dimstyle {
        DimStyleKind::Hawke => {
            if max_span >= 2.0 { 0.14 } else { (max_span * 0.04).max(0.02) }
        }
        DimStyleKind::MetricoM => (max_span * 0.022).clamp(0.015, 0.26),
    };
    let dim_offset = match cfg.dimstyle {
        DimStyleKind::Hawke => {
            if max_span >= 2.0 { 0.35 } else { (max_span * 0.08).max(0.08) }
        }
        DimStyleKind::MetricoM => (max_span * 0.045).clamp(0.05, 0.55),
    };

    let mut ents: Vec<EntityType> = Vec::with_capacity(
        sr.solved_segments.len() + sr.solved_circles.len() + sr.solved_dimensions.len() + out.texts.len(),
    );

    if sr.solved_segments.iter().any(|s| s.layer == sheet::LAYER) {
        ensure_prototipo_layer(host, sheet::LAYER, 8, None);
    }

    // 1. Segments on semantic layers (MURI, SCALE, FINESTRE, PORTE, CARTIGLIO) — BYLAYER
    for seg in &sr.solved_segments {
        if (seg.x2_m - seg.x1_m).hypot(seg.y2_m - seg.y1_m) < 1e-5 {
            continue;
        }
        let layer = match seg.layer.as_str() {
            "MURI" | "FINESTRE" | "PORTE" | "SCALE" | sheet::LAYER => seg.layer.clone(),
            _ => "MURI".to_string(),
        };
        let mut l = Line::new();
        l.start = Vector3::new(seg.x1_m + offset_x_m, seg.y1_m + offset_y_m, 0.0);
        l.end = Vector3::new(seg.x2_m + offset_x_m, seg.y2_m + offset_y_m, 0.0);
        l.common.layer = layer;
        l.common.color = Color::ByLayer;
        l.common.line_weight = LineWeight::ByLayer;
        ents.push(EntityType::Line(l));
    }

    // 2. Circles on MURI — BYLAYER
    for cir in &sr.solved_circles {
        if cir.r_m <= 1e-5 {
            continue;
        }
        let mut c = Circle::from_coords(cir.cx_m + offset_x_m, cir.cy_m + offset_y_m, 0.0, cir.r_m);
        c.common.layer = match cir.layer.as_str() {
            "MURI" | "FINESTRE" | "PORTE" | "SCALE" => cir.layer.clone(),
            _ => "MURI".to_string(),
        };
        c.common.color = Color::ByLayer;
        c.common.line_weight = LineWeight::ByLayer;
        ents.push(EntityType::Circle(c));
    }

    // 3. CAD Linear Dimensions on QUOTE — HAWKE / METRICO_M, BYLAYER
    if cfg.include_dimensions {
        for sd in &sr.solved_dimensions {
            let p1 = Vector3::new(sd.x1_m + offset_x_m, sd.y1_m + offset_y_m, 0.0);
            let p2 = Vector3::new(sd.x2_m + offset_x_m, sd.y2_m + offset_y_m, 0.0);
            let (def_pt, rot) = if let (Some(bx), Some(by), Some(ang_deg)) =
                (sd.base_x_m, sd.base_y_m, sd.dim_angle_deg)
            {
                let span = if (45.0..=135.0).contains(&ang_deg) {
                    (sd.y2_m - sd.y1_m).abs()
                } else {
                    (sd.x2_m - sd.x1_m).abs()
                };
                if span < 1e-4 {
                    continue;
                }
                (
                    Vector3::new(bx + offset_x_m, by + offset_y_m, 0.0),
                    ang_deg.to_radians(),
                )
            } else {
                let dx = sd.x2_m - sd.x1_m;
                let dy = sd.y2_m - sd.y1_m;
                let len = dx.hypot(dy);
                if len < 1e-4 {
                    continue;
                }
                let off = if sd.on_chain_line { 0.02 } else { dim_offset };
                let nx = -dy / len;
                let ny = dx / len;
                let mx = (sd.x1_m + sd.x2_m) * 0.5 + nx * off + offset_x_m;
                let my = (sd.y1_m + sd.y2_m) * 0.5 + ny * off + offset_y_m;
                (Vector3::new(mx, my, 0.0), dy.atan2(dx))
            };

            let mut e = DimensionLinear::new(p1, p2);
            e.rotation = rot;
            e.definition_point = def_pt;
            e.base.definition_point = def_pt;
            e.base.style_name = dimstyle_name.clone();
            e.base.common.layer = "QUOTE".to_string();
            e.base.common.color = Color::ByLayer;
            e.base.common.line_weight = LineWeight::ByLayer;
            // The walls stay where they were scanned, so the number written on
            // the sheet can differ a little from the measure: show the written one.
            if let Some(d) = out.dimensions.iter().find(|d| d.id == sd.id && d.text_id.is_some() && d.is_chain_dim) {
                e.base.user_text = Some(if d.raw_text == crate::raster2dxf::chains::MEASURED {
                    "~<>".to_string()
                } else {
                    format!("{:.2}", d.value_meters)
                });
            }
            e.refresh_measurement();
            ents.push(EntityType::Dimension(Box::new(Dimension::Linear(e))));
        }
    }

    // 4. Non-dimension texts on TESTI — BYLAYER (positioned at exact bottom-left baseline!)
    //    Only skip a text when it was actually converted into an emitted CAD DimensionLinear.
    if cfg.include_texts && sr.scale_m_per_px > 0.0 {
        let emitted_dim_text_ids: std::collections::HashSet<&str> = if cfg.include_dimensions {
            out.dimensions
                .iter()
                .filter(|d| {
                    d.enabled
                        && !d.is_outlier
                        && (d.segment_id.is_some() || (d.p1.is_some() && d.p2.is_some()))
                })
                .filter_map(|d| d.text_id.as_deref())
                .collect()
        } else {
            std::collections::HashSet::new()
        };
        let sx = sr.scale_x_m_per_px;
        let sy = sr.scale_y_m_per_px;
        let img_h = out.height_px as f64;
        let max_txt_h = (max_span * 0.025).clamp(0.42, 0.85);
        for t in &out.texts {
            if !t.enabled {
                continue;
            }
            if emitted_dim_text_ids.contains(t.id.as_str()) {
                continue;
            }
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for p in &t.bbox {
                x0 = x0.min(p[0]);
                y0 = y0.min(p[1]);
                x1 = x1.max(p[0]);
                y1 = y1.max(p[1]);
            }
            let is_vert = (60.0..=120.0).contains(&t.angle_deg);
            // CAD Text insertion point is bottom-left along reading direction:
            // - horizontal (0°): (x0, y1) in y-down pixels
            // - vertical (90° CCW, bottom-to-top): (x1, y1) in y-down pixels
            let (px, py) = if is_vert { (x1, y1) } else { (x0, y1) };
            let tx = px * sx - sr.min_x_m + offset_x_m;
            let ty = (img_h - py) * sy - sr.min_y_m + offset_y_m;
            let box_h_px = if is_vert { (x1 - x0).max(1.0) } else { (y1 - y0).max(1.0) };
            let est_h = box_h_px * sr.scale_m_per_px * 0.72;
            let txt_h = if max_span >= 2.0 && est_h > 1e-4 {
                est_h.clamp(0.10, max_txt_h)
            } else {
                dim_txt_h.max(0.02)
            };
            let rot_deg: f64 = if is_vert { 90.0 } else { 0.0 };
            let mut e = Text::with_value(t.raw_text.clone(), Vector3::new(tx, ty, 0.0)).with_height(txt_h);
            e.rotation = rot_deg.to_radians();
            if has_romans {
                e.style = "ROMANS".to_string();
            }
            e.common.layer = "TESTI".to_string();
            e.common.color = Color::ByLayer;
            e.common.line_weight = LineWeight::ByLayer;
            ents.push(EntityType::Text(e));
        }
    }

    let handles = host.add_entities(ents);

    // Report summary to CAD command line
    let muri = out.layer_counts.get("MURI").copied().unwrap_or(sr.solved_segments.len());
    let scale_l = out.layer_counts.get("SCALE").copied().unwrap_or(0);
    let finestre = out.layer_counts.get("FINESTRE").copied().unwrap_or(0);
    let porte = out.layer_counts.get("PORTE").copied().unwrap_or(0);
    let q_dis = out.layer_counts.get("QUOTE_DISEGNATE").copied().unwrap_or(0);
    host.push_info(&format!(
        "{tag}dimensioni {:.2} × {:.2} m ({}) — {}. Layer: MURI {muri}, SCALE {scale_l}, FINESTRE {finestre}, PORTE {porte}, QUOTE_DISEGNATE {q_dis} separate; cerchi {}, quote CAD {} (err. medio {:.1} mm, max {:.1} mm).",
        sr.width_m,
        sr.height_m,
        sr.inferred_unit.as_str(),
        sr.scale_source,
        sr.solved_circles.len(),
        sr.solved_dimensions.len(),
        sr.mean_error_mm,
        sr.max_error_mm,
    ));
    if out.deskew_angle_deg.abs() > 0.05 {
        host.push_info(&format!("{tag}raddrizzamento scansione (deskew): {:.2}°.", out.deskew_angle_deg));
    }
    if !out.ai_summary.is_empty() {
        host.push_info(&format!("{tag}AI Refiner: {}.", out.ai_summary.join(" · ")));
    }
    for w in &out.warnings {
        host.push_info(&format!("{tag}Avviso: {w}"));
    }

    handles
}
