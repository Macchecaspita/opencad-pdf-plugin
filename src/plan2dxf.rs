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
use ocs_plugin_api::host::{CommandStep, HostApi, InteractiveCommand, LayerConfig, PreviewWire, TableOperation};
use ocs_plugin_api::ribbon::{CadModule, IconKind, ModuleEvent, RibbonGroup, RibbonItem, ToolDef};

use codec::entities::{BoundaryEdge, BoundaryPath, BoundaryPathFlags, Dimension, DimensionLinear, Hatch, Line, PolylineEdge, Text};
use codec::types::Transform;
use codec::{Color, EntityType, Handle, LineWeight, Vector2, Vector3};
use plan2dxf_core::model::{lineweight, BLACK};
use plan2dxf_core::{convert, Layer, Options, Rgb};

use crate::raster2dxf::{self, DimStyleKind, PipelineOptions, SolveConfig, UnitMode, VectorMode};

/// Pending Raster2DXF Metrico job waiting for the options dialog submission.
struct PendingR2d {
    path: String,
    page: Option<usize>, // None = all pages, Some(1..=N) = 1-based page
    opts: PipelineOptions,
}

static PENDING_R2D: Mutex<Option<PendingR2d>> = Mutex::new(None);
static PENDING_FILLET: Mutex<Option<(Handle, Handle)>> = Mutex::new(None);
static PENDING_AUTOFILLET: Mutex<Option<(f64, bool)>> = Mutex::new(None);
static PENDING_CALIBRA_PTS: Mutex<Option<CalibraJob>> = Mutex::new(None);
static PENDING_CALIBRA_APPLY: Mutex<Option<(CalibraJob, f64)>> = Mutex::new(None);
/// Tab and entities of the last Raster2DXF import.
static LAST_R2D_HANDLES: Mutex<Option<(usize, Vec<Handle>)>> = Mutex::new(None);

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
        "P2D_R2D" => r2d_start(host, rest.trim().trim_matches('"')),
        "P2D_R2D_RUN" => {
            if let Some(job) = PENDING_R2D.lock().unwrap_or_else(|e| e.into_inner()).take() {
                r2d_execute(host, job);
            }
        }
        "P2D_FILLET" => fillet_start(host),
        "P2D_FILLET_APPLY" => {
            if let Some((h1, h2)) = PENDING_FILLET.lock().unwrap_or_else(|e| e.into_inner()).take() {
                fillet_apply(host, h1, h2);
            }
        }
        "P2D_AUTOFILLET" => autofillet_start(host),
        "P2D_AUTOFILLET_APPLY" => {
            if let Some((tol, all_lines)) = PENDING_AUTOFILLET.lock().unwrap_or_else(|e| e.into_inner()).take() {
                autofillet_apply(host, tol, all_lines);
            }
        }
        "P2D_CALIBRA" => calibra_start(host),
        "P2D_CALIBRA_DIALOG" => {
            if let Some(job) = PENDING_CALIBRA_PTS.lock().unwrap_or_else(|e| e.into_inner()).take() {
                host.start_interactive(Box::new(CalibraDistanceDialog { job }));
            }
        }
        "P2D_CALIBRA_APPLY" => {
            if let Some((job, real_m)) = PENDING_CALIBRA_APPLY.lock().unwrap_or_else(|e| e.into_inner()).take() {
                calibra_apply(host, job, real_m);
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

// ── Raster2DXF Metrico (native Rust integration) ────────────────────────────

const R2D_CYAN: [f32; 4] = [0.30, 0.78, 0.96, 1.0];
const R2D_GREEN: [f32; 4] = [0.30, 0.85, 0.45, 1.0];

fn r2d_start(host: &mut dyn HostApi, path: &str) {
    if path.is_empty() {
        host.push_error("P2D_R2D: nessun file scelto. Usa il pulsante «Raster2DXF Metrico» o passa il percorso del file.");
        return;
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            host.push_error(&format!("P2D_R2D: {path}: {e}"));
            return;
        }
    };
    let is_pdf = path.to_ascii_lowercase().ends_with(".pdf")
        || bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-");
    let pages = if is_pdf {
        crate::render::page_count(&bytes).unwrap_or(1).max(1)
    } else {
        1
    };
    host.start_interactive(Box::new(R2dOptionsDialog {
        path: path.to_string(),
        pages,
        default_scale: scale().unwrap_or(0.0),
    }));
}

struct R2dOptionsDialog {
    path: String,
    pages: usize,
    default_scale: f64,
}

impl InteractiveCommand for R2dOptionsDialog {
    fn prompt(&self) -> String {
        "Raster2DXF Metrico: configura opzioni di vettorializzazione".into()
    }

    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }

    fn modal_dialog(&self) -> Option<DialogDef> {
        let name = Path::new(&self.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        let mut dlg = DialogDef::new("Raster2DXF Metrico — Opzioni di digitalizzazione")
            .with_control(DialogControl::InfoText {
                text: format!(
                    "File: «{name}» — vettorializzazione metrica nativa (1 unità CAD = 1 m) con AI Refiner, classificazione layer (MURI/SCALE/FINESTRE/QUOTE) e rettifica ai minimi quadrati."
                ),
                align_h: None,
            });

        if self.pages > 1 {
            let mut opts = vec!["Tutti i fogli, uno accanto all'altro".to_string()];
            opts.extend((1..=self.pages).map(|p| format!("Foglio {p}")));
            dlg = dlg.with_control(DialogControl::Choice {
                id: "sheet".into(),
                label: format!("Foglio PDF ({} pagine)", self.pages),
                options: opts,
                default_index: 1,
            });
        }

        dlg = dlg
            .with_control(DialogControl::Choice {
                id: "mode".into(),
                label: "Modalità vettorializzazione".into(),
                options: vec![
                    "Auto (PDF vettoriale o Scheletro)".into(),
                    "Scheletro (linea centrale Zhang-Suen)".into(),
                    "Contorni (bordi inchiostro)".into(),
                    "PDF Vettoriale nativo".into(),
                ],
                default_index: 0,
            })
            .with_control(DialogControl::Choice {
                id: "unit".into(),
                label: "Unità disegno sorgente".into(),
                options: vec![
                    "Auto (rileva m / cm / mm)".into(),
                    "Metri (m)".into(),
                    "Centimetri (cm → m)".into(),
                    "Millimetri (mm → m)".into(),
                ],
                default_index: 0,
            })
            .with_control(DialogControl::Choice {
                id: "dimstyle".into(),
                label: "Stile quote CAD".into(),
                options: vec![
                    "HAWKE (prototipo con BLK1 e ROMANS)".into(),
                    "METRICO_M (standard metrico)".into(),
                ],
                default_index: 0,
            })
            .with_control(DialogControl::Number {
                id: "sensitivity".into(),
                label: "Sensibilità soglia inchiostro (0.1–0.9)".into(),
                default: 0.62,
                min: Some(0.10),
                max: Some(0.95),
                step: Some(0.05),
            })
            .with_control(DialogControl::Number {
                id: "min_len".into(),
                label: "Lunghezza minima segmenti isolati (px)".into(),
                default: 10.0,
                min: Some(4.0),
                max: Some(80.0),
                step: Some(1.0),
            })
            .with_control(DialogControl::Number {
                id: "scale_denom".into(),
                label: "Scala nominale fallback 1:N (0 = solo da quote)".into(),
                default: self.default_scale,
                min: Some(0.0),
                max: Some(5000.0),
                step: Some(50.0),
            })
            .with_control(DialogControl::Checkbox {
                id: "deskew".into(),
                label: "Raddrizzamento automatico scansione (Deskew)".into(),
                default: true,
            })
            .with_control(DialogControl::Checkbox {
                id: "ai_refiner".into(),
                label: "AI Refiner (Auto-Fillet R=0 angoli, testate muri, correzione testi IT)".into(),
                default: true,
            })
            .with_control(DialogControl::Checkbox {
                id: "classify".into(),
                label: "Classifica layer (MURI, SCALE, FINESTRE, separa QUOTE_DISEGNATE)".into(),
                default: true,
            })
            .with_control(DialogControl::Checkbox {
                id: "rectify".into(),
                label: "Rettifica geometrica ai minimi quadrati (salda vertici + ortogonalità + quote)".into(),
                default: true,
            })
            .with_control(DialogControl::Checkbox {
                id: "circles".into(),
                label: "Rileva cerchi".into(),
                default: true,
            })
            .with_control(DialogControl::Checkbox {
                id: "include_dims".into(),
                label: "Inserisci quote CAD lineari sul layer QUOTE".into(),
                default: true,
            })
            .with_control(DialogControl::Checkbox {
                id: "include_texts".into(),
                label: "Inserisci testi stanze sul layer TESTI".into(),
                default: true,
            })
            .submit_label("Digitalizza in CAD")
            .cancel_label("Annulla")
            .width(520.0);

        Some(dlg)
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        let get_choice = |k: &str, def: usize| match m.get(k) {
            Some(DialogValue::Choice { index, .. }) => *index,
            _ => def,
        };
        let get_bool = |k: &str, def: bool| match m.get(k) {
            Some(DialogValue::Bool(b)) => *b,
            _ => def,
        };
        let get_num = |k: &str, def: f64| match m.get(k) {
            Some(DialogValue::Number(v)) if v.is_finite() => *v,
            _ => def,
        };

        let page = if self.pages > 1 {
            let idx = get_choice("sheet", 1);
            (idx > 0).then_some(idx)
        } else {
            Some(1)
        };

        let vector_mode = match get_choice("mode", 0) {
            1 => VectorMode::Skeleton,
            2 => VectorMode::Contours,
            3 => VectorMode::PdfVector,
            _ => VectorMode::Auto,
        };
        let unit_mode = match get_choice("unit", 0) {
            1 => UnitMode::Meters,
            2 => UnitMode::Centimeters,
            3 => UnitMode::Millimeters,
            _ => UnitMode::Auto,
        };
        let dimstyle = match get_choice("dimstyle", 0) {
            1 => DimStyleKind::MetricoM,
            _ => DimStyleKind::Hawke,
        };
        let scale_denom = get_num("scale_denom", self.default_scale);

        let opts = PipelineOptions {
            vector_mode,
            min_line_length_px: get_num("min_len", 10.0).clamp(4.0, 120.0),
            threshold_sensitivity: get_num("sensitivity", 0.62).clamp(0.05, 0.95),
            deskew: get_bool("deskew", true),
            detect_circles: get_bool("circles", true),
            merge_tolerance_px: 3.0,
            enable_ai_refiner: get_bool("ai_refiner", true),
            classify_layers: get_bool("classify", true),
            separate_drawn_dim_lines: get_bool("classify", true),
            known_scale_denom: (scale_denom > 0.0).then_some(scale_denom),
            solve: SolveConfig {
                unit_mode,
                rectify_geometry: get_bool("rectify", true),
                include_dimensions: get_bool("include_dims", true),
                include_texts: get_bool("include_texts", true),
                dimstyle,
                ..SolveConfig::default()
            },
        };

        *PENDING_R2D.lock().unwrap_or_else(|e| e.into_inner()) = Some(PendingR2d {
            path: self.path.clone(),
            page,
            opts,
        });
        CommandStep::Dispatch("P2D_R2D_RUN".into())
    }
}

fn r2d_execute(host: &mut dyn HostApi, job: PendingR2d) {
    let bytes = match std::fs::read(&job.path) {
        Ok(b) => b,
        Err(e) => {
            host.push_error(&format!("P2D_R2D: {}: {e}", job.path));
            return;
        }
    };
    let is_pdf = job.path.to_ascii_lowercase().ends_with(".pdf")
        || bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-");
    let page_count = if is_pdf {
        crate::render::page_count(&bytes).unwrap_or(1).max(1)
    } else {
        1
    };
    let pages: Vec<usize> = match job.page {
        Some(p) => vec![p.clamp(1, page_count)],
        None => (1..=page_count).collect(),
    };
    let filename = Path::new(&job.path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "disegno".to_string());
    let ocr = reader();

    host.begin_undo_group("Raster2DXF Metrico");
    let mut cursor_x = 0.0f64;
    let mut all_handles = Vec::new();
    for &p1 in &pages {
        let tag = if pages.len() > 1 {
            format!("P2D_R2D (foglio {p1}): ")
        } else {
            "P2D_R2D: ".to_string()
        };
        match raster2dxf::process_bytes(&bytes, &filename, p1 - 1, &job.opts, ocr.as_deref()) {
            Ok(out) => {
                let handles = raster2dxf::cad_emit::emit_to_host(host, &out, &job.opts.solve, cursor_x, 0.0, &tag);
                all_handles.extend(handles);
                let w = out.solve_result.width_m.max(0.5);
                cursor_x += w + (w * 0.15).max(0.6);
            }
            Err(e) => {
                host.push_error(&format!("{tag}{e}"));
            }
        }
    }
    host.end_undo_group();
    if !all_handles.is_empty() {
        *LAST_R2D_HANDLES.lock().unwrap_or_else(|e| e.into_inner()) = Some((host.tab_index(), all_handles));
        host.set_dirty();
    }
}

// ── P2D_FILLET: AutoCAD-style Fillet R=0 on 2 Line entities ──────────────────

fn collect_line_snapshots(host: &dyn HostApi) -> Vec<(Handle, [f64; 2], [f64; 2])> {
    host.document()
        .entities()
        .filter_map(|e| match e {
            EntityType::Line(l) => Some((l.common.handle, [l.start.x, l.start.y], [l.end.x, l.end.y])),
            _ => None,
        })
        .collect()
}

fn nearest_line(lines: &[(Handle, [f64; 2], [f64; 2])], pt: [f64; 3], exclude: Option<Handle>) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (i, &(h, a, b)) in lines.iter().enumerate() {
        if exclude == Some(h) {
            continue;
        }
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l2 = dx * dx + dy * dy;
        let t = if l2 < 1e-12 {
            0.0
        } else {
            (((pt[0] - a[0]) * dx + (pt[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
        };
        let d = (pt[0] - (a[0] + t * dx)).hypot(pt[1] - (a[1] + t * dy));
        if best.is_none_or(|b| d < b.1) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

fn fillet_start(host: &mut dyn HostApi) {
    // If exactly 2 lines are already selected, apply Fillet R=0 right away!
    let sel_lines: Vec<Handle> = host
        .selection()
        .iter()
        .copied()
        .filter(|&h| matches!(host.document().get_entity(h), Some(EntityType::Line(_))))
        .collect();
    if sel_lines.len() == 2 {
        fillet_apply(host, sel_lines[0], sel_lines[1]);
        return;
    }
    let lines = collect_line_snapshots(host);
    if lines.len() < 2 {
        host.push_error("P2D_FILLET: servono almeno 2 linee nel disegno.");
        return;
    }
    host.start_interactive(Box::new(FilletR0Tool { lines, first: None }));
}

struct FilletR0Tool {
    lines: Vec<(Handle, [f64; 2], [f64; 2])>,
    first: Option<usize>,
}

impl InteractiveCommand for FilletR0Tool {
    fn prompt(&self) -> String {
        match self.first {
            None => "P2D_FILLET (R=0): clicca sulla prima linea da raccordare".into(),
            Some(_) => "P2D_FILLET (R=0): clicca sulla seconda linea da raccordare".into(),
        }
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        match self.first {
            None => {
                if let Some(i) = nearest_line(&self.lines, pt, None) {
                    self.first = Some(i);
                }
                CommandStep::NeedPoint
            }
            Some(i1) => {
                let h1 = self.lines[i1].0;
                if let Some(i2) = nearest_line(&self.lines, pt, Some(h1)) {
                    let h2 = self.lines[i2].0;
                    *PENDING_FILLET.lock().unwrap_or_else(|e| e.into_inner()) = Some((h1, h2));
                    CommandStep::Dispatch("P2D_FILLET_APPLY".into())
                } else {
                    CommandStep::NeedPoint
                }
            }
        }
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let mut wires = Vec::new();
        let line_wire = |a: [f64; 2], b: [f64; 2], col: [f32; 4]| {
            PreviewWire::with_color(vec![[a[0], a[1], 0.0], [b[0], b[1], 0.0]], col)
        };
        if let Some(i1) = self.first {
            let (h1, a1, b1) = self.lines[i1];
            wires.push(line_wire(a1, b1, R2D_GREEN));
            if let Some(i2) = nearest_line(&self.lines, pt, Some(h1)) {
                let (_, a2, b2) = self.lines[i2];
                wires.push(line_wire(a2, b2, R2D_CYAN));
                if let Ok((na1, na2, nb1, nb2)) = raster2dxf::refiner::fillet_two_lines_r0(a1, b1, a2, b2) {
                    wires.push(line_wire(na1, na2, R2D_GREEN));
                    wires.push(line_wire(nb1, nb2, R2D_GREEN));
                }
            }
        } else if let Some(i) = nearest_line(&self.lines, pt, None) {
            let (_, a, b) = self.lines[i];
            wires.push(line_wire(a, b, R2D_CYAN));
        }
        wires
    }
}

fn fillet_apply(host: &mut dyn HostApi, h1: Handle, h2: Handle) {
    let (mut l1, mut l2) = match (host.document().get_entity(h1), host.document().get_entity(h2)) {
        (Some(EntityType::Line(a)), Some(EntityType::Line(b))) => (a.clone(), b.clone()),
        _ => {
            host.push_error("P2D_FILLET: le due entità devono essere linee.");
            return;
        }
    };
    match raster2dxf::refiner::fillet_two_lines_r0(
        [l1.start.x, l1.start.y],
        [l1.end.x, l1.end.y],
        [l2.start.x, l2.start.y],
        [l2.end.x, l2.end.y],
    ) {
        Ok((a1, a2, b1, b2)) => {
            l1.start = Vector3::new(a1[0], a1[1], l1.start.z);
            l1.end = Vector3::new(a2[0], a2[1], l1.end.z);
            l2.start = Vector3::new(b1[0], b1[1], l2.start.z);
            l2.end = Vector3::new(b2[0], b2[1], l2.end.z);
            host.begin_undo_group("Fillet R=0");
            host.update_entity(EntityType::Line(l1));
            host.update_entity(EntityType::Line(l2));
            host.end_undo_group();
            host.set_dirty();
            host.push_info("P2D_FILLET: angolo raccordato a spigolo vivo (R=0).");
        }
        Err(e) => host.push_error(&format!("P2D_FILLET: {e}")),
    }
}

// ── P2D_AUTOFILLET: Batch L/T corner closing on MURI or selected lines ───────

fn autofillet_start(host: &mut dyn HostApi) {
    host.start_interactive(Box::new(AutoFilletDialog));
}

struct AutoFilletDialog;

impl InteractiveCommand for AutoFilletDialog {
    fn prompt(&self) -> String {
        "Chiudi angoli (Auto-Fillet R=0)".into()
    }

    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }

    fn modal_dialog(&self) -> Option<DialogDef> {
        Some(
            DialogDef::new("Chiudi angoli — Auto-Fillet R=0")
                .with_control(DialogControl::InfoText {
                    text: "Estende e raccorda automaticamente gli spigoli ortogonali (L e T) con micro-gap entro la tolleranza indicata.".into(),
                    align_h: None,
                })
                .with_control(DialogControl::Number {
                    id: "tol".into(),
                    label: "Gap massimo da chiudere (unità disegno, es. 0.15 m)".into(),
                    default: 0.15,
                    min: Some(0.005),
                    max: Some(10.0),
                    step: Some(0.05),
                })
                .with_control(DialogControl::Choice {
                    id: "scope".into(),
                    label: "Linee su cui operare".into(),
                    options: vec![
                        "Linee selezionate (o layer MURI se nessuna selezione)".into(),
                        "Tutte le linee del disegno".into(),
                    ],
                    default_index: 0,
                })
                .submit_label("Chiudi angoli")
                .cancel_label("Annulla")
                .width(460.0),
        )
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        let tol = match m.get("tol") {
            Some(DialogValue::Number(v)) if *v > 0.0 => *v,
            _ => 0.15,
        };
        let all_lines = matches!(m.get("scope"), Some(DialogValue::Choice { index: 1, .. }));
        *PENDING_AUTOFILLET.lock().unwrap_or_else(|e| e.into_inner()) = Some((tol, all_lines));
        CommandStep::Dispatch("P2D_AUTOFILLET_APPLY".into())
    }
}

fn autofillet_apply(host: &mut dyn HostApi, tol: f64, all_lines: bool) {
    let sel: Vec<Handle> = host.selection().to_vec();
    let targets: Vec<Line> = if !all_lines && !sel.is_empty() {
        sel.iter()
            .filter_map(|&h| match host.document().get_entity(h) {
                Some(EntityType::Line(l)) => Some(l.clone()),
                _ => None,
            })
            .collect()
    } else {
        host.document()
            .entities()
            .filter_map(|e| match e {
                EntityType::Line(l) if all_lines || l.common.layer.eq_ignore_ascii_case("MURI") => Some(l.clone()),
                _ => None,
            })
            .collect()
    };

    if targets.len() < 2 {
        host.push_error("P2D_AUTOFILLET: servono almeno 2 linee (selezionale o assicurati che esista il layer MURI).");
        return;
    }

    let raw: Vec<([f64; 2], [f64; 2])> = targets
        .iter()
        .map(|l| ([l.start.x, l.start.y], [l.end.x, l.end.y]))
        .collect();
    let (fixed, closed) = raster2dxf::refiner::auto_fillet_cad_lines(&raw, tol);
    if closed == 0 {
        host.push_info("P2D_AUTOFILLET: nessun angolo aperto trovato entro la tolleranza indicata.");
        return;
    }

    host.begin_undo_group("Auto-Fillet R=0");
    let mut updated = 0usize;
    for (orig, &(na, nb)) in targets.iter().zip(&fixed) {
        let changed = (orig.start.x - na[0]).hypot(orig.start.y - na[1]) > 1e-7
            || (orig.end.x - nb[0]).hypot(orig.end.y - nb[1]) > 1e-7;
        if changed {
            let mut l = orig.clone();
            l.start = Vector3::new(na[0], na[1], l.start.z);
            l.end = Vector3::new(nb[0], nb[1], l.end.z);
            if host.update_entity(EntityType::Line(l)) {
                updated += 1;
            }
        }
    }
    host.end_undo_group();
    host.set_dirty();
    host.push_info(&format!("P2D_AUTOFILLET: chiusi {closed} angoli ({updated} linee aggiornate)."));
}

// ── P2D_CALIBRA: 2-point metric calibration directly in CAD ──────────────────

const CALIBRA_NOTHING: &str = "P2D_CALIBRA: niente da calibrare. Seleziona prima tutto il disegno da scalare, poi rilancia il comando.";

/// The two measured points and the entities to scale.
struct CalibraJob {
    p1: [f64; 3],
    p2: [f64; 3],
    handles: Vec<Handle>,
}

fn calibra_start(host: &mut dyn HostApi) {
    let handles = calibra_targets(host);
    if handles.is_empty() {
        host.push_error(CALIBRA_NOTHING);
        return;
    }
    host.start_interactive(Box::new(Calibra2PtTool { p1: None, handles }));
}

struct Calibra2PtTool {
    p1: Option<[f64; 3]>,
    handles: Vec<Handle>,
}

impl InteractiveCommand for Calibra2PtTool {
    fn prompt(&self) -> String {
        match self.p1 {
            None => "P2D_CALIBRA: clicca il primo punto di misura nota".into(),
            Some(_) => "P2D_CALIBRA: clicca il secondo punto di misura nota".into(),
        }
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        match self.p1 {
            None => {
                self.p1 = Some(pt);
                CommandStep::NeedPoint
            }
            Some(p1) => {
                let d = (pt[0] - p1[0]).hypot(pt[1] - p1[1]);
                if d < 1e-6 {
                    return CommandStep::NeedPoint;
                }
                *PENDING_CALIBRA_PTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(CalibraJob { p1, p2: pt, handles: std::mem::take(&mut self.handles) });
                CommandStep::Dispatch("P2D_CALIBRA_DIALOG".into())
            }
        }
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let Some(p1) = self.p1 else { return Vec::new() };
        vec![PreviewWire::with_color(vec![p1, pt], R2D_CYAN)]
    }
}

struct CalibraDistanceDialog {
    job: CalibraJob,
}

impl InteractiveCommand for CalibraDistanceDialog {
    fn prompt(&self) -> String {
        "P2D_CALIBRA: inserisci la distanza reale in metri".into()
    }

    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }

    fn modal_dialog(&self) -> Option<DialogDef> {
        let CalibraJob { p1, p2, handles } = &self.job;
        let cur = (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
        let count = handles.len();
        Some(
            DialogDef::new("Calibra scala metrica (2 punti)")
                .with_control(DialogControl::InfoText {
                    text: format!(
                        "Distanza misurata tra i due punti: {cur:.4} unità CAD.\nInserisci la distanza reale in metri: verranno scalate {count} entità, e 1 unità CAD sarà 1 metro."
                    ),
                    align_h: None,
                })
                .with_control(DialogControl::Number {
                    id: "real_m".into(),
                    label: "Distanza reale (metri)".into(),
                    default: (cur * 100.0).round() / 100.0,
                    min: Some(0.001),
                    max: Some(100_000.0),
                    step: Some(0.1),
                })
                .submit_label("Applica scala")
                .cancel_label("Annulla")
                .width(440.0),
        )
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        let real_m = match m.get("real_m") {
            Some(DialogValue::Number(v)) if *v > 0.0 => *v,
            _ => return CommandStep::Cancel,
        };
        *PENDING_CALIBRA_APPLY.lock().unwrap_or_else(|e| e.into_inner()) = Some((
            CalibraJob { p1: self.job.p1, p2: self.job.p2, handles: std::mem::take(&mut self.job.handles) },
            real_m,
        ));
        CommandStep::Dispatch("P2D_CALIBRA_APPLY".into())
    }
}

/// What a calibration works on, fixed when the command starts: the selection
/// may be gone by the time the two points and the distance are given.
///
/// The selected entities, or else those of the last Raster2DXF import made in
/// this drawing. Never the rest of the drawing: whatever happens to sit on a
/// layer such as MURI may have nothing to do with the import.
fn calibra_targets(host: &dyn HostApi) -> Vec<Handle> {
    let selected = host.selection();
    let handles = if selected.is_empty() {
        match &*LAST_R2D_HANDLES.lock().unwrap_or_else(|e| e.into_inner()) {
            // Handles mean nothing in another drawing.
            Some((tab, last)) if *tab == host.tab_index() => last.clone(),
            _ => Vec::new(),
        }
    } else {
        selected
    };
    let mut seen = std::collections::HashSet::new();
    handles
        .into_iter()
        .filter(|&h| host.document().get_entity(h).is_some() && seen.insert(h))
        .collect()
}

/// Whether a plugin can scale `e` completely. The others either carry no
/// geometry the plugin can read, or are solids, whose shape belongs to the CAD.
fn can_calibrate(e: &EntityType) -> bool {
    !matches!(
        e,
        EntityType::Unknown(_)
            | EntityType::Extended(_)
            | EntityType::Viewport(_)
            | EntityType::Block(_)
            | EntityType::BlockEnd(_)
            | EntityType::Seqend(_)
            | EntityType::AttributeEntity(_)
            | EntityType::Solid3D(_)
            | EntityType::Region(_)
            | EntityType::Body(_)
            | EntityType::Surface(_)
    )
}

fn calibra_apply(host: &mut dyn HostApi, job: CalibraJob, real_m: f64) {
    let CalibraJob { p1, p2, handles } = job;
    let cur = (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
    let k = real_m / cur;
    if cur < 1e-6 || real_m <= 0.0 || !k.is_finite() {
        host.push_error("P2D_CALIBRA: distanza non valida.");
        return;
    }

    let mut entities: Vec<EntityType> = handles.iter().filter_map(|&h| host.document().get_entity(h).cloned()).collect();
    if entities.is_empty() {
        host.push_error(CALIBRA_NOTHING);
        return;
    }
    // Part of a drawing scaled and part not is worse than no scaling at all.
    let refused = entities.iter().filter(|e| !can_calibrate(e)).count();
    if refused > 0 {
        host.push_error(&format!(
            "P2D_CALIBRA: {refused} entità su {} (solidi, regioni, finestre o oggetti speciali) non si possono calibrare: non è stato modificato niente. Toglile dalla selezione, oppure usa il comando SCALA del CAD con fattore {k:.6}.",
            entities.len()
        ));
        return;
    }

    let scale = Transform::from_scaling_with_origin(Vector3::new(k, k, k), Vector3::new(p1[0], p1[1], p1[2]));
    for e in &mut entities {
        e.apply_transform(&scale);
    }
    let count = entities.len();
    // One undo step, and all or nothing: an entity on a locked layer stops it.
    if let Err(e) = host.update_entities_transaction("Calibra 2 punti", entities) {
        host.push_error(&format!("P2D_CALIBRA: non è stato modificato niente ({e}). Controlla che i layer non siano bloccati."));
        return;
    }
    host.set_dirty();
    host.push_info(&format!(
        "P2D_CALIBRA: calibrate {count} entità (fattore {k:.6}, distanza {cur:.4} → {real_m:.3} m)."
    ));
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
            vec![
                RibbonGroup {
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
                },
                RibbonGroup {
                    title: "Raster2DXF Metrico",
                    tools: vec![
                        RibbonItem::LargeTool(ToolDef {
                            id: "P2D_R2D",
                            label: "Raster2DXF Metrico",
                            icon: IconKind::Svg(include_bytes!("../icons/r2d_scan.svg")),
                            event: ModuleEvent::PluginFileDialog {
                                command: "P2D_R2D".to_string(),
                                title: "Scegli PDF o immagine raster da digitalizzare in metri".to_string(),
                                filter_name: "Disegni e Scansioni".to_string(),
                                extensions: ["pdf", "png", "jpg", "jpeg", "bmp", "tif", "tiff", "webp", "gif"]
                                    .iter()
                                    .map(|e| e.to_string())
                                    .collect(),
                            },
                        }),
                        RibbonItem::LargeTool(ToolDef {
                            id: "P2D_FILLET",
                            label: "Fillet R=0",
                            icon: IconKind::Svg(include_bytes!("../icons/r2d_fillet.svg")),
                            event: ModuleEvent::Command("P2D_FILLET".to_string()),
                        }),
                        RibbonItem::LargeTool(ToolDef {
                            id: "P2D_AUTOFILLET",
                            label: "Chiudi angoli",
                            icon: IconKind::Svg(include_bytes!("../icons/r2d_autofillet.svg")),
                            event: ModuleEvent::Command("P2D_AUTOFILLET".to_string()),
                        }),
                        RibbonItem::LargeTool(ToolDef {
                            id: "P2D_CALIBRA",
                            label: "Calibra 2 punti",
                            icon: IconKind::Svg(include_bytes!("../icons/r2d_calibra.svg")),
                            event: ModuleEvent::Command("P2D_CALIBRA".to_string()),
                        }),
                    ],
                },
            ]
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

    /// A drawing in memory, with the calls the calibration makes.
    #[derive(Default)]
    struct FakeHost {
        doc: codec::Document,
        tab: usize,
        selection: Vec<Handle>,
        locked: bool,
        undo_steps: usize,
        errors: Vec<String>,
        infos: Vec<String>,
        started: usize,
        commands: Vec<ocs_plugin_api::host::CommandRequest>,
    }

    impl HostApi for FakeHost {
        fn tab_index(&self) -> usize {
            self.tab
        }
        fn document(&self) -> &codec::Document {
            &self.doc
        }
        fn document_mut(&mut self) -> &mut codec::Document {
            &mut self.doc
        }
        fn document_reader(&self) -> Box<dyn ocs_plugin_api::host::DocumentReader + '_> {
            unimplemented!()
        }
        fn add_entity(&mut self, entity: EntityType) -> Handle {
            self.doc.add_entity(entity).unwrap()
        }
        fn bump_geometry(&mut self) {}
        fn read_record(&self, _: Handle, _: &str) -> Option<&ocs_plugin_api::host::ExtendedDataRecord> {
            None
        }
        fn write_record(&mut self, _: Handle, _: ocs_plugin_api::host::ExtendedDataRecord) -> bool {
            false
        }
        fn remove_record(&mut self, _: Handle, _: &str) -> bool {
            false
        }
        fn push_undo(&mut self, _: &str) {}
        fn set_dirty(&mut self) {}
        fn push_info(&mut self, msg: &str) {
            self.infos.push(msg.to_string());
        }
        fn push_output(&mut self, _: &str) {}
        fn push_error(&mut self, msg: &str) {
            self.errors.push(msg.to_string());
        }
        fn start_interactive(&mut self, _: Box<dyn InteractiveCommand>) {
            self.started += 1;
        }
        fn plugin_state_any(&self, _: &str) -> Option<&(dyn std::any::Any + Send + Sync)> {
            None
        }
        fn plugin_state_any_mut(&mut self, _: &str) -> Option<&mut (dyn std::any::Any + Send + Sync)> {
            None
        }
        fn ensure_plugin_state_any(
            &mut self,
            _: &'static str,
            _: &mut dyn FnMut() -> Box<dyn std::any::Any + Send + Sync>,
        ) -> Option<&mut (dyn std::any::Any + Send + Sync)> {
            None
        }
        fn selection(&self) -> Vec<Handle> {
            self.selection.clone()
        }
        fn set_selection(&mut self, handles: &[Handle]) -> Result<(), String> {
            self.selection = handles.to_vec();
            Ok(())
        }
        fn run_command(
            &mut self,
            request: ocs_plugin_api::host::CommandRequest,
        ) -> Result<ocs_plugin_api::host::CommandOutcome, String> {
            self.commands.push(request);
            Ok(Default::default())
        }
        fn update_entities_transaction(&mut self, _: &str, entities: Vec<EntityType>) -> Result<(), String> {
            if self.locked {
                return Err("entity is on a locked layer".to_string());
            }
            for e in entities {
                // The rules the CAD checks before it accepts a change.
                let handle = e.common().handle;
                let old = self.doc.get_entity(handle).unwrap();
                ocs_plugin_api::entity_coverage::validate_entity_mutation(old, &e)?;
                *self.doc.get_entity_mut(handle).unwrap() = e;
            }
            self.undo_steps += 1;
            Ok(())
        }
    }

    /// Ended by a point, the command leaves its blue X on the screen.
    #[test]
    fn tying_the_dimensions_never_ends_with_a_point() {
        use crate::raster2dxf::cad_emit::{associate, Hold};
        use ocs_plugin_api::host::CommandRequest as R;
        let v = |x: f64| codec::Vector3::new(x, 0.0, 0.0);
        for (last, sent) in [(true, 8), (false, 5)] {
            let dims = [[true; 2], [true, last]].map(|held| Hold { ends: [v(1.0), v(2.0)], held });
            let dims: Vec<_> = (0x2A..).map(Handle::new).zip(dims).collect();
            let mut host = FakeHost { selection: vec![Handle::new(7)], ..FakeHost::default() };
            assert_eq!(associate(&mut host, &dims), Ok(2));
            assert_eq!(host.commands.len(), sent);
            assert_eq!(host.commands.last(), Some(&R::Enter));
            assert_eq!(host.selection, [Handle::new(7)]);
        }
    }

    /// Points (1, 1) and (3, 1), 2 units apart, really 5 m: factor 2.5.
    fn job(handles: Vec<Handle>) -> CalibraJob {
        CalibraJob { p1: [1.0, 1.0, 0.0], p2: [3.0, 1.0, 0.0], handles }
    }

    fn near(a: Vector3, x: f64, y: f64) {
        assert!((a.x - x).abs() < 1e-9 && (a.y - y).abs() < 1e-9, "{a:?} instead of ({x}, {y})");
    }

    #[test]
    fn calibration_scales_every_kind_of_entity() {
        use codec::entities::{Arc, Insert, LwPolyline, LwVertex, MText};
        let v = |x: f64, y: f64| Vector3::new(x, y, 0.0);
        let mut host = FakeHost::default();

        let mut line = Line::new();
        (line.start, line.end) = (v(1.0, 1.0), v(3.0, 1.0));
        let mut arc = Arc::new();
        (arc.center, arc.radius, arc.start_angle, arc.end_angle) = (v(3.0, 3.0), 2.0, 0.0, 1.0);
        let mut mtext = MText::new();
        (mtext.insertion_point, mtext.height, mtext.rectangle_width) = (v(2.0, 1.0), 0.2, 4.0);
        let mut poly = LwPolyline::new();
        poly.constant_width = 0.1;
        for (x, y) in [(1.0, 1.0), (2.0, 3.0)] {
            poly.vertices.push(LwVertex::with_bulge(Vector2::new(x, y), 0.5));
        }
        let insert = Insert::new("PORTA", v(2.0, 2.0)).with_uniform_scale(2.0);
        let dim = DimensionLinear::new(v(1.0, 1.0), v(3.0, 1.0));
        let mut hatch = Hatch::new();
        let mut path = BoundaryPath::with_flags(BoundaryPathFlags::from_bits(2));
        let corners = [[1.0, 1.0], [2.0, 1.0], [2.0, 2.0]];
        path.edges.push(BoundaryEdge::Polyline(PolylineEdge::new(
            corners.iter().map(|c| Vector2::new(c[0], c[1])).collect(),
            true,
        )));
        hatch.paths.push(path);

        let handles: Vec<Handle> = [
            EntityType::Line(line),
            EntityType::Arc(arc),
            EntityType::MText(Box::new(mtext)),
            EntityType::LwPolyline(poly),
            EntityType::Insert(insert),
            EntityType::Dimension(Box::new(Dimension::Linear(dim))),
            EntityType::Hatch(Box::new(hatch)),
        ]
        .into_iter()
        .map(|e| host.add_entity(e))
        .collect();

        calibra_apply(&mut host, job(handles.clone()), 5.0);
        assert!(host.errors.is_empty(), "{:?}", host.errors);
        assert_eq!(host.undo_steps, 1);
        assert!(host.infos[0].contains("calibrate 7 entità"), "{:?}", host.infos);

        for h in handles {
            match host.doc.get_entity(h).unwrap() {
                EntityType::Line(l) => {
                    near(l.start, 1.0, 1.0);
                    near(l.end, 6.0, 1.0);
                }
                EntityType::Arc(a) => {
                    near(a.center, 6.0, 6.0);
                    assert!((a.radius - 5.0).abs() < 1e-9);
                    assert!((a.end_angle - 1.0).abs() < 1e-9);
                }
                EntityType::MText(t) => {
                    near(t.insertion_point, 3.5, 1.0);
                    assert!((t.height - 0.5).abs() < 1e-9 && (t.rectangle_width - 10.0).abs() < 1e-9);
                }
                EntityType::LwPolyline(p) => {
                    assert!((p.vertices[1].location.y - 6.0).abs() < 1e-9);
                    assert!((p.vertices[1].bulge - 0.5).abs() < 1e-9);
                    assert!((p.constant_width - 0.25).abs() < 1e-9);
                }
                EntityType::Insert(i) => {
                    near(i.insert_point, 3.5, 3.5);
                    assert!((i.x_scale() - 5.0).abs() < 1e-9 && (i.y_scale() - 5.0).abs() < 1e-9);
                }
                EntityType::Dimension(d) => {
                    let Dimension::Linear(d) = &**d else { panic!("not linear") };
                    near(d.second_point, 6.0, 1.0);
                    assert!((d.base.actual_measurement - 5.0).abs() < 1e-9);
                }
                EntityType::Hatch(h) => {
                    let BoundaryEdge::Polyline(p) = &h.paths[0].edges[0] else { panic!("not a polyline") };
                    assert!((p.vertices[2].x - 3.5).abs() < 1e-9 && (p.vertices[2].y - 3.5).abs() < 1e-9);
                }
                other => panic!("unexpected {}", other.as_entity().entity_type()),
            }
        }
    }

    #[test]
    fn calibration_is_all_or_nothing() {
        let mut line = Line::new();
        line.end = Vector3::new(2.0, 0.0, 0.0);

        // One entity that cannot be scaled: the line stays as it was too.
        let mut host = FakeHost::default();
        let h = host.add_entity(EntityType::Line(line.clone()));
        let solid = host.add_entity(EntityType::Solid3D(codec::entities::Solid3D::new()));
        calibra_apply(&mut host, job(vec![h, solid]), 5.0);
        assert!(host.errors[0].contains("1 entità su 2"), "{:?}", host.errors);

        // A locked layer: the CAD refuses the whole change.
        let mut locked = FakeHost { locked: true, ..Default::default() };
        let h2 = locked.add_entity(EntityType::Line(line));
        calibra_apply(&mut locked, job(vec![h2]), 5.0);
        assert_eq!(locked.errors.len(), 1);

        for (host, h) in [(&host, h), (&locked, h2)] {
            let Some(EntityType::Line(l)) = host.doc.get_entity(h) else { panic!("no line") };
            near(l.end, 2.0, 0.0);
            assert!(host.infos.is_empty() && host.undo_steps == 0);
        }
    }

    #[test]
    fn calibration_never_takes_the_rest_of_the_drawing() {
        let mut host = FakeHost::default();
        let mut wall = Line::new();
        wall.common.layer = "MURI".to_string();
        let old_wall = host.add_entity(EntityType::Line(wall.clone()));
        let imported = host.add_entity(EntityType::Line(wall));

        // Nothing selected and nothing imported: it says so and does not start.
        *LAST_R2D_HANDLES.lock().unwrap_or_else(|e| e.into_inner()) = None;
        calibra_start(&mut host);
        assert_eq!((host.started, host.errors.len()), (0, 1));

        // The last import, only in its own drawing.
        *LAST_R2D_HANDLES.lock().unwrap_or_else(|e| e.into_inner()) = Some((0, vec![imported]));
        assert_eq!(calibra_targets(&host), vec![imported]);
        calibra_start(&mut host);
        assert_eq!(host.started, 1);
        host.tab = 1;
        assert!(calibra_targets(&host).is_empty());

        // The selection comes first.
        host.selection = vec![old_wall];
        assert_eq!(calibra_targets(&host), vec![old_wall]);
        *LAST_R2D_HANDLES.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
