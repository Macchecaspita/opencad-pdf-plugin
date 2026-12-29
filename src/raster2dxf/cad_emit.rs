// SPDX-License-Identifier: GPL-3.0-only
//! Emits a solved `raster2dxf` [`PipelineOutput`] directly into Open CAD Studio
//! using `prototipo.dwg` semantic layers (`MURI`, `FINESTRE`, `PORTE`, `SCALE`,
//! `QUOTE`, `TESTI`), `BYLAYER` colours & lineweights, `ROMANS` text style,
//! `BLK1` architectural tick block, and `HAWKE` / `METRICO_M` dimension styles.

use ocs_plugin_api::host::codec;
use ocs_plugin_api::host::{CommandRequest, HostApi, LayerConfig, TableOperation, TextStyleConfig};

use codec::entities::{
    BoundaryEdge, BoundaryPath, BoundaryPathFlags, Circle, Dimension, DimensionLinear, Hatch, HatchPattern, HatchPatternLine,
    HatchPatternType, Insert, Line, PolylineEdge, Text,
};
use codec::{Color, EntityType, Handle, LineWeight, Vector2, Vector3};

use crate::raster2dxf::{angle_diff_deg, blocks, furniture, hatch, sheet, DimStyleKind, PipelineOutput, SolveConfig};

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

/// The HAWKE style, as the CAD reads it: blocks by handle, not by name.
/// One value of the wrong kind and it refuses the whole style.
fn hawke_style(block: Option<Handle>, romans: bool) -> String {
    let layer = 256; // by layer
    let mut p = serde_json::json!({
        "dimasz": 0.08, "dimexo": 0.05, "dimdli": 0.0, "dimexe": 0.0, "dimtad": 1, "dimtxt": 0.14, "dimgap": 0.05,
        "dimdec": 2, "dimdsep": 46, "dimscale": 1.0, "dimlfac": 1.0,
        "dimclrd": layer, "dimclre": layer, "dimclrt": layer,
        "dimse1": true, "dimse2": true, "dimtix": true, "dimsah": false, "dimtsz": 0.0,
    });
    if romans {
        p["dimtxsty"] = "ROMANS".into();
    }
    match block {
        Some(b) => {
            for k in ["dimblk", "dimblk1", "dimblk2"] {
                p[k] = serde_json::json!(b);
                p[format!("{k}_name")] = "BLK1".into();
            }
        }
        None => p["dimtsz"] = 0.08.into(),
    }
    p.to_string()
}

/// Where a dimension holds on to the walls: for each end the point of a wall
/// line, and whether it was found.
pub(crate) struct Hold {
    pub(crate) ends: [Vector3; 2],
    pub(crate) held: [bool; 2],
}

/// Move the ends of a level or upright dimension onto the walls it measures.
/// `faces`: the lines of the walls as they are drawn; `at`: a point of the
/// dimension line.
fn hold(p: [Vector3; 2], at: Vector3, upright: bool, faces: &[(Vector3, Vector3)]) -> Hold {
    let along = |v: Vector3| if upright { v.y } else { v.x };
    let beside = |v: Vector3| if upright { v.x } else { v.y };
    let mut out = Hold { ends: p, held: [false; 2] };
    for (k, e) in p.iter().enumerate() {
        let best = faces
            .iter()
            .filter(|(a, b)| (along(*a) - along(*b)).abs() <= 0.005 && (beside(*a) - beside(*b)).abs() >= 0.2)
            .map(|(a, b)| if (beside(*a) - beside(at)).abs() <= (beside(*b) - beside(at)).abs() { *a } else { *b })
            .map(|q| ((along(q) - along(*e)).abs(), (beside(q) - beside(at)).abs(), q))
            .filter(|(off, ..)| *off <= 0.08)
            .min_by(|a, b| (a.0 * 20.0 + a.1).total_cmp(&(b.0 * 20.0 + b.1)));
        if let Some((_, _, q)) = best {
            out.ends[k] = q;
            out.held[k] = true;
        }
    }
    // Never at the price of the measure.
    let long = |e: &[Vector3; 2]| along(e[1]) - along(e[0]);
    if (long(&out.ends) - long(&p)).abs() > (long(&p).abs() * 0.025).max(0.05) || long(&out.ends).abs() < 0.03 {
        return Hold { ends: p, held: [false; 2] };
    }
    out
}

/// Answers of the command that ties a dimension: a point of a wall, or Enter
/// to leave that end as it is.
fn answers(h: &Hold) -> [CommandRequest; 2] {
    [0, 1].map(|k| match h.held[k] {
        true => CommandRequest::Point { point: [h.ends[k].x, h.ends[k].y, h.ends[k].z] },
        false => CommandRequest::Enter,
    })
}

/// Tie the dimensions to the walls, so that they follow them. The CAD does it
/// with its own command: each point is asked in turn.
pub(crate) fn associate(host: &mut dyn HostApi, dims: &[(Handle, Hold)]) -> Result<usize, String> {
    let dims: Vec<&(Handle, Hold)> = dims.iter().filter(|(_, h)| h.held.contains(&true)).collect();
    if dims.is_empty() {
        return Ok(0);
    }
    let before = host.selection();
    let run = |host: &mut dyn HostApi, on: &[Handle], given: Vec<CommandRequest>| -> Result<(), String> {
        host.set_selection(on)?;
        host.run_command(CommandRequest::Start { name: "DIMREASSOCIATE".to_string() })?;
        given.into_iter().try_for_each(|r| host.run_command(r).map(|_| ()))
    };
    let all: Vec<Handle> = dims.iter().map(|(h, _)| *h).collect();
    let mut done = run(host, &all, dims.iter().flat_map(|(_, h)| answers(h)).collect());
    // The CAD marks the point it asks for with a blue X, and forgets it on the
    // screen when the last answer is a point. Ended by Enter it takes it away.
    if done.is_ok() && dims[dims.len() - 1].1.held[1] {
        done = run(host, &all[all.len() - 1..], vec![CommandRequest::Enter; 2]);
    }
    if done.is_err() {
        let _ = host.run_command(CommandRequest::Cancel);
    }
    let _ = host.set_selection(&before);
    done.map(|()| dims.len())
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
    match kind {
        DimStyleKind::Hawke => {
            let name = "HAWKE".to_string();
            let block = host.document().block_records.iter().find(|b| b.name.eq_ignore_ascii_case("BLK1")).map(|b| b.handle);
            let known = host.document().dim_styles.iter().find(|s| s.name.eq_ignore_ascii_case(&name)).map(|s| s.dimblk.is_null() && s.dimblk1.is_null());
            let props = hawke_style(block, has_romans);
            let done = match known {
                None => host.table_operation(TableOperation::DimStyleCreate { name: name.clone(), copy_from: None, properties: props }).map(|_| ()),
                // One left without its tick by an earlier version is put right.
                Some(true) if block.is_some() => host.table_operation(TableOperation::DimStyleModify { name: name.clone(), properties: props }).map(|_| ()),
                Some(_) => Ok(()),
            };
            if let Err(e) = done {
                host.push_info(&format!("Stile di quota HAWKE non impostato: {e}"));
            }
            name
        }
        DimStyleKind::MetricoM => {
            let name = "METRICO_M".to_string();
            let dim_txt_h = (max_span_m * 0.022).clamp(0.015, 0.26);
            let layer = 256; // by layer
            let props = serde_json::json!({
                "dimtxt": dim_txt_h, "dimasz": dim_txt_h * 0.7, "dimtsz": dim_txt_h * 0.5, "dimdec": 2, "dimdsep": 46, "dimtad": 1,
                "dimgap": dim_txt_h * 0.35, "dimexo": dim_txt_h * 0.3, "dimexe": dim_txt_h * 0.4, "dimscale": 1.0, "dimlfac": 1.0,
                "dimclrd": layer, "dimclre": layer, "dimclrt": layer,
            })
            .to_string();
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

/// The hatches as CAD entities: each has its own outline, so its lines cannot
/// leave it, and the pattern passes where it did on the sheet.
pub fn hatch_entities(out: &PipelineOutput, offset_x_m: f64, offset_y_m: f64) -> Vec<Hatch> {
    let sr = &out.solve_result;
    if sr.scale_m_per_px <= 0.0 {
        return Vec::new();
    }
    let at = |p: [f64; 2]| {
        Vector2::new(
            p[0] * sr.scale_x_m_per_px - sr.min_x_m + offset_x_m,
            (out.height_px as f64 - p[1]) * sr.scale_y_m_per_px - sr.min_y_m + offset_y_m,
        )
    };
    out.hatches
        .iter()
        .filter(|h| !h.lines.is_empty() && h.rings.first().is_some_and(|r| r.len() >= 3))
        .map(|h| {
            // The usual patterns of a CAD, when the lines are theirs.
            let crossed = h.lines.len() == 2 && angle_diff_deg(h.lines[0].angle_deg, h.lines[1].angle_deg) >= 86.0;
            let name = if h.lines.len() == 1 {
                "ANSI31"
            } else if crossed {
                "ANSI37"
            } else {
                "RETINO"
            };
            let mut pattern = HatchPattern::new(name);
            // Sheets go down, drawings go up.
            let up = |deg: f64| (180.0 - deg).rem_euclid(180.0).to_radians();
            for l in &h.lines {
                let (angle, gap) = (up(l.angle_deg), l.gap * sr.scale_m_per_px);
                pattern.add_line(HatchPatternLine {
                    angle,
                    base_point: at(l.base),
                    offset: Vector2::new(-angle.sin() * gap, angle.cos() * gap),
                    dash_lengths: Vec::new(),
                });
            }
            let mut e = Hatch::with_pattern(pattern);
            if name == "RETINO" {
                e.pattern_type = HatchPatternType::Custom;
            }
            // Both patterns start at 45 degrees, with lines 3.175 apart.
            e.pattern_angle = h.lines.iter().map(|l| up(l.angle_deg)).fold(f64::MAX, f64::min) - std::f64::consts::FRAC_PI_4;
            e.pattern_scale = h.lines[0].gap * sr.scale_m_per_px / 3.175;
            for (i, r) in h.rings.iter().enumerate() {
                let mut flags = BoundaryPathFlags::new();
                flags.set_polyline(true);
                flags.set_external(i == 0);
                let mut path = BoundaryPath::with_flags(flags);
                path.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(r.iter().map(|p| at(*p)).collect(), true)));
                e.add_path(path);
            }
            e.common.layer = hatch::LAYER.to_string();
            e.common.color = Color::ByLayer;
            e.common.line_weight = LineWeight::ByLayer;
            e
        })
        .collect()
}

/// Define the blocks of the doors and windows. A name already in the drawing
/// is left alone and the next free one is taken. `None`: not created.
fn define_blocks(host: &mut dyn HostApi, shapes: &[blocks::Shape]) -> Vec<Option<String>> {
    let has = |host: &dyn HostApi, name: &str| host.document().block_records.iter().any(|b| b.name.eq_ignore_ascii_case(name));
    shapes
        .iter()
        .map(|s| {
            let door = s.layer == "PORTE";
            let base = format!("{}_{}", if door { "PORTA" } else { "FINESTRA" }, s.wide_cm);
            let name = std::iter::once(base.clone()).chain((2..1000).map(|i| format!("{base}_{i}"))).find(|n| !has(&*host, n))?;
            let lines = s
                .lines()
                .map(|[a, b]| {
                    let mut l = Line::new();
                    l.start = Vector3::new(a[0], a[1], 0.0);
                    l.end = Vector3::new(b[0], b[1], 0.0);
                    l.common.layer = "0".to_string();
                    l.common.color = Color::ByLayer;
                    EntityType::Line(l)
                })
                .collect();
            let entities = host.add_entities(lines);
            if entities.is_empty() {
                return None;
            }
            let made = host.table_operation(TableOperation::BlockCreate {
                name: name.clone(),
                entities: entities.clone(),
                base_point: [0.0, 0.0, 0.0],
                erase_originals: true,
                description: Some(format!("{} {} cm (Raster2DXF)", if door { "Porta" } else { "Finestra" }, s.wide_cm)),
            });
            if made.is_err() || !has(&*host, &name) {
                for h in entities {
                    host.remove_entity(h);
                }
                return None;
            }
            Some(name)
        })
        .collect()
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

    if sr.solved_segments.iter().any(|s| s.layer == furniture::LAYER) {
        ensure_prototipo_layer(host, furniture::LAYER, 30, None);
    }

    // 0. Hatches first: the lines are drawn over them.
    if !out.hatches.is_empty() || sr.solved_segments.iter().any(|s| s.layer == hatch::LAYER) {
        ensure_prototipo_layer(host, hatch::LAYER, 8, None);
    }
    ents.extend(hatch_entities(out, offset_x_m, offset_y_m).into_iter().map(|h| EntityType::Hatch(Box::new(h))));

    // Doors and windows as blocks; one that cannot be made stays as lines.
    let (shapes, places, mut in_block) = blocks::collect(&sr.solved_segments);
    let names = define_blocks(host, &shapes);
    if names.iter().any(Option::is_none) {
        in_block.iter_mut().for_each(|b| *b = false);
    } else {
        for p in &places {
            let Some(Some(name)) = names.get(p.shape) else { continue };
            let mut e = Insert::new(name.clone(), Vector3::new(p.at[0] + offset_x_m, p.at[1] + offset_y_m, 0.0));
            e.rotation = p.turn_deg.to_radians();
            if p.mirrored {
                e.set_y_scale(-1.0);
            }
            e.common.layer = shapes[p.shape].layer.clone();
            e.common.color = Color::ByLayer;
            e.common.line_weight = LineWeight::ByLayer;
            ents.push(EntityType::Insert(e));
        }
    }

    let mut faces: Vec<(Vector3, Vector3)> = Vec::new();
    let mut held: Vec<(usize, Hold)> = Vec::new();
    // 1. Segments on semantic layers (MURI, SCALE, FINESTRE, PORTE, CARTIGLIO) — BYLAYER
    for (seg, in_block) in sr.solved_segments.iter().zip(&in_block) {
        if *in_block || (seg.x2_m - seg.x1_m).hypot(seg.y2_m - seg.y1_m) < 1e-5 {
            continue;
        }
        let layer = match seg.layer.as_str() {
            "MURI" | "FINESTRE" | "PORTE" | "SCALE" | furniture::LAYER | hatch::LAYER | sheet::LAYER => seg.layer.clone(),
            _ => "MURI".to_string(),
        };
        let mut l = Line::new();
        l.start = Vector3::new(seg.x1_m + offset_x_m, seg.y1_m + offset_y_m, 0.0);
        l.end = Vector3::new(seg.x2_m + offset_x_m, seg.y2_m + offset_y_m, 0.0);
        if layer == "MURI" {
            faces.push((l.start, l.end));
        }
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

            // On the walls, when it is level or upright.
            let turn = rot.to_degrees();
            let upright = angle_diff_deg(turn, 90.0) <= 1.5;
            let on = if upright || angle_diff_deg(turn, 0.0) <= 1.5 {
                hold([p1, p2], def_pt, upright, &faces)
            } else {
                Hold { ends: [p1, p2], held: [false; 2] }
            };
            let rot = match (on.held.contains(&true), upright) {
                (false, _) => rot,
                (true, true) => std::f64::consts::FRAC_PI_2,
                (true, false) => 0.0,
            };
            let mut e = DimensionLinear::new(on.ends[0], on.ends[1]);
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
                let span = if upright { on.ends[1].y - on.ends[0].y } else { on.ends[1].x - on.ends[0].x }.abs();
                let written = format!("{:.2}", d.value_meters);
                e.base.user_text = if d.raw_text == crate::raster2dxf::chains::MEASURED {
                    Some("~<>".to_string())
                } else if on.held == [true; 2] && format!("{span:.2}") == written {
                    // The measure says the same: it stays live.
                    None
                } else {
                    Some(written)
                };
            }
            e.refresh_measurement();
            held.push((ents.len(), on));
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

    let sent = ents.len();
    let handles = host.add_entities(ents);
    if handles.len() == sent {
        let dims: Vec<(Handle, Hold)> = held.into_iter().map(|(i, h)| (handles[i], h)).collect();
        match associate(host, &dims) {
            Ok(0) => {}
            Ok(n) => host.push_info(&format!("{tag}{n} quote su {} legate ai muri.", dims.len())),
            Err(e) => host.push_info(&format!("{tag}Quote non legate ai muri: {e}")),
        }
    }

    // Report summary to CAD command line
    let muri = out.layer_counts.get("MURI").copied().unwrap_or(sr.solved_segments.len());
    let scale_l = out.layer_counts.get("SCALE").copied().unwrap_or(0);
    let finestre = out.layer_counts.get("FINESTRE").copied().unwrap_or(0);
    let porte = out.layer_counts.get("PORTE").copied().unwrap_or(0);
    let q_dis = out.layer_counts.get("QUOTE_DISEGNATE").copied().unwrap_or(0);
    host.push_info(&format!(
        "{tag}dimensioni {:.2} × {:.2} m ({}) — {}. Layer: MURI {muri}, SCALE {scale_l}, FINESTRE {finestre}, PORTE {porte}, RETINI {}, QUOTE_DISEGNATE {q_dis} separate; cerchi {}, quote CAD {} (err. medio {:.1} mm, max {:.1} mm).",
        sr.width_m,
        sr.height_m,
        sr.inferred_unit.as_str(),
        sr.scale_source,
        out.hatches.len(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster2dxf::{process_bytes, PipelineOptions};

    /// The CAD puts the values over a style and reads the whole back.
    #[test]
    fn the_cad_accepts_the_hawke_style() {
        use codec::tables::DimStyle;
        for block in [None, Some(Handle::new(0x2A))] {
            let mut style = serde_json::to_value(DimStyle::new("HAWKE")).unwrap();
            let patch: serde_json::Value = serde_json::from_str(&hawke_style(block, true)).unwrap();
            for (k, v) in patch.as_object().unwrap() {
                assert!(style.get(k).is_some(), "{k}");
                style[k] = v.clone();
            }
            let style: DimStyle = serde_json::from_value(style).unwrap();
            assert!(style.dimclrd == 256 && style.dimse1 && style.dimtxsty == "ROMANS");
            match block {
                Some(b) => assert!(style.dimblk == b && style.dimblk1 == b && style.dimtsz == 0.0),
                None => assert!(style.dimtsz > 0.0),
            }
        }
    }

    #[test]
    fn dimensions_hold_on_to_the_walls_they_measure() {
        let v = |x: f64, y: f64| Vector3::new(x, y, 0.0);
        // Two faces across the measure, one along it, one far away.
        let faces = [(v(1.0, 0.0), v(1.0, 3.0)), (v(5.0, 3.0), v(5.0, 0.5)), (v(1.0, 0.0), v(5.0, 0.0)), (v(5.3, 0.0), v(5.3, 3.0))];
        let h = hold([v(1.03, -1.0), v(4.98, -1.0)], v(3.0, -1.0), false, &faces);
        assert_eq!(h.held, [true; 2]);
        assert!(h.ends[0].x == 1.0 && h.ends[0].y == 0.0 && h.ends[1].x == 5.0 && h.ends[1].y == 0.5);
        // No wall there: it stays where it was read.
        let h = hold([v(1.0, -1.0), v(3.0, -1.0)], v(2.0, -1.0), false, &faces);
        assert_eq!((h.held, h.ends[1].x), ([true, false], 3.0));
    }

    /// A room with thick walls and a pavement hatched at 45 degrees beside it.
    #[test]
    fn a_hatched_pavement_becomes_one_cad_hatch_inside_its_outline() {
        let mut img = image::GrayImage::from_pixel(900, 620, image::Luma([255]));
        let mut line = |x0: i32, y0: i32, x1: i32, y1: i32, pen: i32| {
            for x in x0..=x1 {
                for y in y0..=y1 {
                    for (a, b) in (0..pen).flat_map(|a| (0..pen).map(move |b| (a, b))) {
                        img.put_pixel((x + a) as u32, (y + b) as u32, image::Luma([0]));
                    }
                }
            }
        };
        for i in [0, 16] {
            line(300 + i, 100 + i, 800 - i, 100 + i, 5);
            line(300 + i, 500 - i, 800 - i, 500 - i, 5);
            line(300 + i, 100 + i, 300 + i, 500 - i, 5);
            line(800 - i, 100 + i, 800 - i, 500 - i, 5);
        }
        line(120, 100, 300, 100, 1);
        line(120, 500, 300, 500, 1);
        line(120, 100, 120, 500, 1);
        for x in 121..300 {
            for y in 101..500 {
                if (x + y) % 28 == 0 {
                    line(x, y, x, y, 1);
                }
            }
        }
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let out = process_bytes(&png, "retino.png", 0, &PipelineOptions::default(), None).unwrap();
        let found = hatch_entities(&out, 10.0, 20.0);
        assert_eq!(found.len(), 1, "{:?}", out.ai_summary);
        let (h, sr) = (&found[0], &out.solve_result);
        assert_eq!((h.paths.len(), h.pattern.name.as_str(), h.common.layer.as_str()), (1, "ANSI31", "RETINI"));
        // Drawn from bottom left to top right.
        assert!((h.pattern.lines[0].angle.to_degrees() - 45.0).abs() < 1.0);
        // Small sheets are enlarged: metres per pixel as it was drawn.
        let m = sr.scale_m_per_px * out.width_px as f64 / 900.0;
        let gap = h.pattern.lines[0].offset.x.hypot(h.pattern.lines[0].offset.y);
        assert!((gap / m / (28.0 / 2f64.sqrt()) - 1.0).abs() < 0.02, "{gap} {m}");
        let want = 180.0 * 400.0 * m * m;
        assert!((h.area().unwrap() / want - 1.0).abs() < 0.05, "{} {want}", h.area().unwrap());
        assert!(!sr.solved_segments.iter().any(|s| {
            let a = (s.y2_m - s.y1_m).atan2(s.x2_m - s.x1_m).to_degrees();
            angle_diff_deg(a, 45.0) < 10.0 && s.length_m > 10.0 * m
        }));
    }
}
