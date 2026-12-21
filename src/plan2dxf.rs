// SPDX-License-Identifier: GPL-3.0-only
//! The Plan2DXF tab: a thin link between the host and the engine
//! (`plan2dxf-core`, in the opencad-plan2dxf repository). The engine does
//! the work; this file only picks the file, sets the scale and puts the
//! result in the drawing.
//!
//! If Open CAD Studio changes or goes away, only this file is affected: the
//! engine, its command line and its web page carry on.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ocs_plugin_api::host::codec;
use ocs_plugin_api::dialog::{DialogControl, DialogDef, DialogResponse, DialogValue};
use ocs_plugin_api::host::{CommandStep, HostApi, InteractiveCommand, LayerConfig, TableOperation};
use ocs_plugin_api::ribbon::{CadModule, IconKind, ModuleEvent, RibbonGroup, RibbonItem, ToolDef};

use codec::entities::{BoundaryEdge, BoundaryPath, BoundaryPathFlags, Dimension, DimensionLinear, Hatch, Line, PolylineEdge, Text};
use codec::{Color, EntityType, LineWeight, Vector2, Vector3};
use plan2dxf_core::model::{lineweight, BLACK};
use plan2dxf_core::{convert, Layer, Options, Rgb};

/// Scale of the drawings to import (100 = 1:100); `None`: found from the
/// dimension values. The result is in real millimetres.
static SCALE: Mutex<Option<f64>> = Mutex::new(None);

/// A PDF of several sheets waiting for the answer of the window: its path
/// and the sheet chosen (`None`: all of them).
static PENDING: Mutex<Option<(String, Option<usize>)>> = Mutex::new(None);

/// The model that reads the words of scans (CC BY-SA 4.0, see
/// models/LICENSE.md). Built in: the Plugin Manager installs only the library
/// and plugin.toml.
static MODEL: &[u8] = include_bytes!("../models/text-recognition.onnx");

/// What was learnt from the drawings corrected by the user, in the folder of
/// Open CAD Studio's settings: the plugin's own folder goes away when it is
/// uninstalled.
fn profile_path() -> Option<PathBuf> {
    Some(crate::i18n::config_dir()?.join("plan2dxf-profilo.txt"))
}

/// Takes over what the separate Plan2DXF plugin learnt, once: a file already
/// there, even emptied by P2D_DIMENTICA, stays as it is.
fn take_over(old: &Path, new: &Path) -> bool {
    !new.exists() && old.is_file() && std::fs::copy(old, new).is_ok()
}

/// At start-up, before the user uninstalls the separate plugin.
pub fn adopt_old_profile() {
    if let (Some(dir), Some(new)) = (crate::i18n::config_dir(), profile_path()) {
        take_over(&dir.join("plugins").join("opencad.plan2dxf").join("profilo.txt"), &new);
    }
}

fn read_profile(path: &Path) -> Option<plan2dxf_core::learn::Profile> {
    let text = std::fs::read_to_string(path).ok()?;
    (!text.trim().is_empty()).then(|| plan2dxf_core::learn::Profile::from_text(&text))
}

fn profile() -> Option<plan2dxf_core::learn::Profile> {
    read_profile(&profile_path()?)
}

/// Runs a `P2D_` command; `false`: not one of these.
pub fn handle(host: &mut dyn HostApi, cmd: &str) -> bool {
    let (name, rest) = cmd.split_once(' ').unwrap_or((cmd, ""));
    match name.to_ascii_uppercase().as_str() {
        "P2D_IMPORTA" => import(host, rest.trim().trim_matches('"'), false),
        "P2D_IMPARA" => import(host, rest.trim().trim_matches('"'), true),
        "P2D_DIMENTICA" => forget(host),
        "P2D_IMPARA_SCELTA" => {
            if let Some((path, page)) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take() {
                learn_pages(host, &path, page);
            }
        }
        "P2D_SCALA" => set_scale(host, rest.trim()),
        "P2D_IMPORTA_SCELTA" => {
            if let Some((path, page)) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take() {
                import_pages(host, &path, page);
            }
        }
        _ => return false,
    }
    true
}

fn scale() -> Option<f64> {
    *SCALE.lock().unwrap_or_else(|e| e.into_inner())
}

fn describe(s: Option<f64>) -> String {
    match s {
        Some(s) => format!("1:{s}"),
        None => "ricavata dalle quote".into(),
    }
}

fn set_scale(host: &mut dyn HostApi, arg: &str) {
    let arg = arg.trim_start_matches("1:");
    let new = if arg.eq_ignore_ascii_case("auto") {
        Some(None)
    } else {
        arg.replace(',', ".").parse::<f64>().ok().filter(|s| *s > 0.0).map(Some)
    };
    match new {
        Some(s) => {
            *SCALE.lock().unwrap_or_else(|e| e.into_inner()) = s;
            host.push_info(&format!("P2D_SCALA: i prossimi disegni saranno importati con scala {}.", describe(s)));
        }
        None => host.push_info(&format!(
            "P2D_SCALA: scala attuale {}. Scrivi per esempio «P2D_SCALA 50» per 1:50, oppure «P2D_SCALA AUTO» per ricavarla dalle quote.",
            describe(scale())
        )),
    }
}

fn ensure_layer(host: &mut dyn HostApi, layer: Layer, name: &str) {
    if host.document().layers.get(name).is_some() {
        return;
    }
    let config = || LayerConfig { name: name.to_string(), color: Some(codec::types::Color::from_index(layer.aci())), ..Default::default() };
    if host.add_layer(config()).is_none() {
        let _ = host.table_operation(TableOperation::LayerCreate { config: config() });
    }
}

/// The reader of the words of scans, loaded once.
fn reader() -> Option<std::sync::Arc<plan2dxf_core::ocr::Reader>> {
    static READER: std::sync::OnceLock<Option<std::sync::Arc<plan2dxf_core::ocr::Reader>>> = std::sync::OnceLock::new();
    READER.get_or_init(|| plan2dxf_core::ocr::Reader::new(MODEL.to_vec()).ok().map(std::sync::Arc::new)).clone()
}

/// Black as colour 7 (black on white, white on black), else the exact colour.
fn colour(c: Rgb) -> Color {
    if c == BLACK { Color::from_index(7) } else { Color::Rgb { r: c[0], g: c[1], b: c[2] } }
}

fn import(host: &mut dyn HostApi, path: &str, learn: bool) {
    if path.is_empty() {
        host.push_error(if learn { "P2D_IMPARA: nessun file scelto." } else { "P2D_IMPORTA: nessun file scelto." });
        return;
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            host.push_error(&format!("P2D_IMPORTA: {path}: {e}"));
            return;
        }
    };
    let pages = plan2dxf_core::pdf::page_count(&bytes).unwrap_or(0);
    if pages > 1 {
        // Which sheet: asked in a window, answered in P2D_IMPORTA_SCELTA.
        host.start_interactive(Box::new(SheetAsk { path: path.to_string(), pages, learn }));
        return;
    }
    if learn {
        learn_pages(host, path, Some(1));
    } else {
        import_pages(host, path, Some(1));
    }
}

/// Learns from the drawing open (corrected by the user) and sheet `page` of
/// the file it was made from (or all its sheets).
fn learn_pages(host: &mut dyn HostApi, path: &str, page: Option<usize>) {
    use codec::entities::EntityType as E;
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            host.push_error(&format!("P2D_IMPARA: {path}: {e}"));
            return;
        }
    };
    // The user's lines, with their layers.
    let mut theirs: Vec<([f64; 2], [f64; 2], String)> = Vec::new();
    for e in host.document().entities() {
        match e {
            E::Line(l) => theirs.push(([l.start.x, l.start.y], [l.end.x, l.end.y], l.common.layer.clone())),
            E::LwPolyline(p) => {
                let v: Vec<[f64; 2]> = p.vertices.iter().map(|q| [q.location.x, q.location.y]).collect();
                for w in v.windows(2) {
                    theirs.push((w[0], w[1], p.common.layer.clone()));
                }
            }
            _ => {}
        }
    }
    if theirs.len() < 20 {
        host.push_error("P2D_IMPARA: apri prima il disegno che hai corretto (o ridisegnato) a partire da questo file, poi lancia il comando.");
        return;
    }
    let pages: Vec<usize> = match page {
        Some(p) => vec![p],
        None => (1..=plan2dxf_core::pdf::page_count(&bytes).unwrap_or(1).max(1)).collect(),
    };
    let mut p = profile().unwrap_or_default();
    let before = p.examples.len();
    let style = user_dim_style(host);
    if let Some(st) = &style {
        host.push_info(&format!("P2D_IMPARA: stile delle quote del disegno: {}.", st.name));
    }
    host.push_info(&format!("P2D_IMPARA: leggo {} e lo confronto con il disegno aperto ({} linee)…", if pages.len() > 1 { format!("{} fogli", pages.len()) } else { format!("il foglio {}", pages[0]) }, theirs.len()));
    for &pg in &pages {
        let d = match convert(&bytes, &Options { page: pg, scale: scale(), reader: reader(), metres: true, ..Options::default() }) {
            Ok(d) => d,
            Err(e) => {
                host.push_error(&format!("P2D_IMPARA: foglio {pg}: {e}."));
                continue;
            }
        };
        if !d.report.in_metres {
            host.push_error(&format!("P2D_IMPARA: foglio {pg}: la scala non si ricava dalle quote; indicala con P2D_SCALA e riprova."));
            continue;
        }
        // The user's drawing in metres or in millimetres: the one whose walls
        // are as long as ours.
        let size = |v: &mut dyn Iterator<Item = f64>| {
            let mut v: Vec<f64> = v.collect();
            v.sort_by(f64::total_cmp);
            v.get(v.len() * 9 / 10).copied().unwrap_or(0.0)
        };
        let ours_len = size(&mut d.lines.iter().map(|l| ((l.b[0] - l.a[0]).powi(2) + (l.b[1] - l.a[1]).powi(2)).sqrt()));
        let their_len = size(&mut theirs.iter().map(|t| ((t.1[0] - t.0[0]).powi(2) + (t.1[1] - t.0[1]).powi(2)).sqrt()));
        let in_mm = ours_len > 0.0 && their_len / ours_len > 30.0;
        let mut these = theirs.clone();
        if in_mm {
            for t in &mut these {
                t.0 = [t.0[0] / 1000.0, t.0[1] / 1000.0];
                t.1 = [t.1[0] / 1000.0, t.1[1] / 1000.0];
            }
        }
        let lesson = plan2dxf_core::learn::learn(&mut p, &d, &these, d.report.scale * 0.001, !in_mm);
        if lesson.plans == 0 {
            host.push_error(&format!("P2D_IMPARA: foglio {pg}: non trovo le piante di questo foglio nel disegno aperto."));
            continue;
        }
        host.push_info(&format!(
            "P2D_IMPARA: foglio {pg}: {} piante ritrovate nel tuo disegno; {} linee confrontate, {} che tu metti su un altro layer, {} che tu hai tolto.",
            lesson.plans, lesson.labelled, lesson.changed, lesson.dropped
        ));
    }
    let style_new = style.is_some() && p.dim_style != style;
    if style.is_some() {
        p.dim_style = style;
    }
    if p.examples.len() == before && !style_new {
        host.push_error("P2D_IMPARA: finito, ma non ho imparato niente: nessuna pianta del file ritrovata nel disegno aperto.");
        return;
    }
    match profile_path().map(|f| (std::fs::write(&f, p.to_text()), f)) {
        Some((Ok(()), f)) => {
            let names: Vec<String> = p.names.iter().map(|(l, n)| format!("{} → {n}", l.name())).collect();
            let t: Vec<String> = p.thicknesses.iter().map(|t| format!("{}", t / 10.0)).collect();
            host.push_info(&format!(
                "P2D_IMPARA: FINITO. Imparato da {} disegni ({} esempi). Layer: {}. Spessori dei muri: {} cm. Salvato in {}. Le prossime importazioni lo useranno.",
                p.sheets,
                p.examples.len(),
                names.join(", "),
                t.join(", "),
                f.display()
            ));
        }
        Some((Err(e), f)) => host.push_error(&format!("P2D_IMPARA: non riesco a salvare {}: {e}", f.display())),
        None => host.push_error("P2D_IMPARA: cartella di Open CAD Studio non trovata."),
    }
}

/// Forgets what was learnt. The file is emptied, not removed: with none, what
/// the separate plugin learnt would be taken over again.
fn forget(host: &mut dyn HostApi) {
    match profile_path() {
        Some(f) if read_profile(&f).is_some() => match std::fs::write(&f, "") {
            Ok(()) => host.push_info("P2D_DIMENTICA: dimenticato quanto imparato; le prossime importazioni usano le regole di base."),
            Err(e) => host.push_error(&format!("P2D_DIMENTICA: {}: {e}", f.display())),
        },
        _ => host.push_info("P2D_DIMENTICA: non c'è niente di imparato."),
    }
}

/// The window asking which sheet of a PDF to import, or all of them.
struct SheetAsk {
    path: String,
    pages: usize,
    /// For P2D_IMPARA (else P2D_IMPORTA).
    learn: bool,
}

impl InteractiveCommand for SheetAsk {
    fn prompt(&self) -> String {
        if self.learn { "Plan2DXF: scegli il foglio da cui imparare".into() } else { "Plan2DXF: scegli il foglio da importare".into() }
    }

    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }

    fn modal_dialog(&self) -> Option<DialogDef> {
        let name = std::path::Path::new(&self.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut options = vec!["Tutti i fogli, uno accanto all'altro".to_string()];
        options.extend((1..=self.pages).map(|p| format!("Foglio {p}")));
        Some(
            DialogDef::new("Plan2DXF — quale foglio?")
                .with_control(DialogControl::InfoText {
                    text: if self.learn {
                        format!("Il PDF «{name}» ha {} fogli. Scegli quello che hai ridisegnato nel disegno aperto, oppure tutti.", self.pages)
                    } else {
                        format!("Il PDF «{name}» ha {} fogli. Scegli quale vettorializzare, oppure tutti.", self.pages)
                    },
                    align_h: None,
                })
                .with_control(DialogControl::Choice { id: "sheet".into(), label: "Foglio".into(), options, default_index: 1 })
                .submit_label(if self.learn { "Impara" } else { "Importa" })
                .cancel_label("Annulla")
                .width(460.0),
        )
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        let DialogResponse::Submitted(m) = response else { return CommandStep::Cancel };
        let index = match m.get("sheet") {
            Some(DialogValue::Choice { index, .. }) => *index,
            _ => 1,
        };
        *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some((self.path.clone(), (index > 0).then_some(index)));
        CommandStep::Dispatch(if self.learn { "P2D_IMPARA_SCELTA" } else { "P2D_IMPORTA_SCELTA" }.into())
    }
}

/// Imports sheet `page` of the file, or all its sheets side by side.
fn import_pages(host: &mut dyn HostApi, path: &str, page: Option<usize>) {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            host.push_error(&format!("P2D_IMPORTA: {path}: {e}"));
            return;
        }
    };
    let pages: Vec<usize> = match page {
        Some(p) => vec![p],
        None => (1..=plan2dxf_core::pdf::page_count(&bytes).unwrap_or(1).max(1)).collect(),
    };
    let scale = scale();
    let learnt = profile().map(std::sync::Arc::new);
    let metres = learnt.as_ref().and_then(|p| p.metres).unwrap_or(true);
    host.begin_undo_group("Plan2DXF");
    // Each sheet to the right of the one before, a tenth of its width apart.
    let mut next_x: Option<f64> = None;
    for &p in &pages {
        let mut d = match convert(&bytes, &Options { page: p, scale, reader: reader(), metres, profile: learnt.clone(), ..Options::default() }) {
            Ok(d) => d,
            Err(e) => {
                host.push_error(&format!("P2D_IMPORTA: foglio {p}: {e}."));
                continue;
            }
        };
        let (x0, x1) = extent_x(&d);
        let dx = next_x.map_or(0.0, |n| n - x0);
        shift(&mut d, dx);
        next_x = Some(x1 + dx + (x1 - x0) * 0.1);
        for l in Layer::ALL {
            ensure_layer(host, l, &d.layer_name(l));
        }
        let tag = if pages.len() > 1 { format!("P2D_IMPORTA: foglio {p}: ") } else { "P2D_IMPORTA: ".to_string() };
        add_drawing(host, &d, &tag);
    }
    host.end_undo_group();
    host.set_dirty();
}

/// From the left to the right of everything drawn.
fn extent_x(d: &plan2dxf_core::Drawing) -> (f64, f64) {
    let xs = d
        .lines
        .iter()
        .flat_map(|l| [l.a[0], l.b[0]])
        .chain(d.hatches.iter().flat_map(|h| h.rings.iter().flatten().map(|p| p[0])))
        .chain(d.texts.iter().map(|t| t.at[0]));
    let (lo, hi) = xs.fold((f64::MAX, f64::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)));
    if lo > hi { (0.0, 0.0) } else { (lo, hi) }
}

fn shift(d: &mut plan2dxf_core::Drawing, dx: f64) {
    if dx == 0.0 {
        return;
    }
    for l in &mut d.lines {
        l.a[0] += dx;
        l.b[0] += dx;
    }
    for h in &mut d.hatches {
        for p in h.rings.iter_mut().flatten() {
            p[0] += dx;
        }
    }
    for t in &mut d.texts {
        t.at[0] += dx;
    }
    for m in &mut d.dimensions {
        m.a[0] += dx;
        m.b[0] += dx;
    }
}

/// The dimension style of the drawings at scale `scale`: oblique ticks,
/// text above the line, values in metres with the comma, as high as 2.5 mm
/// on the paper. Returns its name.
/// The style most of the user's dimensions use, with its settings.
fn user_dim_style(host: &mut dyn HostApi) -> Option<plan2dxf_core::learn::DimStyle> {
    use codec::entities::EntityType as E;
    let doc = host.document();
    let mut used: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for e in doc.entities() {
        if let E::Dimension(d) = e {
            *used.entry(d.base().style_name.clone()).or_default() += 1;
        }
    }
    let name = used.into_iter().max_by_key(|x| x.1)?.0;
    let st = doc.dim_styles.iter().find(|s| s.name == name)?;
    let block = |h: codec::Handle| doc.block_records.iter().find(|b| b.handle == h && h.value() != 0).map(|b| b.name.clone());
    let base = format!(
        r#"{{"dimtxt":{},"dimasz":{},"dimtsz":{},"dimexo":{},"dimexe":{},"dimgap":{},"dimdle":{},"dimtad":{},"dimdec":{},"dimdsep":{},"dimscale":{},"dimlfac":{},"dimclrd":{},"dimclre":{},"dimclrt":{}}}"#,
        st.dimtxt, st.dimasz, st.dimtsz, st.dimexo, st.dimexe, st.dimgap, st.dimdle, st.dimtad, st.dimdec, st.dimdsep, st.dimscale, st.dimlfac, st.dimclrd, st.dimclre, st.dimclrt
    );
    let mut extra = format!(r#"{{"dimse1":{},"dimse2":{},"dimtix":{},"dimtxsty":"{}""#, st.dimse1, st.dimse2, st.dimtix, st.dimtxsty);
    for (k, h) in [("dimblk", st.dimblk), ("dimblk1", st.dimblk1), ("dimblk2", st.dimblk2)] {
        if let Some(b) = block(h) {
            extra.push_str(&format!(r#","{k}":"{b}""#));
        }
    }
    extra.push('}');
    Some(plan2dxf_core::learn::DimStyle { name, base, extra })
}

/// The dimension style for the drawing: the user's (learnt), made if the
/// drawing has not got it; else one of ours for the scale.
fn dim_style(host: &mut dyn HostApi, scale: f64, metres: bool) -> String {
    if let Some(st) = profile().and_then(|p| p.dim_style) {
        let has = host.document().dim_styles.iter().any(|s| s.name == st.name);
        if !has {
            // Learnt in a drawing in metres: in millimetres the same at 1000.
            let base = if metres { st.base.clone() } else { st.base.replace(r#""dimscale":1,"#, r#""dimscale":1000,"#).replace(r#""dimlfac":1,"#, r#""dimlfac":0.001,"#) };
            if host.table_operation(TableOperation::DimStyleCreate { name: st.name.clone(), copy_from: None, properties: base }).is_ok() {
                // What the CAD may not take, one by one.
                let extra = st.extra.trim_matches(|c| c == '{' || c == '}');
                for kv in extra.split(',').filter(|kv| !kv.is_empty()) {
                    // A text style or a block this drawing has not got: left out.
                    let named = kv.split(':').nth(1).unwrap_or("").trim_matches('"').to_string();
                    let doc = host.document();
                    if kv.starts_with("\"dimtxsty\"") && !doc.text_styles.iter().any(|t| t.name == named) {
                        continue;
                    }
                    if kv.starts_with("\"dimblk") && !doc.block_records.iter().any(|b| b.name == named) {
                        continue;
                    }
                    let _ = host.table_operation(TableOperation::DimStyleModify { name: st.name.clone(), properties: format!("{{{kv}}}") });
                }
                // Without its arrow block in this drawing: ticks.
                let blocks = st.extra.contains("dimblk");
                if blocks {
                    let has_block = st.extra.split('"').any(|w| host.document().block_records.iter().any(|b| b.name == w && !w.is_empty() && w != "dimblk"));
                    if !has_block {
                        let size = st.base.split("\"dimasz\":").nth(1).and_then(|r| r.split(',').next()).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.08);
                        let _ = host.table_operation(TableOperation::DimStyleModify { name: st.name.clone(), properties: format!(r#"{{"dimtsz":{size}}}"#) });
                    }
                }
            }
        }
        return st.name;
    }
    let _ = scale;
    our_dim_style(host, scale, metres)
}

fn our_dim_style(host: &mut dyn HostApi, scale: f64, metres: bool) -> String {
    let name = format!("PLAN2DXF_1-{}", scale.round());
    let f = scale * if metres { 0.001 } else { 1.0 };
    let h = 2.5 * f;
    let props = format!(
        r#"{{"dimtxt":{h},"dimtsz":{},"dimasz":{},"dimexo":{},"dimexe":{},"dimgap":{},"dimtad":1,"dimdec":2,"dimdsep":44,"dimzin":0,"dimscale":1.0,"dimlfac":{}}}"#,
        h * 0.5,
        h * 0.5,
        h * 0.4,
        h * 0.5,
        h * 0.3,
        if metres { 1.0 } else { 0.001 }
    );
    if host.table_operation(TableOperation::DimStyleCreate { name: name.clone(), copy_from: None, properties: props.clone() }).is_err() {
        let _ = host.table_operation(TableOperation::DimStyleModify { name: name.clone(), properties: props });
    }
    name
}

fn add_drawing(host: &mut dyn HostApi, d: &plan2dxf_core::Drawing, tag: &str) {
    let mut ents: Vec<EntityType> = Vec::with_capacity(d.hatches.len() + d.lines.len() + d.texts.len());
    // At real size the dimensions become dimensions of the CAD: their lines,
    // ticks and values drawn from the scan are left out.
    let real = d.report.scale_found || d.report.unit.is_some();
    // All the dimensions read become dimensions of the CAD, measuring the
    // drawing: one that does not say what is written goes on the layer to
    // check, with the value written beside the measure. The lines, ticks and
    // values of the scan are left out: these take their place.
    let dims: &[plan2dxf_core::Dimension] = if real && d.report.scale > 0.0 { &d.dimensions } else { &[] };
    let on_dim = |l: &plan2dxf_core::Line| l.layer == Layer::Dimensions && !dims.is_empty();
    if !dims.is_empty() {
        let style = dim_style(host, d.report.scale, d.report.in_metres);
        for m in dims {
            let a = Vector3::new(m.a[0], m.a[1], 0.0);
            let b = Vector3::new(m.b[0], m.b[1], 0.0);
            let mut e = DimensionLinear::new(a, b);
            e.rotation = (m.b[1] - m.a[1]).atan2(m.b[0] - m.a[0]);
            e.definition_point = b;
            e.base.definition_point = b;
            e.base.style_name = style.clone();
            let check = d.texts.get(m.label).is_some_and(|t| t.layer == Layer::Check);
            e.base.common.layer = d.layer_name(if check { Layer::Check } else { Layer::Dimensions });
            if check {
                let written = d.texts.get(m.label).map_or(String::new(), |t| t.value.clone());
                e.base.set_text_override(Some(format!("<> (scritto {written})")));
            }
            e.refresh_measurement();
            ents.push(EntityType::Dimension(Box::new(Dimension::Linear(e))));
        }
    }
    let labels: Vec<usize> = dims.iter().map(|m| m.label).collect();
    // Fills first: the lines are drawn over them.
    for h in &d.hatches {
        let mut e = Hatch::solid();
        for (i, r) in h.rings.iter().filter(|r| r.len() >= 3).enumerate() {
            let mut flags = BoundaryPathFlags::new();
            flags.set_polyline(true);
            flags.set_external(i == 0);
            let mut path = BoundaryPath::with_flags(flags);
            path.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(r.iter().map(|p| Vector2::new(p[0], p[1])).collect(), true)));
            e.add_path(path);
        }
        if !e.has_paths() {
            continue;
        }
        e.common.layer = d.layer_name(h.layer);
        e.common.color = colour(h.color);
        ents.push(EntityType::Hatch(Box::new(e)));
    }
    for l in d.lines.iter().filter(|l| !on_dim(l)) {
        let mut e = Line::new();
        e.start = Vector3::new(l.a[0], l.a[1], 0.0);
        e.end = Vector3::new(l.b[0], l.b[1], 0.0);
        e.common.layer = d.layer_name(l.layer);
        e.common.color = colour(l.color);
        e.common.line_weight = LineWeight::Value(lineweight(l.width));
        ents.push(EntityType::Line(e));
    }
    // The values become the dimensions' own (those to check stay).
    for (i, t) in d.texts.iter().enumerate() {
        if t.layer == Layer::Dimensions && labels.contains(&i) {
            continue;
        }
        let mut e = Text::with_value(t.value.clone(), Vector3::new(t.at[0], t.at[1], 0.0)).with_height(t.height);
        e.rotation = t.angle.to_radians();
        e.common.layer = d.layer_name(t.layer);
        ents.push(EntityType::Text(e));
    }
    host.add_entities(ents);
    host.push_info(&format!(
        "{tag}unità {}. Linee: {} su MURI, {} su {}, {} su {}, {} su QUOTE, {} su RETINI, {} su ALTRO; campiture {} su RETINI; testi {}, quote lette {}.",
        if d.report.in_metres { "metri" } else { "millimetri" },
        d.count(Layer::Walls),
        d.count(Layer::ThinWalls),
        Layer::ThinWalls.name(),
        d.count(Layer::Stairs),
        Layer::Stairs.name(),
        d.count(Layer::Dimensions),
        d.count(Layer::Hatches),
        d.count(Layer::Other),
        d.hatch_count(Layer::Hatches),
        d.texts.len(),
        d.dimensions.len()
    ));
    for n in &d.notes {
        host.push_info(&format!("{tag}{n}"));
    }
    for c in d.report.conflict_lines() {
        host.push_info(&format!("{tag}{c}"));
    }
}

// ── Ribbon ──────────────────────────────────────────────────────────────────

pub struct Plan2DxfModule;

impl CadModule for Plan2DxfModule {
    fn id(&self) -> &'static str {
        "plan2dxf"
    }

    fn title(&self) -> &'static str {
        "Plan2DXF"
    }

    fn ribbon_groups(&self) -> &[RibbonGroup] {
        static GROUPS: std::sync::OnceLock<Vec<RibbonGroup>> = std::sync::OnceLock::new();
        GROUPS.get_or_init(|| {
            vec![RibbonGroup {
                title: "Importa",
                tools: vec![
                    RibbonItem::LargeTool(ToolDef {
                        id: "P2D_IMPORTA",
                        label: "Importa disegno",
                        icon: IconKind::Svg(include_bytes!("../icons/p2d_import.svg")),
                        event: ModuleEvent::PluginFileDialog {
                            command: "P2D_IMPORTA".to_string(),
                            title: "Scegli il disegno da importare".to_string(),
                            filter_name: "Disegni".to_string(),
                            extensions: ["pdf", "png", "jpg", "jpeg", "tif", "tiff"].iter().map(|e| e.to_string()).collect(),
                        },
                    }),
                    RibbonItem::LargeTool(ToolDef {
                        id: "P2D_IMPARA",
                        label: "Impara",
                        icon: IconKind::Svg(include_bytes!("../icons/p2d_learn.svg")),
                        event: ModuleEvent::PluginFileDialog {
                            command: "P2D_IMPARA".to_string(),
                            title: "Scegli il file da cui hai ridisegnato il disegno aperto".to_string(),
                            filter_name: "Disegni".to_string(),
                            extensions: ["pdf", "png", "jpg", "jpeg", "tif", "tiff"].iter().map(|e| e.to_string()).collect(),
                        },
                    }),
                    RibbonItem::LargeTool(ToolDef {
                        id: "P2D_DIMENTICA",
                        label: "Dimentica",
                        icon: IconKind::Svg(include_bytes!("../icons/p2d_forget.svg")),
                        event: ModuleEvent::Command("P2D_DIMENTICA".to_string()),
                    }),
                    RibbonItem::LargeTool(ToolDef {
                        id: "P2D_SCALA",
                        label: "Scala",
                        icon: IconKind::Svg(include_bytes!("../icons/p2d_scale.svg")),
                        event: ModuleEvent::Command("P2D_SCALA".to_string()),
                    }),
                ],
            }]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_model_loads() {
        assert!(reader().is_some());
    }

    #[test]
    fn old_profile_is_taken_over_once() {
        let dir = std::env::temp_dir().join(format!("p2d-profile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (old, new) = (dir.join("old.txt"), dir.join("new.txt"));
        assert!(!take_over(&old, &new));
        std::fs::write(&old, plan2dxf_core::learn::Profile::default().to_text()).unwrap();
        assert!(take_over(&old, &new));
        assert_eq!(std::fs::read(&old).unwrap(), std::fs::read(&new).unwrap());
        // Forgotten: emptied, and not taken over again.
        std::fs::write(&new, "").unwrap();
        assert!(!take_over(&old, &new));
        assert!(read_profile(&new).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_button_runs_a_p2d_command() {
        for group in Plan2DxfModule.ribbon_groups() {
            for tool in &group.tools {
                let RibbonItem::LargeTool(t) = tool else { panic!("unexpected item") };
                let command = match &t.event {
                    ModuleEvent::Command(c) => c,
                    ModuleEvent::PluginFileDialog { command, .. } => command,
                    _ => panic!("unexpected event"),
                };
                assert!(command.starts_with("P2D_"), "{command}");
            }
        }
    }
}
