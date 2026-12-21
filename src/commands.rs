//! Command dispatch: the glue between the host and the pure helpers.
//!
//! User-facing verbs (`PT_CLIP`, `PT_SIZE`, …) start an interactive tool or a
//! dialog. Those tools cannot touch the drawing themselves — interactive
//! callbacks get no host access — so when they finish they hand the host a
//! one-line *apply* command (`PT_CLIPAPPLY`, `PT_SIZEAPPLY`, …) that comes
//! back here with full `HostApi` access and performs the edit as one undo
//! step. The apply verbs are scriptable too; see PLUGIN.md.
//!
//! The host's command line probes a typed line's first word on its own before
//! running the whole line, so every apply verb treats a call with no
//! arguments as a silent no-op.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ocs_plugin_api::host::codec;
use ocs_plugin_api::host::{HostApi, HostSettingValue};

use codec::entities::{ClipBoundary, ClipMode, ClipType, ImageDisplayFlags, RasterImage, Underlay, UnderlayDisplayFlags, UnderlayType};
use codec::objects::ObjectType;
use codec::{EntityType, Handle, Vector2, Vector3};

use crate::geom::{self, Frame, Shape, P2, P3};
use crate::imgsize;
use crate::tools;

/// A path chosen in a file dialog, waiting for the apply command that uses
/// it. Paths never travel through a command line (it may upper-case them).
static PENDING_PATH: Mutex<Option<String>> = Mutex::new(None);

pub fn set_pending_path(path: String) {
    *PENDING_PATH.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
}

fn take_pending_path() -> Option<String> {
    PENDING_PATH.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// The layer chosen in the PT_ATTACH dialog (names may hold spaces, so they
/// do not travel through the command line), and whether to create it.
static PENDING_LAYER: Mutex<Option<(String, bool)>> = Mutex::new(None);

pub fn set_pending_layer(name: String, create: bool) {
    *PENDING_LAYER.lock().unwrap_or_else(|e| e.into_inner()) = Some((name, create));
}

fn take_pending_layer() -> Option<(String, bool)> {
    PENDING_LAYER.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Whether the image being placed by PT_ATTACH already carries transparency
/// (native transparent background from hayro / stripped white paper).
static PENDING_TRANSP: Mutex<bool> = Mutex::new(false);

fn set_pending_transp(on: bool) {
    *PENDING_TRANSP.lock().unwrap_or_else(|e| e.into_inner()) = on;
}

fn take_pending_transp() -> bool {
    let mut g = PENDING_TRANSP.lock().unwrap_or_else(|e| e.into_inner());
    std::mem::replace(&mut *g, false)
}

/// Layer suggested for raster images.
pub const RASTER_LAYER: &str = "PDF";
/// The layer proposed for a raster image (`PT_IMAGE`).
pub const IMAGE_LAYER: &str = "RASTER";

/// The drawing's layer names, in table order.
fn layer_names(host: &dyn HostApi) -> Vec<String> {
    host.document().layers.iter().map(|l| l.name.clone()).collect()
}

/// The RGB colour of a layer (white when unknown — ACI 7 on a dark screen).
pub(crate) fn layer_rgb(host: &dyn HostApi, layer: &str) -> [u8; 3] {
    host.document()
        .layers
        .get(layer)
        .and_then(|l| l.color.rgb())
        .map(|(r, g, b)| [r, g, b])
        .unwrap_or([255, 255, 255])
}

/// A clip polygon drawn or picked by a tool, waiting for `PT_CLIPPOLYAPPLY`
/// (a polyline with arcs can have hundreds of vertices — too long for a
/// command line).
static PENDING_POLY: Mutex<Option<Vec<P3>>> = Mutex::new(None);

pub fn set_pending_poly(poly: Vec<P3>) {
    *PENDING_POLY.lock().unwrap_or_else(|e| e.into_inner()) = Some(poly);
}

fn take_pending_poly() -> Option<Vec<P3>> {
    PENDING_POLY.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Largest angle between two points of an arc when polylines, circles and
/// ellipses are turned into clip polygons (3°).
const ARC_STEP: f64 = std::f64::consts::PI / 60.0;
const ELLIPSE_STEPS: usize = 120;

fn plan_normal(n: &Vector3) -> bool {
    n.z > 0.999_999
}

/// Every closed outline in the drawing that can serve as a clip boundary —
/// closed polylines (arcs flattened), circles and full ellipses — as world
/// rings (first vertex not repeated). Shapes whose plane is not the XY plane
/// are skipped.
pub fn closed_shapes(host: &dyn HostApi) -> Vec<(Handle, Vec<P3>)> {
    let mut out = Vec::new();
    for e in host.document().entities() {
        let (ring, z): (Vec<P2>, f64) = match e {
            EntityType::LwPolyline(p) if plan_normal(&p.normal) && p.vertices.len() >= 2 => {
                let mut v: Vec<(P2, f64)> =
                    p.vertices.iter().map(|v| ([v.location.x, v.location.y], v.bulge)).collect();
                let explicit = v.len() > 2 && {
                    let (a, b) = (v[0].0, v[v.len() - 1].0);
                    (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9
                };
                if !(p.is_closed || explicit) {
                    continue;
                }
                if explicit && !p.is_closed {
                    v.pop();
                }
                (geom::flatten_bulged(&v, true, ARC_STEP), p.elevation)
            }
            EntityType::Polyline2D(p) if plan_normal(&p.normal) && p.is_closed() && p.vertices.len() >= 3 => {
                let v: Vec<(P2, f64)> =
                    p.vertices.iter().map(|v| ([v.location.x, v.location.y], v.bulge)).collect();
                (geom::flatten_bulged(&v, true, ARC_STEP), p.elevation)
            }
            EntityType::Polyline(p) if p.is_closed() && p.vertices.len() >= 3 => {
                let z = p.vertices[0].location.z;
                (p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(), z)
            }
            EntityType::Circle(c) if plan_normal(&c.normal) && c.radius > 0.0 => (
                geom::ellipse_ring([c.center.x, c.center.y], [c.radius, 0.0], 1.0, ELLIPSE_STEPS),
                c.center.z,
            ),
            EntityType::Ellipse(el)
                if plan_normal(&el.normal)
                    && ((el.end_parameter - el.start_parameter).abs() - std::f64::consts::TAU).abs() < 1e-6 =>
            {
                (
                    geom::ellipse_ring(
                        [el.center.x, el.center.y],
                        [el.major_axis.x, el.major_axis.y],
                        el.minor_axis_ratio,
                        ELLIPSE_STEPS,
                    ),
                    el.center.z,
                )
            }
            _ => continue,
        };
        let ring = geom::dedup(&ring, 1e-12);
        if ring.len() >= 3 {
            out.push((e.common().handle, ring.into_iter().map(|p| [p[0], p[1], z]).collect()));
        }
    }
    out
}

/// Every open line in the drawing that can serve as a cut line — lines and
/// open polylines (arcs flattened) — as world point lists. Shapes whose
/// plane is not the XY plane are skipped.
pub fn open_lines(host: &dyn HostApi) -> Vec<(Handle, Vec<P3>)> {
    let mut out = Vec::new();
    for e in host.document().entities() {
        let (pts, z): (Vec<P2>, f64) = match e {
            EntityType::Line(l) => (vec![[l.start.x, l.start.y], [l.end.x, l.end.y]], l.start.z),
            EntityType::LwPolyline(p) if plan_normal(&p.normal) && !p.is_closed && p.vertices.len() >= 2 => {
                let v: Vec<(P2, f64)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y], v.bulge)).collect();
                (geom::flatten_bulged(&v, false, ARC_STEP), p.elevation)
            }
            EntityType::Polyline2D(p) if plan_normal(&p.normal) && !p.is_closed() && p.vertices.len() >= 2 => {
                let v: Vec<(P2, f64)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y], v.bulge)).collect();
                (geom::flatten_bulged(&v, false, ARC_STEP), p.elevation)
            }
            EntityType::Polyline(p) if !p.is_closed() && p.vertices.len() >= 2 => {
                let z = p.vertices[0].location.z;
                (p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(), z)
            }
            _ => continue,
        };
        let pts = geom::dedup(&pts, 1e-12);
        if pts.len() >= 2 {
            out.push((e.common().handle, pts.into_iter().map(|p| [p[0], p[1], z]).collect()));
        }
    }
    out
}


// ── Entity helpers ───────────────────────────────────────────────────────────

pub fn p3(v: &Vector3) -> P3 {
    [v.x, v.y, v.z]
}

fn v3(p: P3) -> Vector3 {
    Vector3::new(p[0], p[1], p[2])
}

/// The image's frame in plugin geometry.
pub fn frame(img: &RasterImage) -> Frame {
    Frame {
        ins: p3(&img.insertion_point),
        u: p3(&img.u_vector),
        v: p3(&img.v_vector),
        w: img.size.x,
        h: img.size.y,
    }
}

/// Whether a clip boundary is in effect (the host draws it only when both
/// the clip state and the display flag are on).
pub fn clip_active(img: &RasterImage) -> bool {
    img.clipping_enabled
        && img.flags.contains(ImageDisplayFlags::USE_CLIPPING_BOUNDARY)
        && match img.clip_boundary.clip_type {
            ClipType::Rectangular => img.clip_boundary.vertices.len() >= 2,
            ClipType::Polygonal => img.clip_boundary.vertices.len() >= 3,
        }
}

fn clip_verts(img: &RasterImage) -> Vec<P2> {
    img.clip_boundary.vertices.iter().map(|v| [v.x, v.y]).collect()
}

/// The part of the image that shows, as a pixel-space polygon. A hole clip
/// (`Inside`) still shows the frame's outline, so its region is the frame.
pub fn visible_px(img: &RasterImage) -> Vec<P2> {
    let f = frame(img);
    if clip_active(img) && img.clip_boundary.clip_mode == ClipMode::Outside {
        let rect = img.clip_boundary.clip_type == ClipType::Rectangular;
        if let Some(region) = geom::region_px_from_clip(f.h, rect, &clip_verts(img)) {
            return region;
        }
    }
    f.full_px()
}

fn set_shape(img: &mut RasterImage, shape: &Shape, mode: ClipMode) {
    let vertices = shape.vertices().into_iter().map(|p| Vector2::new(p[0], p[1])).collect();
    let clip_type = match shape {
        Shape::Rect(..) => ClipType::Rectangular,
        Shape::Poly(_) => ClipType::Polygonal,
    };
    img.clip_boundary = ClipBoundary { clip_type, clip_mode: mode, vertices };
    img.clipping_enabled = true;
    img.flags |= ImageDisplayFlags::USE_CLIPPING_BOUNDARY;
}

fn clip_label(img: &RasterImage) -> String {
    if !clip_active(img) {
        return tr!("nessuno", "none").into();
    }
    let kind = match img.clip_boundary.clip_type {
        ClipType::Rectangular => tr!("rettangolo", "rectangle"),
        ClipType::Polygonal => tr!("poligono", "polygon"),
    };
    match img.clip_boundary.clip_mode {
        ClipMode::Outside => kind.to_string(),
        ClipMode::Inside => tr!(format!("foro ({kind})"), format!("hole ({kind})")),
    }
}

/// Every raster image in the drawing, in drawing order.
pub fn all_images(host: &dyn HostApi) -> Vec<RasterImage> {
    host.document()
        .entities()
        .filter_map(|e| match e {
            EntityType::RasterImage(img) => Some(img.clone()),
            _ => None,
        })
        .collect()
}

/// Live read of one image by handle.
fn fetch(host: &dyn HostApi, h: Handle) -> Option<RasterImage> {
    let live = host
        .entities_batch(&[h])
        .ok()
        .and_then(|v| v.into_iter().next().flatten());
    let entity = match live {
        Some(e) => Some(e),
        None => host.document().get_entity(h).cloned(),
    };
    match entity {
        Some(EntityType::RasterImage(img)) => Some(img),
        _ => None,
    }
}

/// Handles of the currently selected raster images.
pub fn selected_images(host: &dyn HostApi) -> Vec<Handle> {
    let sel = host.selection();
    if sel.is_empty() {
        return Vec::new();
    }
    let images: HashSet<u64> = all_images(host).iter().map(|i| i.common.handle.value()).collect();
    sel.into_iter().filter(|h| images.contains(&h.value())).collect()
}

/// File-name part of a stored path (either separator, as DWGs from Windows
/// carry backslashes).
pub fn file_name_only(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Where the image file is found: the stored path, the path relative to the
/// drawing's folder, or its file name in the drawing's folder.
pub fn resolve(path: &str, dwg_dir: Option<&Path>) -> Option<PathBuf> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let p = Path::new(path);
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    // Normalise Windows separators for the relative/name probes.
    let norm = path.replace('\\', "/");
    if let Some(dir) = dwg_dir {
        let rel = norm.trim_start_matches("./");
        if !Path::new(&norm).is_absolute() {
            let j = dir.join(rel);
            if j.is_file() {
                return Some(j);
            }
        }
        let j = dir.join(file_name_only(path));
        if j.is_file() {
            return Some(j);
        }
    }
    None
}

fn dwg_dir(host: &dyn HostApi) -> Option<PathBuf> {
    host.document_path(host.tab_id())
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

fn hex(h: Handle) -> String {
    format!("{:X}", h.value())
}

fn parse_handle(tok: &str) -> Option<Handle> {
    let t = tok.trim().trim_start_matches("0x").trim_start_matches("0X");
    u64::from_str_radix(t, 16).ok().filter(|v| *v != 0).map(Handle::new)
}

fn parse_handles(tok: &str) -> Vec<Handle> {
    tok.split(',').filter_map(parse_handle).collect()
}

pub fn join_handles(hs: &[Handle]) -> String {
    hs.iter().map(|h| hex(*h)).collect::<Vec<_>>().join(",")
}

fn num(tok: Option<&str>) -> Option<f64> {
    tok.and_then(|t| t.trim().replace(',', ".").parse::<f64>().ok())
        .filter(|v| v.is_finite())
}

fn fmt_len(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" { "0".into() } else { s.to_string() }
}

// ── Dispatch ────────────────────────────────────────────────────────────────

pub fn handle(host: &mut dyn HostApi, cmd: &str) -> bool {
    let trimmed = cmd.trim();
    let verb = trimmed.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
    if !verb.starts_with("PT_") {
        return false;
    }
    // Follow a language change made in the CAD since the last command.
    crate::i18n::refresh();
    // Everything after the verb, case and spaces intact (paths) — or, for a
    // bare verb, the arguments a tool kept for it (`tools::deferred`).
    let mut rest = trimmed[verb.len()..].trim();
    let kept = if rest.is_empty() { tools::take_deferred(&verb) } else { None };
    if let Some(k) = kept.as_deref() {
        crate::diag::log(&format!("{verb}: kept arguments {k:?}"));
        rest = k;
    }
    let args: Vec<&str> = rest.split_whitespace().collect();

    match verb.as_str() {
        "PT_HELP" | "PT_" | "PT_HELLO" => help(host),
        "PT_LANG" => lang(host, rest),
        "PT_MANUAL" => open_manual(host),

        "PT_ATTACH" | "PT_IMAGE" => {
            let unit = drawing_unit_index(host);
            let layers = layer_names(host);
            let current = match host.system_variable("CLAYER") {
                Some(HostSettingValue::Text(l)) if !l.trim().is_empty() => Some(l),
                _ => None,
            };
            let path = rest.trim_matches('"').to_string();
            host.start_interactive(Box::new(if verb == "PT_IMAGE" {
                tools::AttachDialog::image(path, unit, layers, current)
            } else {
                tools::AttachDialog::new(path, unit, layers, current)
            }));
        }
        "PT_ATTACHPLACE" => {
            if !args.is_empty() {
                attach_place(host, &args);
            }
        }
        "PT_ATTACHAPPLY" => {
            if !args.is_empty() {
                attach_apply(host, &args);
            }
        }
        "PT_LIST" => list(host),
        "PT_FRONT" => {
            let sel = selected_images(host);
            if sel.is_empty() {
                start_pick(host, "PT_FRONTAPPLY", tr!("portare davanti", "bring to the front"));
            } else {
                bring_front(host, &sel);
            }
        }
        "PT_FRONTAPPLY" => {
            if !args.is_empty() {
                let hs = parse_handles(args[0]);
                bring_front(host, &hs);
            }
        }
        "PT_BACK" => {
            let sel = selected_images(host);
            if sel.is_empty() {
                start_pick(host, "PT_BACKAPPLY", tr!("portare dietro", "send behind"));
            } else {
                send_back(host, &sel, true);
            }
        }
        "PT_BACKAPPLY" => {
            if !args.is_empty() {
                let hs = parse_handles(args[0]);
                send_back(host, &hs, true);
            }
        }
        "PT_PURGE" => purge_start(host),
        "PT_PURGEAPPLY" => purge_apply(host),
        "PT_GUIDE" => host.start_interactive(Box::new(tools::GuideDialog::new())),
        "PT_DIAG" => diag_cmd(host, rest),

        // The ribbon menus' own ids run their default (window) form.
        "PT_CLIP" | "PT_CLIP_MENU" => start_clip(host, tools::ClipKind::Keep),
        "PT_CLIPHOLE" | "PT_HOLE_MENU" => start_clip(host, tools::ClipKind::Hole),
        "PT_CUT" | "PT_CUT_MENU" => start_clip(host, tools::ClipKind::Cut),
        "PT_CLIPAPPLY" => {
            if !args.is_empty() {
                clip_apply(host, &args);
            }
        }

        "PT_CLIPPOLY" => start_poly(host, tools::ClipKind::Keep),
        "PT_HOLEPOLY" => start_poly(host, tools::ClipKind::Hole),
        "PT_CUTPOLY" => start_poly(host, tools::ClipKind::Cut),
        "PT_CLIPPL" => start_pline(host, tools::ClipKind::Keep),
        "PT_HOLEPL" => start_pline(host, tools::ClipKind::Hole),
        "PT_CUTPL" => start_pline(host, tools::ClipKind::Cut),
        "PT_CUTLINE" => start_cutline(host, false),
        "PT_SPLITLINE" => start_cutline(host, true),
        "PT_CLIPPOLYAPPLY" => {
            if !args.is_empty() {
                clip_poly_apply(host, &args);
            }
        }

        "PT_UNCLIP" => {
            let sel = selected_images(host);
            if sel.is_empty() {
                start_pick(host, "PT_UNCLIPAPPLY", tr!("togliere il ritaglio", "remove the clip from"));
            } else {
                unclip(host, &sel);
            }
        }
        "PT_UNCLIPAPPLY" => {
            if let Some(t) = args.first() {
                unclip(host, &parse_handles(t));
            }
        }

        "PT_RESIZE" => {
            let images = tools::snapshots(host);
            if images.is_empty() {
                host.push_error(tr!("PT_RESIZE: nel disegno non ci sono immagini raster.", "PT_RESIZE: the drawing has no raster images."));
            } else {
                let pre = single_selected(host);
                host.start_interactive(Box::new(tools::ResizeTool::new(images, pre)));
            }
        }
        "PT_ALIGN" | "PT_ROTATE" => {
            let images = tools::snapshots(host);
            if images.is_empty() {
                host.push_error(&tr!(
                    format!("{verb}: nel disegno non ci sono immagini raster."),
                    format!("{verb}: the drawing has no raster images.")
                ));
            } else {
                let pre = single_selected(host);
                if verb == "PT_ALIGN" {
                    host.start_interactive(Box::new(tools::AlignTool::new(images, pre)));
                } else {
                    host.start_interactive(Box::new(tools::RotateTool::new(images, pre)));
                }
            }
        }
        "PT_ALIGNAPPLY" => {
            if !args.is_empty() {
                align_apply(host, &args);
            }
        }
        "PT_ROTATEAPPLY" => {
            if !args.is_empty() {
                rotate_apply(host, &args);
            }
        }
        "PT_ROTATEDLG" => {
            if !args.is_empty() {
                let h = args.first().and_then(|t| parse_handle(t));
                let (cx, cy) = (num(args.get(1).copied()), num(args.get(2).copied()));
                match (h, cx, cy) {
                    (Some(h), Some(cx), Some(cy)) if fetch(host, h).is_some() => {
                        host.start_interactive(Box::new(tools::RotateDialog::new(h, [cx, cy])))
                    }
                    _ => host.push_error(tr!("Uso: PT_ROTATEDLG <handle> <x> <y>", "Usage: PT_ROTATEDLG <handle> <x> <y>")),
                }
            }
        }
        "PT_SCALEAPPLY" => {
            if !args.is_empty() {
                scale_apply(host, &args);
            }
        }

        "PT_TRANSP" => {
            let images = tools::snapshots(host);
            if images.is_empty() {
                host.push_error(tr!("Nel disegno non ci sono immagini raster.", "The drawing has no raster images."));
            } else {
                let pre = single_selected(host);
                host.start_interactive(Box::new(tools::TranspTool::new(images, pre)));
            }
        }
        "PT_TRANSPPICK" => {
            if !args.is_empty() {
                transp_pick(host, &args);
            }
        }
        "PT_TRANSPAPPLY" => {
            if !args.is_empty() {
                transp_apply(host, &args);
            }
        }
        "PT_TRANSPOFF" => {
            let sel = selected_images(host);
            if sel.is_empty() {
                start_pick(host, "PT_TRANSPOFFAPPLY", tr!("togliere la trasparenza", "remove transparency from"));
            } else {
                transp_off(host, &sel);
            }
        }
        "PT_TRANSPOFFAPPLY" => {
            if let Some(t) = args.first() {
                transp_off(host, &parse_handles(t));
            }
        }

        "PT_APPEARANCE" | "PT_FADE" => {
            let sel = selected_images(host);
            if sel.is_empty() {
                start_pick(host, "PT_APPEARANCEDLG", tr!("regolare l'aspetto di", "adjust the appearance of"));
            } else {
                start_appearance_dialog(host, sel);
            }
        }
        "PT_APPEARANCEDLG" => {
            if let Some(t) = args.first() {
                start_appearance_dialog(host, parse_handles(t));
            }
        }
        "PT_APPEARANCEAPPLY" => {
            if !args.is_empty() {
                appearance_apply(host, &args);
            }
        }

        "PT_HIRES" => {
            let sel = selected_images(host);
            if sel.len() == 1 {
                start_hires_dialog(host, sel[0]);
            } else {
                start_pick(host, "PT_HIRESDLG", tr!("rigenerare ad alta risoluzione", "re-render at high resolution"));
            }
        }
        "PT_HIRESDLG" => {
            if let Some(h) = args.first().and_then(|t| parse_handle(t)) {
                start_hires_dialog(host, h);
            }
        }
        "PT_HIRESAPPLY" => {
            if !args.is_empty() {
                hires_apply(host, &args);
            }
        }

        "PT_SIZE" => {
            let sel = selected_images(host);
            if sel.is_empty() {
                start_pick(host, "PT_SIZEDLG", "ridimensionare");
            } else {
                start_size_dialog(host, sel);
            }
        }
        "PT_SIZEDLG" => {
            if let Some(t) = args.first() {
                start_size_dialog(host, parse_handles(t));
            }
        }
        "PT_SIZEAPPLY" => {
            if !args.is_empty() {
                size_apply(host, &args);
            }
        }

        "PT_PATH" => {
            let sel = selected_images(host);
            if rest.is_empty() {
                if sel.is_empty() {
                    start_pick(host, "PT_PATHDLG", tr!("cambiare il percorso", "change the path of"));
                } else {
                    start_path_dialog(host, sel);
                }
            } else if sel.is_empty() {
                // Chosen from the ribbon with nothing selected: keep the path
                // and ask which image it is for.
                set_pending_path(rest.to_string());
                start_pick(host, "PT_PATHAPPLY", tr!("collegare al nuovo file", "link to the new file"));
            } else {
                relink(host, &sel, rest);
            }
        }
        "PT_PATHDLG" => {
            if let Some(t) = args.first() {
                start_path_dialog(host, parse_handles(t));
            }
        }
        "PT_PATHAPPLY" => {
            if let Some(t) = args.first() {
                match take_pending_path() {
                    Some(p) => relink(host, &parse_handles(t), &p),
                    None => host.push_error(tr!("PT_PATH: nessun file scelto.", "PT_PATH: no file chosen.")),
                }
            }
        }

        "PT_CONVERT" => {
            if rest.is_empty() {
                convert_underlays(host, None, 0.0);
            } else if let Some(d) = num(args.first().copied()).filter(|v| *v >= 72.0 && *v <= 1200.0) {
                let after = rest[args[0].len()..].trim().trim_matches('"');
                let folder = (!after.is_empty()).then(|| Path::new(after));
                convert_underlays(host, folder, d);
            } else {
                convert_underlays(host, Some(Path::new(rest.trim().trim_matches('"'))), 0.0);
            }
        }
        "PT_CONVERTFIND" => {
            // the host's file picker hands over a file in the folder to search
            let p = Path::new(rest.trim().trim_matches('"'));
            let folder = if p.is_dir() { Some(p.to_path_buf()) } else { p.parent().map(Path::to_path_buf) };
            match folder {
                Some(f) if !rest.trim().is_empty() => convert_underlays(host, Some(&f), 0.0),
                _ => host.push_error(tr!("PT_CONVERT: nessuna cartella scelta.", "PT_CONVERT: no folder chosen.")),
            }
        }
        "PT_FIND" => {
            if rest.is_empty() {
                host.start_interactive(Box::new(tools::FindDialog::new()));
            } else {
                find_in_folder(host, Path::new(rest), true);
            }
        }
        "PT_FINDAPPLY" => {
            if let Some(mode) = args.first() {
                match take_pending_path() {
                    Some(p) => find_in_folder(host, Path::new(&p), !mode.eq_ignore_ascii_case("TOP")),
                    None => host.push_error(tr!("PT_FIND: nessuna cartella scelta.", "PT_FIND: no folder chosen.")),
                }
            }
        }

        _ => {
            host.push_error(&tr!(format!("{verb}: comando sconosciuto. Digita PT_HELP per l'elenco."), format!("{verb}: unknown command. Type PT_HELP for the list.")));
        }
    }
    true
}

/// The command summary (PT_HELP, and the manual).
pub fn help_text() -> &'static str {
    tr!(
        "PDF Tools — pagine PDF (anche disegni vettoriali) come immagini nel disegno.\n\
         PT_GUIDE: guida rapida in una finestra.\n\
         PT_MANUAL: manuale d'uso in PDF, nella lingua del programma.\n\
         PT_ATTACH: inserisce una pagina di un PDF (scelta pagina, risoluzione, sfondo trasparente/scuro e rinforzo linee) in dimensioni reali 1:N, a schermo, per larghezza o 1 pixel = 1 unità.\n\
         PT_IMAGE: inserisce un'immagine raster (JPG, PNG, TIFF, BMP, GIF, WebP), dalla scheda Raster.\n\
         PT_HIRES: rigenera un PDF già inserito ad alta risoluzione (anche solo la zona ritagliata) mantenendo posizione, scala e ritaglio.\n\
         PT_CONVERT [dpi] [cartella]: converte i PDF Underlay già nel disegno (es. da AutoCAD) in PDF del plugin, stessa posizione, scala, rotazione e ritaglio; cerca il PDF anche nella cartella del disegno.\n\
         PT_SIZE: scala con un fattore che calcoli tu, oppure larghezza, altezza o DPI.\n\
         PT_RESIZE: scala trascinando un angolo (proporzionale).\n\
         PT_ALIGN: allinea il PDF a due punti (sposta, ruota e scala).\n\
         PT_ROTATE: ruota con il mouse o di un angolo esatto (Invio).\n\
         PT_CUTLINE: taglia con una linea aperta da lato a lato (disegnata a clic o una linea/polilinea esistente) e tiene la parte cliccata.\n\
         PT_SPLITLINE: come PT_CUTLINE, ma separa le due parti in due PDF distinti.\n\
         PT_CLIP / PT_CLIPPOLY / PT_CLIPPL: ritaglia con rettangolo, poligono o polilinea chiusa (tiene l'interno).\n\
         PT_CLIPHOLE / PT_HOLEPOLY / PT_HOLEPL: nasconde l'interno.\n\
         PT_CUT / PT_CUTPOLY / PT_CUTPL: separa l'interno in un nuovo PDF spostabile.\n\
         PT_UNCLIP: toglie il ritaglio.\n\
         PT_TRANSP: rende trasparente un colore cliccato sul PDF (bianco, rosso…), anche con bordi sfumati senza alone, SOLO su quel PDF.\n\
         PT_TRANSPOFF: toglie la trasparenza.\n\
         PT_APPEARANCE (o PT_FADE): regola dissolvenza, contrasto, luminosità e filtri qualità (sfondo scuro mantenendo i colori, rinforzo linee sottili, pulizia scansioni).\n\
         PT_FRONT / PT_BACK: porta il PDF davanti o dietro (per vedere quello sotto attraverso la trasparenza).\n\
         PT_LIST: elenco con percorso, pixel, dimensioni e stato.\n\
         PT_PATH / PT_FIND: cambia il file su disco / cerca in una cartella i file spostati.\n\
         PT_PURGE: sposta in una sottocartella le copie trasparenti/elaborate non usate.\n\
         PT_LANG AUTO|IT|EN|ES|FR|DE|PT: lingua del plugin (AUTO segue Open CAD Studio).\n\
         PT_DIAG ON|OFF: registro diagnostico.",
        "PDF Tools — PDF pages (vector drawings too) as images in the drawing.\n\
         PT_GUIDE: quick guide in a dialog.\n\
         PT_MANUAL: user manual as a PDF, in the program's language.\n\
         PT_ATTACH: insert a PDF page (choose page, resolution, transparent/dark background and thin-line boost) at real size 1:N, on screen, by width or 1 pixel = 1 unit.\n\
         PT_IMAGE: insert a raster image (JPG, PNG, TIFF, BMP, GIF, WebP), from the Raster tab.\n\
         PT_HIRES: re-render an already placed PDF at high resolution (even just the clipped zone) keeping position, scale and clip.\n\
         PT_CONVERT [dpi] [folder]: convert the PDF underlays already in the drawing (e.g. from AutoCAD) into plugin PDFs, same place, scale, rotation and clip; also looks for the PDF in the drawing's folder.\n\
         PT_SIZE: scale by a factor you work out, or to a width, height or DPI.\n\
         PT_RESIZE: scale by dragging a corner (proportional).\n\
         PT_ALIGN: align the PDF to two points (move, turn and scale).\n\
         PT_ROTATE: rotate by mouse or by an exact angle (Enter).\n\
         PT_CUTLINE: cut along an open line from side to side (drawn by clicks, or an existing line/polyline) and keep the part clicked.\n\
         PT_SPLITLINE: like PT_CUTLINE, but split the two parts into two separate PDFs.\n\
         PT_CLIP / PT_CLIPPOLY / PT_CLIPPL: clip with a rectangle, polygon or closed polyline (keeps the inside).\n\
         PT_CLIPHOLE / PT_HOLEPOLY / PT_HOLEPL: hide the inside.\n\
         PT_CUT / PT_CUTPOLY / PT_CUTPL: split the inside off into a new, movable PDF.\n\
         PT_UNCLIP: remove the clip.\n\
         PT_TRANSP: make a colour clicked on the PDF (white, red…) transparent, with soft halo-free edges, on THAT PDF ONLY.\n\
         PT_TRANSPOFF: turn transparency off.\n\
         PT_APPEARANCE (or PT_FADE): adjust fade, contrast, brightness and quality filters (dark viewport keeping hues, thin-line boost, scan cleanup).\n\
         PT_FRONT / PT_BACK: bring the PDF to the front or send it behind (to see the one below through the transparency).\n\
         PT_LIST: list with path, pixels, size and status.\n\
         PT_PATH / PT_FIND: change the file on disk / search a folder for moved files.\n\
         PT_PURGE: move unused transparent/processed copies to a subfolder.\n\
         PT_LANG AUTO|IT|EN|ES|FR|DE|PT: plugin language (AUTO follows Open CAD Studio).\n\
         PT_DIAG ON|OFF: diagnostic log."
    )
}

fn help(host: &mut dyn HostApi) {
    host.push_info(help_text());
}

fn lang(host: &mut dyn HostApi, rest: &str) {
    use crate::i18n::{parse_choice, set_choice, status, Choice};
    if !rest.trim().is_empty() {
        match parse_choice(rest) {
            Some(c) => {
                if let Err(e) = set_choice(c) {
                    host.push_error(&format!("PT_LANG: {e}"));
                    return;
                }
            }
            None => {
                let codes: Vec<&str> = crate::i18n::ALL.iter().map(|l| l.code()).collect();
                host.push_error(&format!("PT_LANG: AUTO | {}", codes.join(" | ")));
                return;
            }
        }
    }
    let (c, l) = status();
    let c = match c {
        Choice::Auto => "AUTO".to_string(),
        Choice::Fixed(l) => l.code().to_ascii_uppercase(),
    };
    host.push_info(&format!(
        "PT_LANG: {c} → {}. {}",
        l.name(),
        tr!(
            "Le etichette della barra cambiano al prossimo avvio di Open CAD Studio.",
            "Ribbon labels change the next time Open CAD Studio starts."
        )
    ));
}

fn single_selected(host: &dyn HostApi) -> Option<Handle> {
    let sel = selected_images(host);
    (sel.len() == 1).then(|| sel[0])
}

fn start_poly(host: &mut dyn HostApi, kind: tools::ClipKind) {
    let images = tools::snapshots(host);
    if images.is_empty() {
        host.push_error(tr!("Nel disegno non ci sono immagini raster.", "The drawing has no raster images."));
        return;
    }
    let pre = single_selected(host);
    host.start_interactive(Box::new(tools::PolyClipTool::new(images, kind, pre)));
}

fn start_pline(host: &mut dyn HostApi, kind: tools::ClipKind) {
    let images = tools::snapshots(host);
    if images.is_empty() {
        host.push_error(tr!("Nel disegno non ci sono immagini raster.", "The drawing has no raster images."));
        return;
    }
    let shapes = closed_shapes(host);
    if shapes.is_empty() {
        host.push_error(&tr!(
            format!(
                "{}: nel disegno non ci sono polilinee chiuse, cerchi o ellissi da usare come contorno.",
                kind.pline_name()
            ),
            format!("{}: the drawing has no closed polylines, circles or ellipses to use as an outline.", kind.pline_name())
        ));
        return;
    }
    // Preselected image + outline: apply straight away.
    let sel = host.selection();
    let img = sel.iter().find(|h| images.iter().any(|s| s.handle == **h)).copied();
    let shape = sel.iter().find_map(|h| shapes.iter().find(|(sh, _)| sh == h));
    if let (Some(img), Some((_, ring))) = (img, shape) {
        set_pending_poly(ring.clone());
        clip_poly_apply(host, &[&hex(img), kind.keyword()]);
        return;
    }
    let pre = single_selected(host);
    host.start_interactive(Box::new(tools::PlineClipTool::new(images, shapes, kind, pre)));
}

/// `PT_CUTLINE` (keep one side) / `PT_SPLITLINE` (two pictures): cut a PDF
/// along an open line drawn by clicks or already in the drawing.
fn start_cutline(host: &mut dyn HostApi, split: bool) {
    let images = tools::snapshots(host);
    if images.is_empty() {
        host.push_error(tr!("Nel disegno non ci sono PDF o immagini.", "The drawing has no PDFs or images."));
        return;
    }
    let lines = open_lines(host);
    let pre = single_selected(host);
    host.start_interactive(Box::new(tools::CutLineTool::new(images, lines, split, pre)));
}

fn start_pick(host: &mut dyn HostApi, verb: &'static str, what: &'static str) {
    let images = tools::snapshots(host);
    if images.is_empty() {
        host.push_error(tr!("Nel disegno non ci sono immagini raster.", "The drawing has no raster images."));
        return;
    }
    host.start_interactive(Box::new(tools::PickTool::new(images, verb, what)));
}

fn start_clip(host: &mut dyn HostApi, kind: tools::ClipKind) {
    let images = tools::snapshots(host);
    if images.is_empty() {
        host.push_error(tr!("Nel disegno non ci sono immagini raster.", "The drawing has no raster images."));
        return;
    }
    let pre = single_selected(host);
    host.start_interactive(Box::new(tools::ClipTool::new(images, kind, pre)));
}

fn start_size_dialog(host: &mut dyn HostApi, handles: Vec<Handle>) {
    let first = handles.iter().find_map(|h| fetch(host, *h));
    let Some(first) = first else {
        host.push_error(tr!("PT_SIZE: nessuna immagine raster valida.", "PT_SIZE: no valid raster image."));
        return;
    };
    host.start_interactive(Box::new(tools::SizeDialog::new(handles, &first)));
}

fn start_path_dialog(host: &mut dyn HostApi, handles: Vec<Handle>) {
    let Some(first) = handles.iter().find_map(|h| fetch(host, *h)) else {
        host.push_error(tr!("PT_PATH: nessuna immagine raster valida.", "PT_PATH: no valid raster image."));
        return;
    };
    let found = resolve(&first.file_path, dwg_dir(host).as_deref()).is_some();
    host.start_interactive(Box::new(tools::PathDialog::new(handles, first.file_path.clone(), found)));
}

// ── PT_ATTACH ───────────────────────────────────────────────────────────────

/// `INSUNITS` → index into `tools::UNITS` (mm, cm, m, inches); mm when unknown.
fn drawing_unit_index(host: &dyn HostApi) -> usize {
    let code = match host.system_variable("INSUNITS") {
        Some(HostSettingValue::Number(n)) => n as i64,
        Some(HostSettingValue::Text(t)) => t.trim().parse().unwrap_or(0),
        _ => 0,
    };
    match code {
        5 => 1, // centimetres
        6 => 2, // metres
        1 => 3, // inches
        _ => 0, // millimetres
    }
}

/// `PT_ATTACHPLACE SCREEN|WIDTH|DPI|PIXEL <width> <dpi> MM|CM|M|IN` — after
/// the dialog: check the chosen file and start placing it.
fn attach_place(host: &mut dyn HostApi, args: &[&str]) {
    let Some(path) = take_pending_path() else {
        host.push_error(tr!("PT_ATTACH: nessun file scelto.", "PT_ATTACH: no file chosen."));
        return;
    };
    if !Path::new(&path).is_file() {
        host.push_error(&tr!(format!("PT_ATTACH: il file \"{path}\" non esiste."), format!("PT_ATTACH: the file \"{path}\" does not exist.")));
        return;
    }
    // A PDF page becomes a PNG of its own (a new file for every insertion,
    // so each PDF on the drawing can be clipped and made transparent alone).
    let page = num(args.get(5).copied()).filter(|p| *p >= 1.0).map(|p| p as usize).unwrap_or(1);
    let rdpi = num(args.get(6).copied()).filter(|d| *d > 0.0).unwrap_or(0.0);
    let style = PdfStyle::parse(args.get(7).copied().unwrap_or("WHITE"));
    let boost = args.get(8).is_some_and(|v| *v == "1" || v.eq_ignore_ascii_case("BOOST"));
    let interp = args.get(9).is_some_and(|v| *v == "1" || v.eq_ignore_ascii_case("INTERP"));
    let mut pdf_note = String::new();
    let mut pdf_dpi = None;
    let mut want_transp = false;
    let path = if is_pdf(&path) {
        let out_path = crate::pixels::page_copy_path(Path::new(&path), page);
        match pdf_to_image_opts(host, Path::new(&path), &out_path, page, rdpi, [0.0, 0.0, 1.0, 1.0], style, boost, interp) {
            Ok((out, dpi, _, _, has_alpha)) => {
                let name = file_name_only(&out).to_string();
                pdf_note = tr!(
                    format!(" Dal PDF (pagina {page}): {name}, {} DPI.", fmt_len(dpi)),
                    format!(" From the PDF (page {page}): {name}, {} DPI.", fmt_len(dpi))
                );
                pdf_dpi = Some(dpi);
                want_transp = has_alpha || style.is_transparent();
                out
            }
            Err(e) => {
                host.push_error(&tr!(
                    format!("PT_ATTACH: impossibile leggere il PDF \"{}\": {e}.", file_name_only(&path)),
                    format!("PT_ATTACH: cannot read the PDF \"{}\": {e}.", file_name_only(&path))
                ));
                return;
            }
        }
    } else {
        path
    };
    set_pending_transp(want_transp);
    let p = Path::new(&path);
    let (w, h) = match imgsize::read_dims(p) {
        Ok(d) if d.0 > 0 && d.1 > 0 => d,
        _ => {
            host.push_error(&tr!(
                format!(
                    "PT_ATTACH: \"{}\" non è un'immagine GIF, JPG, PNG, BMP, TIFF o WebP leggibile.",
                    file_name_only(&path)
                ),
                format!("PT_ATTACH: \"{}\" is not a readable GIF, JPG, PNG, BMP, TIFF or WebP image.", file_name_only(&path))
            ));
            return;
        }
    };
    let mode = args[0].to_ascii_uppercase();
    let width = num(args.get(1).copied());
    // a PDF page: its rendering resolution gives the paper size
    let dpi = pdf_dpi.or(num(args.get(2).copied()));
    let unit = args.get(3).copied().unwrap_or("MM");
    // map scale 1:N, for DPI mode (a map at 1:2000 printed at 300 DPI)
    let map_scale = num(args.get(4).copied()).filter(|k| *k > 0.0).unwrap_or(1.0);
    let px = match mode.as_str() {
        "SCREEN" => None,
        "PIXEL" => Some(1.0),
        "WIDTH" => match width {
            Some(v) if v > 0.0 => Some(v / w as f64),
            _ => {
                host.push_error(tr!("PT_ATTACH: indica una larghezza maggiore di zero.", "PT_ATTACH: enter a width greater than zero."));
                return;
            }
        },
        "DPI" => match (dpi, geom::units_per_inch(unit)) {
            (Some(d), Some(upi)) if d > 0.0 => Some(upi / d * map_scale),
            _ => {
                host.push_error(tr!("PT_ATTACH: indica un valore DPI maggiore di zero.", "PT_ATTACH: enter a DPI value greater than zero."));
                return;
            }
        },
        _ => {
            host.push_error(tr!("Uso: PT_ATTACHPLACE SCREEN|WIDTH|DPI|PIXEL <larghezza> <dpi> MM|CM|M|IN", "Usage: PT_ATTACHPLACE SCREEN|WIDTH|DPI|PIXEL <width> <dpi> MM|CM|M|IN"));
            return;
        }
    };
    if let Some(px) = px {
        let (name, ww, hh) = (file_name_only(&path), fmt_len(w as f64 * px), fmt_len(h as f64 * px));
        host.push_info(&tr!(
            format!("PT_ATTACH: {name} — {w}×{h} px, {ww} × {hh} unità.{pdf_note}"),
            format!("PT_ATTACH: {name} — {w}×{h} px, {ww} × {hh} units.{pdf_note}")
        ));
    } else if !pdf_note.is_empty() {
        host.push_info(&format!("PT_ATTACH:{pdf_note}"));
    }
    host.start_interactive(Box::new(tools::AttachTool::new(path, w, h, px)));
}

/// `PT_ATTACHAPPLY <x> <y> <z> <pixel_size>` — insert the pending file with
/// its bottom-left corner at x,y,z.
fn attach_apply(host: &mut dyn HostApi, args: &[&str]) {
    let vals: Option<Vec<f64>> = (0..4).map(|i| num(args.get(i).copied())).collect();
    let (Some(v), Some(path)) = (vals, take_pending_path()) else {
        host.push_error(tr!("Uso: PT_ATTACHAPPLY <x> <y> <z> <dimensione_pixel> (dopo la scelta del file)", "Usage: PT_ATTACHAPPLY <x> <y> <z> <pixel_size> (after choosing the file)"));
        return;
    };
    let px = v[3];
    if !valid_factor(px) {
        host.push_error(tr!("PT_ATTACH: dimensione non valida.", "PT_ATTACH: invalid size."));
        return;
    }
    let (w, h) = match imgsize::read_dims(Path::new(&path)) {
        Ok(d) => d,
        Err(e) => {
            host.push_error(&tr!(format!("PT_ATTACH: impossibile leggere \"{path}\": {e}"), format!("PT_ATTACH: cannot read \"{path}\": {e}")));
            return;
        }
    };
    let mut img = RasterImage::new(&path, Vector3::new(v[0], v[1], v[2]), w as f64, h as f64);
    img.u_vector = Vector3::new(px, 0.0, 0.0);
    img.v_vector = Vector3::new(0.0, px, 0.0);
    if take_pending_transp() {
        img.flags |= ImageDisplayFlags::TRANSPARENCY_ON;
    }
    host.begin_undo_group("PT_ATTACH");
    let mut created = false;
    let mut assigned = false;
    if let Some((name, create)) = take_pending_layer() {
        let exists = host.document().layers.get(&name).is_some();
        if create && !exists {
            let config = ocs_plugin_api::host::LayerConfig {
                name: name.clone(),
                color: Some(codec::types::Color::Index(7)),
                ..Default::default()
            };
            created = host.add_layer(config).is_some();
            if !created {
                host.push_error(&tr!(
                    format!("PT_ATTACH: impossibile creare il layer \"{name}\"; l'immagine va sul layer corrente."),
                    format!("PT_ATTACH: cannot create layer \"{name}\"; the image goes on the current layer.")
                ));
            }
        }
        if exists || created {
            img.common.layer = name;
            assigned = true;
        }
    }
    if !assigned {
        if let Some(HostSettingValue::Text(layer)) = host.system_variable("CLAYER") {
            if !layer.trim().is_empty() {
                img.common.layer = layer;
            }
        }
    }
    let handle = host.add_entity(EntityType::RasterImage(img));
    host.end_undo_group();
    if handle.is_null() {
        let name = file_name_only(&path);
        host.push_error(&tr!(
            format!("PT_ATTACH: il CAD non è riuscito a inserire \"{name}\" (file non leggibile o layer bloccato)."),
            format!("PT_ATTACH: the CAD could not insert \"{name}\" (unreadable file or locked layer).")
        ));
        return;
    }
    host.set_dirty();
    // a scan goes behind the lines already drawn
    let behind = send_back(host, &[handle], false);
    let _ = host.set_selection(&[handle]);
    let (name, ww, hh) = (file_name_only(&path), fmt_len(w as f64 * px), fmt_len(h as f64 * px));
    let layer = host
        .document()
        .get_entity(handle)
        .map(|e| e.common().layer.clone())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| "0".into());
    host.push_info(&tr!(
        format!(
            "PT_ATTACH: inserita {name} ({w}×{h} px, {ww} × {hh} unità) sul layer {layer}{new}{back}.",
            new = if created { " (creato)" } else { "" },
            back = if behind { ", dietro al disegno" } else { "" }
        ),
        format!(
            "PT_ATTACH: inserted {name} ({w}×{h} px, {ww} × {hh} units) on layer {layer}{new}{back}.",
            new = if created { " (new)" } else { "" },
            back = if behind { ", behind the drawing" } else { "" }
        )
    ));
}

// ── PDF, draw order, clean-up, diagnostics ──────────────────────────────────

pub fn is_pdf(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Visual appearance chosen when rasterising a PDF page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfStyle {
    /// Transparent background + HSL lightness inversion keeping hues (best on dark CAD viewport).
    DarkTransp,
    /// Transparent background, original colours.
    Transp,
    /// Classic opaque white sheet, original colours.
    White,
}

impl PdfStyle {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_uppercase().as_str() {
            "DARK" | "DARK_TRANSP" => PdfStyle::DarkTransp,
            "TRANSP" | "TRANSPARENT" => PdfStyle::Transp,
            _ => PdfStyle::White,
        }
    }
    pub fn is_transparent(self) -> bool {
        matches!(self, PdfStyle::DarkTransp | PdfStyle::Transp)
    }
}

/// Render page `page` (1-based) of a PDF at `dpi` (0 = automatic) into a new
/// PNG next to it, `<name>_p<page>-<n>.png`. Returns the PNG path, the
/// resolution used, the page size in points, and the pixel size.
fn pdf_to_image(host: &mut dyn HostApi, pdf: &Path, page: usize, dpi: f64) -> Result<(String, f64, (f64, f64), (u32, u32)), String> {
    let out = crate::pixels::page_copy_path(pdf, page);
    let (path, dpi, page_pt, dims, _) =
        pdf_to_image_opts(host, pdf, &out, page, dpi, [0.0, 0.0, 1.0, 1.0], PdfStyle::White, false, false)?;
    Ok((path, dpi, page_pt, dims))
}

/// Full-featured PDF rasterisation with transparent background, dark-viewport
/// hue-preserving inversion, thin-line boost, interpolation control and
/// optional sub-region cropping.
#[allow(clippy::too_many_arguments)]
fn pdf_to_image_opts(
    host: &mut dyn HostApi,
    pdf: &Path,
    out: &Path,
    page: usize,
    dpi: f64,
    region_uv: [f64; 4],
    style: PdfStyle,
    boost_lines: bool,
    force_interp: bool,
) -> Result<(String, f64, (f64, f64), (u32, u32), bool), String> {
    let (path, dpi, page_pt, dims, has_alpha, _) =
        pdf_to_image_region(host, pdf, out, page, dpi, region_uv, style, boost_lines, force_interp)?;
    Ok((path, dpi, page_pt, dims, has_alpha))
}

#[allow(clippy::too_many_arguments)]
fn pdf_to_image_region(
    host: &mut dyn HostApi,
    pdf: &Path,
    out: &Path,
    page: usize,
    dpi: f64,
    region_uv: [f64; 4],
    style: PdfStyle,
    boost_lines: bool,
    force_interp: bool,
) -> Result<(String, f64, (f64, f64), (u32, u32), bool, [f64; 4]), String> {
    let data = std::fs::read(pdf).map_err(|e| e.to_string())?;
    let dpi = if dpi > 0.0 { dpi } else { crate::render::auto_dpi(&data) };
    host.push_info(&tr!(
        format!("PDF: lettura della pagina {page} di {} a {} DPI, attendere…", file_name_only(&pdf.to_string_lossy()), fmt_len(dpi)),
        format!("PDF: reading page {page} of {} at {} DPI, please wait…", file_name_only(&pdf.to_string_lossy()), fmt_len(dpi))
    ));
    let opts = crate::render::RenderOptions {
        transparent_bg: style.is_transparent(),
        hinting: true,
        force_image_interpolation: force_interp,
    };
    let mut r = crate::render::render_page_region(&data, page.saturating_sub(1), dpi, region_uv, opts)?;
    drop(data);
    let mut pic = crate::pixels::Rgba { w: r.w, h: r.h, px: &mut r.rgba };
    if style.is_transparent() {
        crate::pixels::strip_opaque_white_sheet(&mut pic);
        crate::pixels::soften_hatches_for_mipmaps(&mut pic);
    }
    if style == PdfStyle::DarkTransp {
        crate::pixels::invert_for_dark_bg(&mut pic);
    }
    if boost_lines {
        crate::pixels::boost_thin_lines(&mut pic);
    }
    if style.is_transparent() {
        crate::pixels::bleed_transparent_rgb(&mut pic, 2);
    }
    let has_alpha = r.rgba.chunks_exact(4).any(|c| c[3] < 255);
    crate::diag::log(&format!(
        "PDF {} p{page}: {}x{} at {} dpi (style={style:?}, boost={boost_lines}, alpha={has_alpha})",
        pdf.display(),
        r.w,
        r.h,
        r.dpi
    ));
    let grey = !has_alpha && r.rgba.chunks_exact(4).all(|c| c[0] == c[1] && c[1] == c[2]);
    if grey {
        let l: Vec<u8> = r.rgba.chunks_exact(4).map(|c| c[0]).collect();
        save_png_as(host, out, r.w, r.h, &l, image::ExtendedColorType::L8)?;
    } else {
        save_png(host, out, r.w, r.h, &r.rgba)?;
    }
    Ok((out.to_string_lossy().into_owned(), r.dpi, r.page_pt, (r.w, r.h), has_alpha, r.region_uv))
}

/// Put images in front of everything else (the host's `DRAWORDER FRONT`),
/// e.g. a PDF with a transparent background over another one.
fn bring_front(host: &mut dyn HostApi, handles: &[Handle]) {
    if handles.is_empty() {
        return;
    }
    let before = host.selection();
    let ok = host.set_selection(handles).is_ok() && host.execute_command("DRAWORDER FRONT");
    let _ = host.set_selection(&before);
    if ok {
        host.push_info(&tr!(
            format!("PT_FRONT: {} PDF/immagine/i portati davanti.", handles.len()),
            format!("PT_FRONT: {} PDF(s)/image(s) brought to the front.", handles.len())
        ));
    } else {
        host.push_error(tr!(
            "PT_FRONT: Open CAD Studio non ha accettato DRAWORDER. Seleziona il PDF e usa DRAWORDER › Davanti.",
            "PT_FRONT: Open CAD Studio did not accept DRAWORDER. Select the PDF and use DRAWORDER › Front."
        ));
    }
}

/// Put images behind everything else (the host's `DRAWORDER BACK` on them),
/// keeping the selection as it was. `report`: say so on the command line.
fn send_back(host: &mut dyn HostApi, handles: &[Handle], report: bool) -> bool {
    if handles.is_empty() {
        return false;
    }
    let before = host.selection();
    let ok = host.set_selection(handles).is_ok() && host.execute_command("DRAWORDER BACK");
    let _ = host.set_selection(&before);
    if report {
        if ok {
            host.push_info(&tr!(
                format!("PT_BACK: {} immagine/i portate dietro al disegno.", handles.len()),
                format!("PT_BACK: {} image(s) sent behind the drawing.", handles.len())
            ));
        } else {
            host.push_error(tr!(
                "PT_BACK: Open CAD Studio non ha accettato DRAWORDER (forse i comandi da script sono disattivati, SCRIPTCOMMANDS). Seleziona l'immagine e usa DRAWORDER › Dietro.",
                "PT_BACK: Open CAD Studio did not accept DRAWORDER (scripted commands may be off, SCRIPTCOMMANDS). Select the image and use DRAWORDER › Back."
            ));
        }
    }
    ok
}

/// Copies left by PT_TRANSP that no image of this drawing uses, waiting for
/// PT_PURGEAPPLY.
static PURGE_LIST: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// `<stem>_trasp-<n>.png` files in the folders of this drawing's images
/// that none of its images uses.
pub fn unused_copies(host: &dyn HostApi) -> Vec<PathBuf> {
    let dir = dwg_dir(host);
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").replace("\\.\\", "\\").to_lowercase();
    let mut used = std::collections::HashSet::new();
    let mut folders = std::collections::BTreeSet::new();
    for img in all_images(host) {
        if let Some(p) = resolve(&img.file_path, dir.as_deref()) {
            used.insert(norm(&p));
            if let Some(f) = p.parent() {
                folders.insert(f.to_path_buf());
            }
        }
    }
    let mut out = Vec::new();
    for f in folders {
        let Ok(rd) = std::fs::read_dir(&f) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let is_copy = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png"))
                && p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| crate::pixels::base_stem(s) != s);
            if is_copy && p.is_file() && !used.contains(&norm(&p)) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn purge_start(host: &mut dyn HostApi) {
    let list = unused_copies(host);
    if list.is_empty() {
        host.push_info(tr!(
            "PT_PURGE: nessuna copia trasparente inutilizzata nelle cartelle delle immagini di questo disegno.",
            "PT_PURGE: no unused transparent copies in the folders of this drawing's images."
        ));
        return;
    }
    let names: Vec<String> = list.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    *PURGE_LIST.lock().unwrap_or_else(|e| e.into_inner()) = list;
    host.start_interactive(Box::new(tools::PurgeDialog::new(names)));
}

/// Move the listed copies into a `_trasp-non-usate` subfolder (not deleted:
/// another drawing may still use one).
fn purge_apply(host: &mut dyn HostApi) {
    let list = std::mem::take(&mut *PURGE_LIST.lock().unwrap_or_else(|e| e.into_inner()));
    if list.is_empty() {
        return;
    }
    let (mut moved, mut failed) = (0, Vec::new());
    let mut where_to = std::collections::BTreeSet::new();
    for p in &list {
        let Some(dir) = p.parent() else { continue };
        let bin = dir.join("_trasp-non-usate");
        let Some(name) = p.file_name() else { continue };
        let ok = std::fs::create_dir_all(&bin).is_ok() && std::fs::rename(p, bin.join(name)).is_ok();
        if ok {
            moved += 1;
            where_to.insert(bin.to_string_lossy().into_owned());
        } else {
            failed.push(file_name_only(&p.to_string_lossy()).to_string());
        }
    }
    let folders = where_to.into_iter().collect::<Vec<_>>().join(", ");
    if moved > 0 {
        host.push_info(&tr!(
            format!("PT_PURGE: {moved} copie spostate in {folders}. Controlla che nessun altro disegno le usi, poi puoi cancellare la cartella."),
            format!("PT_PURGE: {moved} copies moved to {folders}. Check that no other drawing uses them, then you can delete the folder.")
        ));
    }
    if !failed.is_empty() {
        host.push_error(&tr!(
            format!("PT_PURGE: non spostate (in uso o protette): {}.", failed.join(", ")),
            format!("PT_PURGE: not moved (in use or protected): {}.", failed.join(", "))
        ));
    }
}

fn diag_cmd(host: &mut dyn HostApi, arg: &str) {
    let path = crate::diag::path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let want = match arg.trim().to_ascii_uppercase().as_str() {
        "" => None,
        "ON" | "SI" | "SÌ" | "1" => Some(true),
        "OFF" | "NO" | "0" => Some(false),
        _ => {
            host.push_error(tr!("Uso: PT_DIAG ON | OFF", "Usage: PT_DIAG ON | OFF"));
            return;
        }
    };
    if let Some(on) = want {
        if let Err(e) = crate::diag::set_enabled(on) {
            host.push_error(&format!("PT_DIAG: {e}"));
            return;
        }
    }
    let on = crate::diag::enabled();
    host.push_info(&if on {
        tr!(format!("PT_DIAG: registro diagnostico ATTIVO, in {path}."), format!("PT_DIAG: diagnostic log ON, in {path}."))
    } else {
        tr!(
            "PT_DIAG: registro diagnostico spento (PT_DIAG ON per attivarlo).".to_string(),
            "PT_DIAG: diagnostic log off (PT_DIAG ON to turn it on).".to_string()
        )
    });
}

// ── PT_TRANSP ───────────────────────────────────────────────────────────────

/// The last picture decoded, so picking a colour and applying it decode the
/// file once: (path, modified time, width, height, RGBA8 pixels).
type Decoded = (PathBuf, Option<std::time::SystemTime>, u32, u32, Vec<u8>);
static DECODED: Mutex<Option<Decoded>> = Mutex::new(None);

/// RGBA8 pixels of the file behind an image entity. `keep`: leave a copy in
/// the cache for the next step (picking keeps it, applying takes it — a scan
/// of 70 megapixels is 280 MB, not worth holding twice).
fn decode_rgba(path: &Path, keep: bool) -> Result<(u32, u32, Vec<u8>), String> {
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    {
        let mut cache = DECODED.lock().unwrap_or_else(|e| e.into_inner());
        let hit = cache.as_ref().is_some_and(|(p, t, ..)| p == path && *t == mtime);
        if hit {
            if keep {
                let (_, _, w, h, px) = cache.as_ref().expect("hit");
                return Ok((*w, *h, px.clone()));
            }
            let (_, _, w, h, px) = cache.take().expect("hit");
            return Ok((w, h, px));
        }
        *cache = None;
    }
    let rgba = image::open(path).map_err(|e| e.to_string())?.to_rgba8();
    let (w, h) = rgba.dimensions();
    let px = rgba.into_raw();
    if keep {
        *DECODED.lock().unwrap_or_else(|e| e.into_inner()) = Some((path.to_path_buf(), mtime, w, h, px.clone()));
    }
    Ok((w, h, px))
}

/// A writer that, while a large PNG is being written, pings the host every
/// few seconds: the host gives up on a plugin call that stays silent for
/// 30 seconds, and any request from the plugin restarts that clock.
struct Heartbeat<'b, 'h, W: std::io::Write> {
    inner: W,
    host: &'b mut (dyn HostApi + 'h),
    last: std::time::Instant,
}

impl<W: std::io::Write> std::io::Write for Heartbeat<'_, '_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.last.elapsed() >= std::time::Duration::from_secs(3) {
            let _ = self.host.selection();
            self.last = std::time::Instant::now();
        }
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Save RGBA8 pixels as a PNG, with fast compression (a 70-megapixel scan
/// takes seconds instead of minutes) and the host kept informed.
fn save_png(host: &mut dyn HostApi, out: &Path, w: u32, h: u32, px: &[u8]) -> Result<(), String> {
    save_png_as(host, out, w, h, px, image::ExtendedColorType::Rgba8)
}

/// [`save_png`] for any colour layout (`L8` for greyscale pictures).
fn save_png_as(
    host: &mut dyn HostApi,
    out: &Path,
    w: u32,
    h: u32,
    px: &[u8],
    colour: image::ExtendedColorType,
) -> Result<(), String> {
    use image::ImageEncoder;
    let file = std::fs::File::create(out).map_err(|e| e.to_string())?;
    let mut writer = Heartbeat { inner: std::io::BufWriter::with_capacity(1 << 20, file), host, last: std::time::Instant::now() };
    let result = image::codecs::png::PngEncoder::new_with_quality(
        &mut writer,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Up,
    )
    .write_image(px, w, h, colour)
    .map_err(|e| e.to_string())
    .and_then(|_| std::io::Write::flush(&mut writer).map_err(|e| e.to_string()));
    if result.is_err() {
        let _ = std::fs::remove_file(out);
    }
    result
}

/// The image entity and the file it shows, or an error already reported.
fn transp_source(host: &mut dyn HostApi, h: Handle) -> Option<(RasterImage, PathBuf)> {
    let Some(img) = fetch(host, h) else {
        host.push_error(tr!("PT_TRANSP: l'entità non è un'immagine raster.", "PT_TRANSP: the entity is not a raster image."));
        return None;
    };
    match resolve(&img.file_path, dwg_dir(host).as_deref()) {
        Some(p) => Some((img, p)),
        None => {
            let path = img.file_path.clone();
            crate::diag::log(&format!("  file not found: {path:?}"));
            host.push_error(&tr!(
                format!("PT_TRANSP: file non trovato: \"{path}\". Ricollegalo prima con PT_PATH o PT_FIND."),
                format!("PT_TRANSP: file not found: \"{path}\". Relink it first with PT_PATH or PT_FIND.")
            ));
            None
        }
    }
}

fn decode_or_report(host: &mut dyn HostApi, path: &Path, keep: bool) -> Option<(u32, u32, Vec<u8>)> {
    match decode_rgba(path, keep) {
        Ok(d) => Some(d),
        Err(e) => {
            crate::diag::log(&format!("  decode error: {e}"));
            let name = file_name_only(&path.to_string_lossy()).to_string();
            host.push_error(&tr!(
                format!("PT_TRANSP: impossibile leggere \"{name}\": {e}"),
                format!("PT_TRANSP: cannot read \"{name}\": {e}")
            ));
            None
        }
    }
}

/// `PT_TRANSPPICK <handle> <a> <b>` — frame pixel coordinates of the click:
/// read the colour there and open the tolerance dialog.
fn transp_pick(host: &mut dyn HostApi, args: &[&str]) {
    let (Some(h), Some(a), Some(b)) =
        (args.first().and_then(|t| parse_handle(t)), num(args.get(1).copied()), num(args.get(2).copied()))
    else {
        host.push_error(tr!("Uso: PT_TRANSPPICK <handle> <x_px> <y_px>", "Usage: PT_TRANSPPICK <handle> <x_px> <y_px>"));
        return;
    };
    crate::diag::log(&format!("PT_TRANSPPICK {args:?}"));
    let Some((img, path)) = transp_source(host, h) else { return };
    let Some((w, hh, mut px)) = decode_or_report(host, &path, true) else { return };
    crate::diag::log(&format!("  decoded {w}x{hh} from {}", path.display()));
    let Some((x, y)) = crate::pixels::file_pixel(a, b, img.size.x, img.size.y, w, hh) else {
        host.push_error(tr!("PT_TRANSP: il punto è fuori dall'immagine.", "PT_TRANSP: the point is outside the image."));
        return;
    };
    let pic = crate::pixels::Rgba { w, h: hh, px: &mut px };
    let c = pic.get(x, y);
    if c[3] == 0 {
        host.push_error(tr!(
            "PT_TRANSP: in quel punto l'immagine è già trasparente.",
            "PT_TRANSP: the image is already transparent at that point."
        ));
        return;
    }
    let lossy = matches!(
        path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
        Some("jpg" | "jpeg" | "jpe" | "webp")
    );
    let layer = if img.common.layer.is_empty() { "0".to_string() } else { img.common.layer.clone() };
    let ink = layer_rgb(host, &layer);
    crate::diag::log(&format!("  pixel ({x},{y}) = {c:?}; layer {layer} {ink:?}; opening the dialog"));
    host.start_interactive(Box::new(tools::TranspDialog::new(h, x, y, [c[0], c[1], c[2]], lossy, layer, ink)));
}

/// `PT_TRANSPAPPLY <handle> <x> <y> <tolerance_%> ALL|AREA [TINT|SOFT]` — file
/// pixel coordinates of the chosen colour. `TINT`: everything else takes the
/// colour of the image's layer, with soft edges (`pixels::tint_soft`).
/// `SOFT`: decontaminate the anti-aliased fringe (`pixels::make_transparent_soft`)
/// so lines keep their colours without a white halo.
fn transp_apply(host: &mut dyn HostApi, args: &[&str]) {
    let usage = tr!(
        "Uso: PT_TRANSPAPPLY <handle> <x> <y> <tolleranza_%> ALL|AREA [TINT|SOFT]",
        "Usage: PT_TRANSPAPPLY <handle> <x> <y> <tolerance_%> ALL|AREA [TINT|SOFT]"
    );
    let h = args.first().and_then(|t| parse_handle(t));
    let (x, y, tol) = (num(args.get(1).copied()), num(args.get(2).copied()), num(args.get(3).copied()));
    let (Some(h), Some(x), Some(y), Some(tol)) = (h, x, y, tol) else {
        host.push_error(usage);
        return;
    };
    let area = args.get(4).is_some_and(|m| m.eq_ignore_ascii_case("AREA"));
    let extra: Vec<&str> = args.iter().skip(5).copied().collect();
    let tint = extra.iter().any(|m| m.eq_ignore_ascii_case("TINT"));
    let soft = extra.iter().any(|m| m.eq_ignore_ascii_case("SOFT"));
    let hatch = extra.iter().any(|m| m.eq_ignore_ascii_case("HATCH"));
    let dark = extra.iter().any(|m| m.eq_ignore_ascii_case("DARK"));
    crate::diag::log(&format!("PT_TRANSPAPPLY {args:?}"));
    let Some((img, path)) = transp_source(host, h) else { return };
    let layer = if img.common.layer.is_empty() { "0".to_string() } else { img.common.layer.clone() };
    let ink = layer_rgb(host, &layer);
    let big = |w: u32, h: u32| w as u64 * h as u64 >= 8_000_000;
    let Some((w, hh, mut px)) = decode_or_report(host, &path, false) else { return };
    if x < 0.0 || y < 0.0 || x >= w as f64 || y >= hh as f64 {
        host.push_error(tr!("PT_TRANSP: il punto è fuori dall'immagine.", "PT_TRANSP: the point is outside the image."));
        return;
    }
    let (x, y) = (x as u32, y as u32);
    let mut pic = crate::pixels::Rgba { w, h: hh, px: &mut px };
    let c = pic.get(x, y);
    let key = [c[0], c[1], c[2]];
    let tol8 = crate::pixels::tol_from_percent(tol);
    let changed = if tint {
        crate::pixels::tint_soft(&mut pic, key, tol8, ink)
    } else if soft {
        crate::pixels::make_transparent_soft(&mut pic, key, tol8, area.then_some((x, y)))
    } else {
        let n = crate::pixels::make_transparent(&mut pic, key, tol8, area.then_some((x, y)));
        if n > 0 {
            crate::pixels::bleed_transparent_rgb(&mut pic, 2);
        }
        n
    };
    if changed > 0 && !tint {
        if hatch && !area {
            crate::pixels::soften_hatches_for_mipmaps(&mut pic);
        }
        if dark {
            crate::pixels::invert_for_dark_bg(&mut pic);
            crate::pixels::bleed_transparent_rgb(&mut pic, 2);
        }
    }
    crate::diag::log(&format!("  {w}x{hh}: {changed} pixels close to {key:?}"));
    if changed == 0 {
        host.push_info(tr!(
            "PT_TRANSP: nessun pixel di quel colore da rendere trasparente.",
            "PT_TRANSP: no pixels of that colour to make transparent."
        ));
        return;
    }
    let out = crate::pixels::transparent_copy_path(&path);
    if big(w, hh) {
        let mpx = w as f64 * hh as f64 / 1e6;
        host.push_info(&tr!(
            format!("PT_TRANSP: salvataggio della copia PNG ({w}×{hh} px, {mpx:.0} megapixel), attendere…"),
            format!("PT_TRANSP: saving the PNG copy ({w}×{hh} px, {mpx:.0} megapixels), please wait…")
        ));
    }
    crate::diag::log(&format!("  saving {}", out.display()));
    let saved = save_png(host, &out, w, hh, &px);
    drop(px);
    crate::diag::log(&format!("  saved: {saved:?}"));
    if let Err(e) = saved {
        let dir = out.parent().map(|d| d.display().to_string()).unwrap_or_default();
        host.push_error(&tr!(
            format!("PT_TRANSP: impossibile salvare la copia trasparente in \"{dir}\": {e}"),
            format!("PT_TRANSP: cannot save the transparent copy in \"{dir}\": {e}")
        ));
        return;
    }
    let out_s = out.to_string_lossy().to_string();
    // only the chosen PDF: other images showing the same file keep theirs
    let groups = groups_for(host, Some(&[h]))
        .into_iter()
        .map(|mut g| {
            g.images.retain(|i| i.common.handle == h);
            g
        })
        .collect::<Vec<_>>();
    let mut done = 0;
    for g in groups {
        done += relink_group(host, g, &out_s, Some((w, hh)), "PT_TRANSP", true);
    }
    crate::diag::log(&format!("  relinked {done} image(s)"));
    let pct = changed as f64 * 100.0 / (w as f64 * hh as f64);
    let (hex, name) = (crate::pixels::hex_color(key), file_name_only(&out_s).to_string());
    if tint {
        let ink_hex = crate::pixels::hex_color(ink);
        host.push_info(&tr!(
            format!(
                "PT_TRANSP: colore {hex} reso trasparente ({changed} pixel, {pct:.1}%), il resto colorato \
                 come il layer {layer} ({ink_hex}), su {done} immagine/i. Copia salvata: {name} \
                 (l'originale non è stato modificato)."
            ),
            format!(
                "PT_TRANSP: colour {hex} made transparent ({changed} pixels, {pct:.1}%), the rest coloured \
                 like layer {layer} ({ink_hex}), on {done} image(s). Copy saved: {name} \
                 (the original is unchanged)."
            )
        ));
        return;
    }
    host.push_info(&tr!(
        format!(
            "PT_TRANSP: colore {hex} reso trasparente ({changed} pixel, {pct:.1}%) su {done} immagine/i. \
             Copia salvata: {name} (l'originale non è stato modificato)."
        ),
        format!(
            "PT_TRANSP: colour {hex} made transparent ({changed} pixels, {pct:.1}%) on {done} image(s). \
             Copy saved: {name} (the original is unchanged)."
        )
    ));
}

/// Turn transparency off and restore the exact original opaque picture
/// (avoiding Open CAD Studio's max-alpha mipmap dilation on leftover alpha=0
/// pixels in `_trasp-N.png` copies). When the original file exists next to a
/// `_trasp-N.png` copy, the image is relinked back to it; otherwise the image
/// is flattened onto opaque white (`alpha = 255` everywhere).
fn transp_off(host: &mut dyn HostApi, handles: &[Handle]) {
    let dir = dwg_dir(host);
    let mut done = 0usize;
    let mut restored_orig = 0usize;
    let mut fresh = Vec::new();
    let mut any_candidate = false;

    host.begin_undo_group("PT_TRANSPOFF");
    for h in handles {
        let Some(mut img) = fetch(host, *h) else { continue };
        let resolved = resolve(&img.file_path, dir.as_deref());
        let is_trasp_file = resolved.as_deref().is_some_and(crate::pixels::is_trasp_copy);
        let has_flag = img.flags.contains(ImageDisplayFlags::TRANSPARENCY_ON);
        if !has_flag && !is_trasp_file {
            continue;
        }
        any_candidate = true;
        img.flags &= !ImageDisplayFlags::TRANSPARENCY_ON;

        // 1. Best case: restore the untouched original file right next to `_trasp-N.png`.
        if let Some(orig) = resolved.as_deref().and_then(crate::pixels::original_before_trasp) {
            let orig_s = orig.to_string_lossy().into_owned();
            let dims = imgsize::read_dims(&orig).ok();
            if let Some(nh) = replace_image(host, img, &orig_s, dims, false) {
                fresh.push(nh);
                done += 1;
                restored_orig += 1;
            }
            continue;
        }

        // 2. Fallback (e.g. PDF inserted natively transparent): flatten onto white
        //    so every pixel has alpha = 255 and mipmaps average smoothly again.
        if let Some(src) = resolved {
            if let Ok((w, hh, mut px)) = decode_rgba(&src, false) {
                let has_alpha = px.chunks_exact(4).any(|p| p[3] < 255);
                if has_alpha {
                    let mut pic = crate::pixels::Rgba { w, h: hh, px: &mut px };
                    crate::pixels::flatten_onto(&mut pic, [255, 255, 255]);
                    let out = crate::pixels::opaque_copy_path(&src);
                    if save_png(host, &out, w, hh, &px).is_ok() {
                        let out_s = out.to_string_lossy().into_owned();
                        if let Some(nh) = replace_image(host, img, &out_s, Some((w, hh)), false) {
                            fresh.push(nh);
                            done += 1;
                        }
                        continue;
                    }
                }
            }
        }

        // 3. Last resort (file missing on disk): at least clear the display flag.
        let handle = img.common.handle;
        if host.update_entity(EntityType::RasterImage(img)) {
            fresh.push(handle);
            done += 1;
        }
    }
    host.end_undo_group();

    if !any_candidate {
        host.push_info(tr!(
            "PT_TRANSPOFF: nessuna immagine con trasparenza attiva tra quelle scelte.",
            "PT_TRANSPOFF: none of the chosen images has transparency on."
        ));
        return;
    }
    if done > 0 {
        host.set_dirty();
        let _ = host.set_selection(&fresh);
    }
    if restored_orig > 0 {
        host.push_info(&tr!(
            format!("PT_TRANSPOFF: trasparenza tolta e immagine originale ripristinata su {done} immagine/i."),
            format!("PT_TRANSPOFF: transparency turned off and original image restored on {done} image(s).")
        ));
    } else {
        host.push_info(&tr!(
            format!("PT_TRANSPOFF: trasparenza tolta (sfondo bianco opaco ripristinato) su {done} immagine/i."),
            format!("PT_TRANSPOFF: transparency turned off (opaque white background restored) on {done} image(s).")
        ));
    }
}

// ── PT_APPEARANCE: fade / contrast / brightness + pixel quality filters ────

fn start_appearance_dialog(host: &mut dyn HostApi, handles: Vec<Handle>) {
    let first = handles.iter().find_map(|h| fetch(host, *h));
    let Some(first) = first else {
        host.push_error(tr!("PT_APPEARANCE: nessuna immagine raster valida.", "PT_APPEARANCE: no valid raster image."));
        return;
    };
    host.start_interactive(Box::new(tools::AppearanceDialog::new(handles, &first)));
}

/// `PT_APPEARANCEAPPLY <handles> <fade> <contrast> <brightness> <filter>`
/// where `<filter>` is `NONE | DARK | BOOST | SCAN | DARKBOOST`.
fn appearance_apply(host: &mut dyn HostApi, args: &[&str]) {
    let usage = tr!(
        "Uso: PT_APPEARANCEAPPLY <handle,...> <dissolvenza> <contrasto> <luminosità> NONE|DARK|BOOST|SCAN|DARKBOOST",
        "Usage: PT_APPEARANCEAPPLY <handle,...> <fade> <contrast> <brightness> NONE|DARK|BOOST|SCAN|DARKBOOST"
    );
    if args.len() < 4 {
        host.push_error(usage);
        return;
    }
    let handles = parse_handles(args[0]);
    let (Some(fade), Some(contrast), Some(brightness)) = (num(Some(args[1])), num(Some(args[2])), num(Some(args[3]))) else {
        host.push_error(usage);
        return;
    };
    let fade = fade.round().clamp(0.0, 100.0) as u8;
    let contrast = contrast.round().clamp(0.0, 100.0) as u8;
    let brightness = brightness.round().clamp(0.0, 100.0) as u8;
    let filter = args.get(4).copied().unwrap_or("NONE").to_ascii_uppercase();

    if filter == "NONE" {
        let mut edits = Vec::new();
        for h in &handles {
            if let Some(mut img) = fetch(host, *h) {
                img.fade = fade;
                img.contrast = contrast;
                img.brightness = brightness;
                edits.push(img);
            }
        }
        if edits.is_empty() {
            host.push_error(tr!("PT_APPEARANCE: nessuna immagine raster valida.", "PT_APPEARANCE: no valid raster image."));
            return;
        }
        host.begin_undo_group("PT_APPEARANCE");
        let mut done = 0;
        for img in edits {
            if host.update_entity(EntityType::RasterImage(img)) {
                done += 1;
            }
        }
        host.end_undo_group();
        if done > 0 {
            host.set_dirty();
            host.push_info(&tr!(
                format!("PT_APPEARANCE: aspetto aggiornato su {done} immagine/i (dissolvenza {fade}%, contrasto {contrast}, luminosità {brightness})."),
                format!("PT_APPEARANCE: appearance updated on {done} image(s) (fade {fade}%, contrast {contrast}, brightness {brightness}).")
            ));
        } else {
            host.push_error(tr!(
                "PT_APPEARANCE: nessuna immagine modificata (layer bloccato?).",
                "PT_APPEARANCE: no image changed (locked layer?)."
            ));
        }
        return;
    }

    let dir = dwg_dir(host);
    let mut done = 0usize;
    let mut fresh = Vec::new();
    let mut last_name = String::new();
    for h in &handles {
        let Some(mut img) = fetch(host, *h) else { continue };
        let Some(src) = resolve(&img.file_path, dir.as_deref()) else {
            let p = img.file_path.clone();
            host.push_error(&tr!(
                format!("PT_APPEARANCE: file non trovato: \"{p}\". Ricollegalo prima con PT_PATH o PT_FIND."),
                format!("PT_APPEARANCE: file not found: \"{p}\". Relink it first with PT_PATH or PT_FIND.")
            ));
            continue;
        };
        let Some((w, hh, mut px)) = decode_or_report(host, &src, false) else { continue };
        let mut pic = crate::pixels::Rgba { w, h: hh, px: &mut px };
        let mut want_transp = img.flags.contains(ImageDisplayFlags::TRANSPARENCY_ON);
        match filter.as_str() {
            "DARK" => {
                if !want_transp && crate::pixels::strip_opaque_white_sheet(&mut pic) {
                    want_transp = true;
                }
                crate::pixels::invert_for_dark_bg(&mut pic);
                if want_transp {
                    crate::pixels::bleed_transparent_rgb(&mut pic, 2);
                }
            }
            "BOOST" => {
                crate::pixels::boost_thin_lines(&mut pic);
            }
            "SCAN" => {
                crate::pixels::clean_scan_levels(&mut pic);
            }
            "DARKBOOST" => {
                if !want_transp && crate::pixels::strip_opaque_white_sheet(&mut pic) {
                    want_transp = true;
                }
                crate::pixels::invert_for_dark_bg(&mut pic);
                crate::pixels::boost_thin_lines(&mut pic);
                if want_transp {
                    crate::pixels::bleed_transparent_rgb(&mut pic, 2);
                }
            }
            _ => {
                host.push_error(usage);
                return;
            }
        }
        let out = crate::pixels::enhanced_copy_path(&src);
        if let Err(e) = save_png(host, &out, w, hh, &px) {
            host.push_error(&tr!(
                format!("PT_APPEARANCE: impossibile salvare \"{}\": {e}", out.display()),
                format!("PT_APPEARANCE: cannot save \"{}\": {e}", out.display())
            ));
            continue;
        }
        drop(px);
        img.fade = fade;
        img.contrast = contrast;
        img.brightness = brightness;
        let out_s = out.to_string_lossy().into_owned();
        last_name = file_name_only(&out_s).to_string();
        host.begin_undo_group("PT_APPEARANCE");
        if let Some(nh) = replace_image(host, img, &out_s, Some((w, hh)), want_transp) {
            fresh.push(nh);
            done += 1;
        }
        host.end_undo_group();
    }
    if done > 0 {
        host.set_dirty();
        let _ = host.set_selection(&fresh);
        host.push_info(&tr!(
            format!("PT_APPEARANCE: filtro applicato su {done} immagine/i (copia salvata: {last_name}; dissolvenza {fade}%, contrasto {contrast}, luminosità {brightness})."),
            format!("PT_APPEARANCE: filter applied to {done} image(s) (copy saved: {last_name}; fade {fade}%, contrast {contrast}, brightness {brightness}).")
        ));
    }
}

// ── PT_HIRES: re-render an existing PDF (full page or clipped region) ──────

fn start_hires_dialog(host: &mut dyn HostApi, handle: Handle) {
    let Some(img) = fetch(host, handle) else {
        host.push_error(tr!("PT_HIRES: l'entità non è un'immagine raster.", "PT_HIRES: the entity is not a raster image."));
        return;
    };
    let dir = dwg_dir(host);
    let resolved = resolve(&img.file_path, dir.as_deref()).unwrap_or_else(|| PathBuf::from(&img.file_path));
    let (pdf_path, page) = match crate::pixels::infer_pdf_source(&resolved) {
        Some((p, pg)) if p.is_file() => (p.to_string_lossy().into_owned(), pg),
        Some((_, pg)) => (String::new(), pg),
        None => (String::new(), 1),
    };
    let has_outside_clip = clip_active(&img) && img.clip_boundary.clip_mode == ClipMode::Outside;
    let is_transp = img.flags.contains(ImageDisplayFlags::TRANSPARENCY_ON);
    host.start_interactive(Box::new(tools::HiresDialog::new(
        handle,
        pdf_path,
        page,
        has_outside_clip,
        is_transp,
    )));
}

/// `PT_HIRESAPPLY <handle> <page> <dpi> <clip_only:0|1> <style> <boost:0|1> <interp:0|1>`
fn hires_apply(host: &mut dyn HostApi, args: &[&str]) {
    let usage = tr!(
        "Uso: PT_HIRESAPPLY <handle> <pagina> <dpi> <solo_ritaglio:0|1> DARK|TRANSP|WHITE <rinforza:0|1> <interp:0|1>",
        "Usage: PT_HIRESAPPLY <handle> <page> <dpi> <clip_only:0|1> DARK|TRANSP|WHITE <boost:0|1> <interp:0|1>"
    );
    let Some(h) = args.first().and_then(|t| parse_handle(t)) else {
        host.push_error(usage);
        return;
    };
    let Some(pdf_str) = take_pending_path() else {
        host.push_error(tr!("PT_HIRES: nessun file PDF scelto.", "PT_HIRES: no PDF file chosen."));
        return;
    };
    let pdf_path = PathBuf::from(&pdf_str);
    if !pdf_path.is_file() {
        host.push_error(&tr!(
            format!("PT_HIRES: il file PDF \"{pdf_str}\" non esiste."),
            format!("PT_HIRES: the PDF file \"{pdf_str}\" does not exist.")
        ));
        return;
    }
    let page = num(args.get(1).copied()).filter(|p| *p >= 1.0).map(|p| p as usize).unwrap_or(1);
    let dpi = num(args.get(2).copied()).filter(|d| *d >= 72.0).unwrap_or(450.0);
    let clip_only = args.get(3).is_some_and(|v| *v == "1");
    let style = PdfStyle::parse(args.get(4).copied().unwrap_or("WHITE"));
    let boost = args.get(5).is_some_and(|v| *v == "1");
    let interp = args.get(6).is_some_and(|v| *v == "1");

    let Some(old) = fetch(host, h) else {
        host.push_error(tr!("PT_HIRES: l'entità non è un'immagine raster.", "PT_HIRES: the entity is not a raster image."));
        return;
    };
    let f = frame(&old);
    let has_outside_clip = clip_active(&old) && old.clip_boundary.clip_mode == ClipMode::Outside;
    let old_visible = visible_px(&old);
    let want_region = clip_only && has_outside_clip;
    let region_uv = if want_region {
        match geom::bbox(&old_visible) {
            Some((lo, hi)) if f.w > 0.0 && f.h > 0.0 => {
                let u0 = (lo[0] / f.w).clamp(0.0, 1.0);
                let v0 = (lo[1] / f.h).clamp(0.0, 1.0);
                let u1 = (hi[0] / f.w).clamp(0.0, 1.0);
                let v1 = (hi[1] / f.h).clamp(0.0, 1.0);
                // 1% safety margin so clip edges never touch the tile border.
                let pad_u = (u1 - u0) * 0.01;
                let pad_v = (v1 - v0) * 0.01;
                [(u0 - pad_u).max(0.0), (v0 - pad_v).max(0.0), (u1 + pad_u).min(1.0), (v1 + pad_v).min(1.0)]
            }
            _ => [0.0, 0.0, 1.0, 1.0],
        }
    } else {
        [0.0, 0.0, 1.0, 1.0]
    };

    let dir = dwg_dir(host);
    let base_for_name = resolve(&old.file_path, dir.as_deref()).unwrap_or_else(|| crate::pixels::page_copy_path(&pdf_path, page));
    let out_path = crate::pixels::hires_copy_path(&base_for_name);
    let (out_s, used_dpi, _, (nw, nh), has_alpha, actual_uv) =
        match pdf_to_image_region(host, &pdf_path, &out_path, page, dpi, region_uv, style, boost, interp) {
            Ok(r) => r,
            Err(e) => {
                host.push_error(&tr!(
                    format!("PT_HIRES: impossibile leggere il PDF \"{}\": {e}.", file_name_only(&pdf_str)),
                    format!("PT_HIRES: cannot read the PDF \"{}\": {e}.", file_name_only(&pdf_str))
                ));
                return;
            }
        };

    let old_handle = old.common.handle;
    let mut img = old;
    img.file_path = out_s.clone();
    img.definition_handle = None;
    img.definition_reactor_handle = None;
    img.common.handle = Handle::NULL;
    img.common.reactors.clear();
    img.common.xdictionary_handle = None;
    if has_alpha || style.is_transparent() {
        img.flags |= ImageDisplayFlags::TRANSPARENCY_ON;
    } else {
        img.flags &= !ImageDisplayFlags::TRANSPARENCY_ON;
    }
    let (nw_f, nh_f) = (nw as f64, nh as f64);
    if want_region {
        let sub = f.subregion(actual_uv, nw_f, nh_f);
        img.insertion_point = v3(sub.ins);
        img.u_vector = v3(sub.u);
        img.v_vector = v3(sub.v);
        img.size = Vector2::new(nw_f, nh_f);
        let mapped = geom::remap_px_to_subregion(&old_visible, f.w, f.h, actual_uv, nw_f, nh_f);
        if let Some(shape) = geom::shape_from_px(nh_f, &mapped) {
            set_shape(&mut img, &shape, ClipMode::Outside);
        } else {
            img.clear_clip();
        }
    } else if f.w > 0.0 && f.h > 0.0 {
        let kx = f.w / nw_f;
        let ky = f.h / nh_f;
        img.u_vector = img.u_vector * kx;
        img.v_vector = img.v_vector * ky;
        img.size = Vector2::new(nw_f, nh_f);
        let verts = geom::rescale_clip(&clip_verts(&img), f.w, f.h, nw_f, nh_f);
        img.clip_boundary.vertices = verts.into_iter().map(|p| Vector2::new(p[0], p[1])).collect();
    }

    host.begin_undo_group("PT_HIRES");
    let nh_handle = host.add_entity(EntityType::RasterImage(img));
    if nh_handle.is_null() {
        host.end_undo_group();
        host.push_error(tr!(
            "PT_HIRES: il CAD non ha accettato la nuova immagine (layer bloccato?).",
            "PT_HIRES: the CAD did not accept the new image (locked layer?)."
        ));
        return;
    }
    let _ = host.set_selection(&[nh_handle]).is_ok() && host.execute_command(&format!("DRAWORDER ABOVE {}", hex(old_handle)));
    host.remove_entity(old_handle);
    host.end_undo_group();
    host.set_dirty();
    let _ = host.set_selection(&[nh_handle]);
    let name = file_name_only(&out_s);
    let zone = if want_region { tr!(" (solo zona ritagliata)", " (clipped zone only)") } else { "" };
    host.push_info(&tr!(
        format!("PT_HIRES: rigenerata {name} ({nw}×{nh} px, {} DPI{zone}).", fmt_len(used_dpi)),
        format!("PT_HIRES: re-rendered {name} ({nw}×{nh} px, {} DPI{zone}).", fmt_len(used_dpi))
    ));
}

// ── PT_LIST ─────────────────────────────────────────────────────────────────

fn list(host: &mut dyn HostApi) {
    let images = all_images(host);
    if images.is_empty() {
        host.push_info(tr!("PT_LIST: nel disegno non ci sono immagini raster.", "PT_LIST: the drawing has no raster images."));
        return;
    }
    let dir = dwg_dir(host);
    let mut missing = 0;
    let mut lines = Vec::with_capacity(images.len() * 2 + 1);
    for img in &images {
        let f = frame(img);
        let (w, h) = f.world_size();
        let state = match resolve(&img.file_path, dir.as_deref()) {
            Some(_) => tr!("trovato", "found"),
            None => {
                missing += 1;
                tr!("MANCANTE", "MISSING")
            }
        };
        lines.push(format!(
            "  {}  {}  {}×{} px  {} × {}  pixel {}  {}: {}  [{}]",
            hex(img.common.handle),
            file_name_only(&img.file_path),
            img.size.x as u64,
            img.size.y as u64,
            fmt_len(w),
            fmt_len(h),
            fmt_len(geom::len3(f.u)),
            tr!("ritaglio", "clip"),
            clip_label(img),
            state,
        ));
        lines.push(format!("      {}", img.file_path));
    }
    let (n, body) = (images.len(), lines.join("\n"));
    host.push_output(&tr!(
        format!("PT_LIST: {n} immagini, {missing} con file mancante.\n{body}"),
        format!("PT_LIST: {n} image(s), {missing} with a missing file.\n{body}")
    ));
}

// ── Clip ────────────────────────────────────────────────────────────────────

/// `PT_CLIPAPPLY <handle> KEEP|HOLE|CUT <x1> <y1> <x2> <y2> [z]` — a window
/// drawn on screen (axis-aligned in the drawing).
fn clip_apply(host: &mut dyn HostApi, args: &[&str]) {
    let usage = tr!("Uso: PT_CLIPAPPLY <handle> KEEP|HOLE|CUT <x1> <y1> <x2> <y2>", "Usage: PT_CLIPAPPLY <handle> KEEP|HOLE|CUT <x1> <y1> <x2> <y2>");
    let (Some(h), Some(mode)) = (args.first().and_then(|t| parse_handle(t)), args.get(1)) else {
        host.push_error(usage);
        return;
    };
    let nums: Option<Vec<f64>> = (2..6).map(|i| num(args.get(i).copied())).collect();
    let Some(n) = nums else {
        host.push_error(usage);
        return;
    };
    let z = num(args.get(6).copied()).unwrap_or(0.0);
    let (x0, x1) = (n[0].min(n[2]), n[0].max(n[2]));
    let (y0, y1) = (n[1].min(n[3]), n[1].max(n[3]));
    let window = vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]];
    clip_region(host, h, mode, &window, false);
}

/// `PT_CLIPPOLYAPPLY <handle> KEEP|HOLE|CUT [x1 y1 x2 y2 x3 y3 ...]` — a
/// polygon given as coordinates, or the one a tool just drew or picked.
fn clip_poly_apply(host: &mut dyn HostApi, args: &[&str]) {
    let usage = tr!("Uso: PT_CLIPPOLYAPPLY <handle> KEEP|HOLE|CUT <x1> <y1> <x2> <y2> <x3> <y3> ...", "Usage: PT_CLIPPOLYAPPLY <handle> KEEP|HOLE|CUT <x1> <y1> <x2> <y2> <x3> <y3> ...");
    let (Some(h), Some(mode)) = (args.first().and_then(|t| parse_handle(t)), args.get(1)) else {
        host.push_error(usage);
        return;
    };
    let coords: Option<Vec<f64>> = args[2..].iter().map(|t| num(Some(t))).collect();
    let poly: Vec<P3> = match coords {
        Some(c) if c.len() >= 6 && c.len() % 2 == 0 => c.chunks(2).map(|p| [p[0], p[1], 0.0]).collect(),
        Some(c) if c.is_empty() => match take_pending_poly() {
            Some(p) => p,
            None => {
                host.push_error(tr!("Nessun poligono indicato.", "No polygon given."));
                return;
            }
        },
        _ => {
            host.push_error(usage);
            return;
        }
    };
    clip_region(host, h, mode, &poly, true);
}

/// Clip image `h` with a world polygon: KEEP shows only its inside
/// (narrowing an existing clip), HOLE hides its inside, CUT splits its
/// inside off into a new image entity.
fn clip_region(host: &mut dyn HostApi, h: Handle, mode: &str, world: &[P3], polygon: bool) {
    let mode = mode.to_ascii_uppercase();
    let (name, what) = match (mode.as_str(), polygon) {
        ("KEEP", false) => ("PT_CLIP", tr!("il rettangolo", "the rectangle")),
        ("HOLE", false) => ("PT_CLIPHOLE", tr!("il rettangolo", "the rectangle")),
        ("CUT", false) => ("PT_CUT", tr!("il rettangolo", "the rectangle")),
        ("KEEP", true) => ("PT_CLIPPOLY", tr!("il poligono", "the polygon")),
        ("HOLE", true) => ("PT_HOLEPOLY", tr!("il poligono", "the polygon")),
        ("CUT", true) => ("PT_CUTPOLY", tr!("il poligono", "the polygon")),
        ("KEEPLINE", _) => ("PT_CUTLINE", tr!("la linea di taglio", "the cut line")),
        ("CUTLINE", _) => ("PT_SPLITLINE", tr!("la linea di taglio", "the cut line")),
        _ => {
            host.push_error(tr!("Modo di ritaglio sconosciuto: usa KEEP, HOLE o CUT.", "Unknown clip mode: use KEEP, HOLE or CUT."));
            return;
        }
    };
    let Some(mut img) = fetch(host, h) else {
        host.push_error(&tr!(format!("{name}: l'entità non è un'immagine raster."), format!("{name}: the entity is not a raster image.")));
        return;
    };
    let f = frame(&img);
    let px: Option<Vec<P2>> = world.iter().map(|&p| f.to_pixel(p)).collect();
    let Some(px) = px else {
        host.push_error(&tr!(format!("{name}: l'immagine ha una cornice degenere."), format!("{name}: the image has a degenerate frame.")));
        return;
    };
    let px = geom::dedup(&px, 1e-9);
    if px.len() >= 4 && !geom::is_simple(&px) {
        host.push_error(&tr!(format!("{name}: {what} si interseca con se stesso; disegnalo senza lati incrociati."), format!("{name}: {what} intersects itself; draw it without crossing sides.")));
        return;
    }
    if px.len() < 3 || geom::signed_area(&px).abs() < geom::MIN_AREA_PX {
        host.push_error(&tr!(format!("{name}: {what} ha area nulla."), format!("{name}: {what} has zero area.")));
        return;
    }
    let full = f.full_px();
    // The polygon trimmed to the frame (the frame is convex).
    let on_image = geom::clip_convex(&px, &full);

    match mode.trim_end_matches("LINE") {
        "KEEP" => {
            let nested = clip_active(&img) && img.clip_boundary.clip_mode == ClipMode::Outside;
            let region = if !nested {
                on_image
            } else {
                let base = visible_px(&img);
                if geom::is_convex(&base) {
                    geom::clip_convex(&px, &base)
                } else if geom::is_convex(&px) {
                    geom::clip_convex(&base, &px)
                } else {
                    host.push_info(&format!(
                        "{name}: ritaglio precedente e nuovo contorno sono entrambi concavi; \
                         il nuovo contorno sostituisce il precedente."
                    ));
                    on_image
                }
            };
            let Some(shape) = geom::shape_from_px(f.h, &region) else {
                host.push_error(&tr!(format!("{name}: {what} non tocca la parte visibile dell'immagine."), format!("{name}: {what} does not touch the visible part of the image.")));
                return;
            };
            if clip_active(&img) && img.clip_boundary.clip_mode == ClipMode::Inside {
                host.push_info(&tr!(format!("{name}: il foro esistente è stato sostituito dal nuovo ritaglio."), format!("{name}: the existing hole was replaced by the new clip.")));
            }
            set_shape(&mut img, &shape, ClipMode::Outside);
            host.begin_undo_group(name);
            let ok = host.update_entity(EntityType::RasterImage(img));
            host.end_undo_group();
            let msg = if nested { tr!("ritaglio ristretto.", "clip narrowed.") } else { tr!("immagine ritagliata.", "image clipped.") };
            report(host, ok, &format!("{name}: {msg}"));
        }
        "HOLE" => {
            let Some(shape) = geom::shape_from_px(f.h, &on_image) else {
                host.push_error(&tr!(format!("{name}: {what} non tocca l'immagine."), format!("{name}: {what} does not touch the image.")));
                return;
            };
            if covers_frame(&f, &on_image) {
                host.push_error(&tr!(format!("{name}: {what} copre tutta l'immagine; per toglierla usa CANCELLA."), format!("{name}: {what} covers the whole image; use ERASE to remove it.")));
                return;
            }
            if clip_active(&img) {
                host.push_info(&tr!(format!("{name}: il ritaglio precedente è stato sostituito dal foro."), format!("{name}: the previous clip was replaced by the hole.")));
            }
            set_shape(&mut img, &shape, ClipMode::Inside);
            host.begin_undo_group(name);
            let ok = host.update_entity(EntityType::RasterImage(img));
            host.end_undo_group();
            report(host, ok, &tr!(format!("{name}: parte interna nascosta."), format!("{name}: inside part hidden.")));
        }
        _ => {
            // CUT
            if clip_active(&img) {
                host.push_error(&format!(
                    "{name}: l'immagine è già ritagliata; togli prima il ritaglio (PT_UNCLIP) \
                     oppure usa PT_CLIP."
                ));
                return;
            }
            let Some(shape) = geom::shape_from_px(f.h, &on_image) else {
                host.push_error(&tr!(format!("{name}: {what} non tocca l'immagine."), format!("{name}: {what} does not touch the image.")));
                return;
            };
            if covers_frame(&f, &on_image) {
                host.push_error(&tr!(format!("{name}: {what} copre tutta l'immagine: non c'è niente da separare."), format!("{name}: {what} covers the whole image: there is nothing to split off.")));
                return;
            }
            // The piece: a fresh entity on the same file, clipped to the outline.
            let mut piece = img.clone();
            piece.common.handle = Handle::NULL;
            piece.common.reactors.clear();
            piece.common.xdictionary_handle = None;
            piece.definition_reactor_handle = None;
            set_shape(&mut piece, &shape, ClipMode::Outside);
            // The rest: the original with the outline as a hole.
            set_shape(&mut img, &shape, ClipMode::Inside);

            host.begin_undo_group(name);
            let ok = host.update_entity(EntityType::RasterImage(img));
            let new_handle = if ok { host.add_entity(EntityType::RasterImage(piece)) } else { Handle::NULL };
            host.end_undo_group();
            if !ok {
                host.push_error(&tr!(format!("{name}: l'immagine non può essere modificata (layer bloccato?)."), format!("{name}: the image cannot be changed (locked layer?).")));
                return;
            }
            if new_handle.is_null() {
                host.push_error(&tr!(format!("{name}: il pezzo non è stato creato."), format!("{name}: the piece was not created.")));
                return;
            }
            host.set_dirty();
            let _ = host.set_selection(&[new_handle]);
            let h = hex(new_handle);
            host.push_info(&tr!(
                format!("{name}: pezzo separato ({h}). È selezionato: usa SPOSTA (MOVE) per spostarlo."),
                format!("{name}: piece split off ({h}). It is selected: use MOVE to move it.")
            ));
        }
    }
}

fn covers_frame(f: &Frame, region: &[P2]) -> bool {
    geom::signed_area(region).abs() >= f.w * f.h * (1.0 - 1e-9)
}

fn report(host: &mut dyn HostApi, ok: bool, msg: &str) {
    if ok {
        host.set_dirty();
        host.push_info(msg);
    } else {
        host.push_error(tr!("L'immagine non può essere modificata (layer bloccato o entità non trovata).", "The image cannot be changed (locked layer or entity not found)."));
    }
}

fn unclip(host: &mut dyn HostApi, handles: &[Handle]) {
    let mut edits = Vec::new();
    for h in handles {
        if let Some(mut img) = fetch(host, *h) {
            if clip_active(&img) || img.clipping_enabled {
                img.clear_clip();
                edits.push(img);
            }
        }
    }
    if edits.is_empty() {
        host.push_info(tr!("PT_UNCLIP: nessuna immagine ritagliata tra quelle scelte.", "PT_UNCLIP: none of the chosen images is clipped."));
        return;
    }
    host.begin_undo_group("PT_UNCLIP");
    let mut done = 0;
    for img in edits {
        if host.update_entity(EntityType::RasterImage(img)) {
            done += 1;
        }
    }
    host.end_undo_group();
    if done > 0 {
        host.set_dirty();
    }
    host.push_info(&tr!(format!("PT_UNCLIP: ritaglio tolto da {done} immagine/i."), format!("PT_UNCLIP: clip removed from {done} image(s).")));
}

// ── Resize ──────────────────────────────────────────────────────────────────

fn apply_scale(img: &mut RasterImage, anchor_px: P2, sx: f64, sy: f64) {
    let (ins, u, v) = frame(img).scaled(anchor_px, sx, sy);
    img.insertion_point = v3(ins);
    img.u_vector = v3(u);
    img.v_vector = v3(v);
}

fn valid_factor(k: f64) -> bool {
    k.is_finite() && k > 1e-9 && k < 1e9
}

/// `PT_SCALEAPPLY <handle> <anchor_a> <anchor_b> <sx> [sy]` — anchor in pixels.
fn scale_apply(host: &mut dyn HostApi, args: &[&str]) {
    let usage = tr!("Uso: PT_SCALEAPPLY <handle> <ancora_px_x> <ancora_px_y> <fattore_x> [fattore_y]", "Usage: PT_SCALEAPPLY <handle> <anchor_px_x> <anchor_px_y> <factor_x> [factor_y]");
    let h = args.first().and_then(|t| parse_handle(t));
    let (a, b, sx) = (num(args.get(1).copied()), num(args.get(2).copied()), num(args.get(3).copied()));
    let (Some(h), Some(a), Some(b), Some(sx)) = (h, a, b, sx) else {
        host.push_error(usage);
        return;
    };
    let sy = num(args.get(4).copied()).unwrap_or(sx);
    if !valid_factor(sx) || !valid_factor(sy) {
        host.push_error(tr!("PT_RESIZE: il fattore di scala deve essere positivo.", "PT_RESIZE: the scale factor must be positive."));
        return;
    }
    let Some(mut img) = fetch(host, h) else {
        host.push_error(tr!("PT_RESIZE: l'entità non è un'immagine raster.", "PT_RESIZE: the entity is not a raster image."));
        return;
    };
    apply_scale(&mut img, [a, b], sx, sy);
    let (w, hh) = frame(&img).world_size();
    host.begin_undo_group("PT_RESIZE");
    let ok = host.update_entity(EntityType::RasterImage(img));
    host.end_undo_group();
    report(host, ok, &tr!(format!("PT_RESIZE: scala {}, nuove dimensioni {} × {}.", fmt_len(sx), fmt_len(w), fmt_len(hh)), format!("PT_RESIZE: scale {}, new size {} × {}.", fmt_len(sx), fmt_len(w), fmt_len(hh))));
}

/// Move / turn / scale an image's frame (clip outlines live in pixel space
/// and follow by themselves). One undo step.
fn transform_image(host: &mut dyn HostApi, mut img: RasterImage, s: &geom::Similarity, label: &str) -> bool {
    let f = s.frame(&frame(&img));
    img.insertion_point = v3(f.ins);
    img.u_vector = v3(f.u);
    img.v_vector = v3(f.v);
    host.begin_undo_group(label);
    let ok = host.update_entity(EntityType::RasterImage(img));
    host.end_undo_group();
    ok
}

fn fmt_angle(deg: f64) -> String {
    let d = if deg > 180.0 { deg - 360.0 } else if deg <= -180.0 { deg + 360.0 } else { deg };
    let d = if d.abs() < 5e-5 { 0.0 } else { d };
    let t = format!("{:.4}", d);
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// `PT_ALIGNAPPLY <h> <p1x> <p1y> <q1x> <q1y> [<p2x> <p2y> <q2x> <q2y>]` —
/// p on the image goes to q. One pair moves; two pairs move, turn and scale.
fn align_apply(host: &mut dyn HostApi, args: &[&str]) {
    let usage = tr!(
        "Uso: PT_ALIGNAPPLY <handle> <p1x> <p1y> <q1x> <q1y> [<p2x> <p2y> <q2x> <q2y>]",
        "Usage: PT_ALIGNAPPLY <handle> <p1x> <p1y> <q1x> <q1y> [<p2x> <p2y> <q2x> <q2y>]"
    );
    let h = args.first().and_then(|t| parse_handle(t));
    let n: Vec<f64> = args.iter().skip(1).filter_map(|t| num(Some(t))).collect();
    let (Some(h), true) = (h, n.len() == 4 || n.len() == 8) else {
        host.push_error(usage);
        return;
    };
    let Some(img) = fetch(host, h) else {
        host.push_error(tr!("PT_ALIGN: l'entità non è un'immagine raster.", "PT_ALIGN: the entity is not a raster image."));
        return;
    };
    let sim = if n.len() == 4 {
        Some(geom::Similarity::translation([n[2] - n[0], n[3] - n[1]]))
    } else {
        geom::Similarity::from_pairs([n[0], n[1]], [n[2], n[3]], [n[4], n[5]], [n[6], n[7]])
    };
    let Some(sim) = sim.filter(|s| valid_factor(s.scale())) else {
        host.push_error(tr!(
            "PT_ALIGN: i due punti sull'immagine devono essere distinti (e le destinazioni anche).",
            "PT_ALIGN: the two points on the image must differ (and so must their targets)."
        ));
        return;
    };
    let before = frame(&img).world_size();
    let ok = transform_image(host, img, &sim, "PT_ALIGN");
    let msg = if n.len() == 4 {
        tr!(
            format!("PT_ALIGN: immagine spostata di {}, {}.", fmt_len(n[2] - n[0]), fmt_len(n[3] - n[1])),
            format!("PT_ALIGN: image moved by {}, {}.", fmt_len(n[2] - n[0]), fmt_len(n[3] - n[1]))
        )
    } else {
        let (k, a) = (sim.scale(), fmt_angle(sim.angle_deg()));
        let (w, hh) = (before.0 * k, before.1 * k);
        tr!(
            format!(
                "PT_ALIGN: immagine allineata ai due punti — scala ×{}, rotazione {a}°, nuove dimensioni {} × {}.",
                fmt_len(k),
                fmt_len(w),
                fmt_len(hh)
            ),
            format!(
                "PT_ALIGN: image aligned to the two points — scale ×{}, rotation {a}°, new size {} × {}.",
                fmt_len(k),
                fmt_len(w),
                fmt_len(hh)
            )
        )
    };
    report(host, ok, &msg);
}

/// `PT_ROTATEAPPLY <h> <degrees> <cx> <cy>` — counter-clockwise.
fn rotate_apply(host: &mut dyn HostApi, args: &[&str]) {
    let h = args.first().and_then(|t| parse_handle(t));
    let (a, cx, cy) = (num(args.get(1).copied()), num(args.get(2).copied()), num(args.get(3).copied()));
    let (Some(h), Some(a), Some(cx), Some(cy)) = (h, a, cx, cy) else {
        host.push_error(tr!("Uso: PT_ROTATEAPPLY <handle> <gradi> <x> <y>", "Usage: PT_ROTATEAPPLY <handle> <degrees> <x> <y>"));
        return;
    };
    let Some(img) = fetch(host, h) else {
        host.push_error(tr!("PT_ROTATE: l'entità non è un'immagine raster.", "PT_ROTATE: the entity is not a raster image."));
        return;
    };
    let ok = transform_image(host, img, &geom::Similarity::rotation([cx, cy], a.to_radians()), "PT_ROTATE");
    let a = fmt_angle(a);
    report(host, ok, &tr!(format!("PT_ROTATE: immagine ruotata di {a}°."), format!("PT_ROTATE: image rotated by {a}°.")));
}

/// `PT_SIZEAPPLY <handles> W|H|WH|F|DPI <w> <h> <factor> <dpi> MM|CM|M|IN BL|CTR FULL|VIS`
pub fn size_apply(host: &mut dyn HostApi, args: &[&str]) {
    let usage = tr!("Uso: PT_SIZEAPPLY <handle,...> W|H|WH|F|DPI <larghezza> <altezza> <fattore> <dpi> MM|CM|M|IN BL|CTR FULL|VIS", "Usage: PT_SIZEAPPLY <handle,...> W|H|WH|F|DPI <width> <height> <factor> <dpi> MM|CM|M|IN BL|CTR FULL|VIS");
    if args.len() < 9 {
        host.push_error(usage);
        return;
    }
    let handles = parse_handles(args[0]);
    let mode = args[1].to_ascii_uppercase();
    let (w, h, k, dpi) = (num(Some(args[2])), num(Some(args[3])), num(Some(args[4])), num(Some(args[5])));
    let unit = args[6];
    let centre = args[7].eq_ignore_ascii_case("CTR");
    let visible = args[8].eq_ignore_ascii_case("VIS");

    let mut edits = Vec::new();
    for handle in &handles {
        let Some(mut img) = fetch(host, *handle) else { continue };
        let f = frame(&img);
        let region = if visible { visible_px(&img) } else { f.full_px() };
        let Some((lo, hi)) = geom::bbox(&region) else { continue };
        let (ul, vl) = (geom::len3(f.u), geom::len3(f.v));
        let (bw, bh) = ((hi[0] - lo[0]) * ul, (hi[1] - lo[1]) * vl);
        let (sx, sy) = match mode.as_str() {
            "W" => match w {
                Some(w) if bw > 0.0 => (w / bw, w / bw),
                _ => (f64::NAN, f64::NAN),
            },
            "H" => match h {
                Some(h) if bh > 0.0 => (h / bh, h / bh),
                _ => (f64::NAN, f64::NAN),
            },
            "WH" => match (w, h) {
                (Some(w), Some(h)) if bw > 0.0 && bh > 0.0 => (w / bw, h / bh),
                _ => (f64::NAN, f64::NAN),
            },
            "F" => match k {
                Some(k) => (k, k),
                None => (f64::NAN, f64::NAN),
            },
            "DPI" => match (dpi, geom::units_per_inch(unit)) {
                (Some(d), Some(upi)) if d > 0.0 && ul > 0.0 && vl > 0.0 => {
                    let px = upi / d;
                    (px / ul, px / vl)
                }
                _ => (f64::NAN, f64::NAN),
            },
            _ => {
                host.push_error(usage);
                return;
            }
        };
        if !valid_factor(sx) || !valid_factor(sy) {
            host.push_error(tr!("PT_SIZE: valori non validi (servono numeri positivi).", "PT_SIZE: invalid values (positive numbers needed)."));
            return;
        }
        let anchor = if centre { [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5] } else { lo };
        apply_scale(&mut img, anchor, sx, sy);
        edits.push(img);
    }
    if edits.is_empty() {
        host.push_error(tr!("PT_SIZE: nessuna immagine raster valida.", "PT_SIZE: no valid raster image."));
        return;
    }
    host.begin_undo_group("PT_SIZE");
    let mut done = 0;
    let mut last = (0.0, 0.0);
    for img in edits {
        last = frame(&img).world_size();
        if host.update_entity(EntityType::RasterImage(img)) {
            done += 1;
        }
    }
    host.end_undo_group();
    if done > 0 {
        host.set_dirty();
        let (lw, lh) = (fmt_len(last.0), fmt_len(last.1));
        host.push_info(&tr!(
            format!("PT_SIZE: {done} immagine/i ridimensionata/e (ultima: {lw} × {lh} cornice intera)."),
            format!("PT_SIZE: {done} image(s) resized (last: {lw} × {lh} full frame).")
        ));
    } else {
        host.push_error(tr!("PT_SIZE: nessuna immagine modificata (layer bloccato?).", "PT_SIZE: no image changed (locked layer?)."));
    }
}

// ── Relink ──────────────────────────────────────────────────────────────────

/// One image file reference: the definition (when the drawing has one) and
/// every image entity drawn from it.
struct Group {
    images: Vec<RasterImage>,
    path: String,
}

/// Group `images` by the file they show. Images sharing an image definition
/// share its path, so a relink always moves the whole group.
fn groups_for(host: &dyn HostApi, targets: Option<&[Handle]>) -> Vec<Group> {
    let doc = host.document();
    let images: Vec<RasterImage> = doc
        .entities()
        .filter_map(|e| match e {
            EntityType::RasterImage(i) => Some(i.clone()),
            _ => None,
        })
        .collect();
    let key = |img: &RasterImage| match img.definition_handle {
        Some(h) if !h.is_null() => format!("#{}", h.value()),
        _ => format!("@{}", img.file_path.to_lowercase()),
    };
    let wanted: Option<HashSet<String>> = targets.map(|t| {
        let t: HashSet<u64> = t.iter().map(|h| h.value()).collect();
        images.iter().filter(|i| t.contains(&i.common.handle.value())).map(key).collect()
    });
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, Group> = HashMap::new();
    for img in images {
        let k = key(&img);
        if let Some(w) = &wanted {
            if !w.contains(&k) {
                continue;
            }
        }
        let g = map.entry(k.clone()).or_insert_with(|| {
            order.push(k.clone());
            let def_name = img.definition_handle.and_then(|h| match doc.objects.get(&h) {
                Some(ObjectType::ImageDefinition(d)) => Some(d.file_name.clone()),
                _ => None,
            });
            Group { path: def_name.unwrap_or_else(|| img.file_path.clone()), images: Vec::new() }
        });
        g.images.push(img);
    }
    order.into_iter().filter_map(|k| map.remove(&k)).collect()
}

fn relink(host: &mut dyn HostApi, targets: &[Handle], new_path: &str) {
    let new_path = new_path.trim().trim_matches('"').to_string();
    if targets.is_empty() {
        host.push_error(tr!("PT_PATH: nessuna immagine raster scelta.", "PT_PATH: no raster image chosen."));
        return;
    }
    if !Path::new(&new_path).is_file() {
        host.push_error(&tr!(format!("PT_PATH: il file \"{new_path}\" non esiste."), format!("PT_PATH: the file \"{new_path}\" does not exist.")));
        return;
    }
    if !imgsize::is_raster_name(&new_path) {
        host.push_info(tr!("PT_PATH: attenzione, l'estensione non è di un formato raster riconosciuto.", "PT_PATH: warning, the extension is not a recognised raster format."));
    }
    let groups = groups_for(host, Some(targets));
    if groups.is_empty() {
        host.push_error(tr!("PT_PATH: nessuna immagine raster tra quelle scelte.", "PT_PATH: none of the chosen entities is a raster image."));
        return;
    }
    let dims = imgsize::read_dims(Path::new(&new_path)).ok();
    if dims.is_none() {
        host.push_info(tr!("PT_PATH: impossibile leggere le dimensioni in pixel del nuovo file; mantengo quelle attuali.", "PT_PATH: cannot read the new file's pixel size; keeping the current one."));
    }
    let mut total = 0;
    for g in groups {
        total += relink_group(host, g, &new_path, dims, "PT_PATH", false);
    }
    host.push_info(&tr!(format!("PT_PATH: {total} immagine/i collegata/e a \"{new_path}\"."), format!("PT_PATH: {total} image(s) linked to \"{new_path}\".")));
}

/// Show `new_path` on every image of `g`, keeping each one's world width
/// (and pixel aspect) when the new file's pixel count differs. Returns the
/// number of images updated. See [`replace_image`].
/// `transparent`: also turn the images' transparency on (`PT_TRANSP`).
fn relink_group(
    host: &mut dyn HostApi,
    g: Group,
    new_path: &str,
    dims: Option<(u32, u32)>,
    label: &str,
    transparent: bool,
) -> usize {
    let mut done = 0;
    let mut fresh = Vec::new();
    host.begin_undo_group(label);
    for img in g.images {
        if let Some(h) = replace_image(host, img, new_path, dims, transparent) {
            fresh.push(h);
            done += 1;
        }
    }
    host.end_undo_group();
    if done > 0 {
        host.set_dirty();
        let _ = host.set_selection(&fresh);
    }
    done
}

/// Open CAD Studio fixes an image's file when it is created (the image
/// definition owns it), so an image is shown from another file by a new
/// image entity: same placement, clip, layer and properties, a definition of
/// its own, put in the old one's place in the draw order; the old entity is
/// then erased. Nothing else that shows the old file changes — this is what
/// keeps a colour made transparent on one PDF off all the others.
/// Run inside an undo group. Returns the new handle.
fn replace_image(
    host: &mut dyn HostApi,
    old: RasterImage,
    new_path: &str,
    dims: Option<(u32, u32)>,
    transparent: bool,
) -> Option<Handle> {
    let old_handle = old.common.handle;
    let mut img = old;
    img.file_path = new_path.to_string();
    img.definition_handle = None;
    img.definition_reactor_handle = None;
    img.common.handle = Handle::NULL;
    img.common.reactors.clear();
    img.common.xdictionary_handle = None;
    if transparent {
        img.flags |= ImageDisplayFlags::TRANSPARENCY_ON;
    }
    if let Some((nw, nh)) = dims {
        let (ow, oh) = (img.size.x, img.size.y);
        let (nw, nh) = (nw as f64, nh as f64);
        if nw > 0.0 && nh > 0.0 && ow > 0.0 && oh > 0.0 && (nw != ow || nh != oh) {
            let k = ow / nw;
            img.u_vector = img.u_vector * k;
            img.v_vector = img.v_vector * k;
            img.size = Vector2::new(nw, nh);
            let verts = geom::rescale_clip(&clip_verts(&img), ow, oh, nw, nh);
            img.clip_boundary.vertices = verts.into_iter().map(|p| Vector2::new(p[0], p[1])).collect();
        }
    }
    let h = host.add_entity(EntityType::RasterImage(img));
    if h.is_null() {
        host.push_error(&tr!(
            format!("Il CAD non ha accettato la nuova immagine \"{}\" (layer bloccato?).", file_name_only(new_path)),
            format!("The CAD did not accept the new image \"{}\" (locked layer?).", file_name_only(new_path))
        ));
        return None;
    }
    // same place in the draw order as the image it replaces
    let placed = host.set_selection(&[h]).is_ok() && host.execute_command(&format!("DRAWORDER ABOVE {}", hex(old_handle)));
    if !placed {
        crate::diag::log(&format!("  DRAWORDER ABOVE {} refused", hex(old_handle)));
    }
    host.remove_entity(old_handle);
    Some(h)
}


// ── PT_CONVERT: PDF underlays → PDF Tools pictures ─────────────────────────

/// A PDF underlay of the drawing: the entity, its definition's file path and
/// page.
fn pdf_underlays(host: &dyn HostApi, only: &[Handle]) -> Vec<(Underlay, String, usize)> {
    let doc = host.document();
    doc.entities()
        .filter_map(|e| match e {
            EntityType::Underlay(u) => Some(u),
            _ => None,
        })
        .filter(|u| only.is_empty() || only.contains(&u.common.handle))
        .filter_map(|u| match doc.objects.get(&u.definition_handle) {
            Some(ObjectType::UnderlayDefinition(d))
                if matches!(d.underlay_type, UnderlayType::Pdf) || matches!(u.underlay_type, UnderlayType::Pdf) =>
            {
                let page = d.page_name.trim().parse::<usize>().ok().filter(|p| *p >= 1).unwrap_or(1);
                Some((u.clone(), d.file_path.clone(), page))
            }
            _ => None,
        })
        .collect()
}


/// PDF underlays some CAD programs save under the class name PDFREFERENCE
/// instead of PDFUNDERLAY. Open CAD Studio's reader keeps them as unknown
/// objects, so it neither draws them nor gives the plugin their placement.
/// Their data is read here from the saved drawing file and decoded with the
/// reader's own underlay decoder. Returns the underlays (same handle and
/// properties as the unknown objects), or why they cannot be read.
fn pdfreference_underlays(host: &dyn HostApi, only: &[Handle]) -> Result<Vec<(Underlay, String, usize)>, String> {
    use codec::io::dwg::dwg_stream_readers::object_reader::{entities as dwg_entities, DwgObjectReader};
    let doc = host.document();
    let wanted: Vec<(Handle, codec::entities::EntityCommon)> = doc
        .entities()
        .filter_map(|e| match e {
            EntityType::Unknown(u) if u.dxf_name.eq_ignore_ascii_case("PDFREFERENCE") => Some((u.common.handle, u.common.clone())),
            _ => None,
        })
        .filter(|(h, _)| only.is_empty() || only.contains(h))
        .collect();
    // The CAD may not hand unknown objects to plugins at all: then the saved
    // DWG file is searched for them anyway.
    let path = host.document_path(host.tab_id()).filter(|p| p.is_file());
    let is_dwg = path.as_ref().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dwg")));
    if wanted.is_empty() && !is_dwg {
        return Ok(Vec::new());
    }
    let path = path.ok_or_else(|| {
        tr!("salva prima il disegno su disco: i dati del PDF si leggono dal file DWG", "save the drawing first: the PDF data is read from the DWG file").to_string()
    })?;
    let file_doc = codec::io::dwg::DwgReader::from_file(&path)
        .and_then(|mut r| r.read())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for e in file_doc.entities() {
        let EntityType::Unknown(raw) = e else { continue };
        if !raw.dxf_name.eq_ignore_ascii_case("PDFREFERENCE") || !(only.is_empty() || only.contains(&raw.common.handle)) {
            continue;
        }
        let common = wanted.iter().find(|(h, _)| *h == raw.common.handle).map(|(_, c)| c).unwrap_or(&raw.common);
        let (Some(bytes), Some(ver)) = (raw.raw_dwg_data.as_ref(), raw.dwg_source_version) else { continue };
        let Ok(reader) = DwgObjectReader::new(Vec::new(), ver, Default::default()) else { continue };
        let Ok((tc, mut r)) = reader.read_raw_record(bytes, raw.dwg_handle_bits) else { continue };
        let _ = reader.read_common_entity_data(&mut r, tc);
        let d = dwg_entities::read_underlay(&mut r);
        let mut u = Underlay::new(UnderlayType::Pdf);
        u.common = common.clone();
        u.normal = d.normal;
        u.insertion_point = d.insertion_point;
        u.rotation = d.rotation;
        u.x_scale = d.x_scale;
        u.y_scale = d.y_scale;
        u.z_scale = d.z_scale;
        u.flags = UnderlayDisplayFlags::from_bits_truncate(d.flags);
        u.clip_inverted = u.flags.contains(UnderlayDisplayFlags::CLIP_INSIDE);
        u.contrast = d.contrast;
        u.fade = d.fade;
        u.definition_handle = Handle::new(d.definition_handle);
        u.clip_boundary_vertices = d.clip_boundary_vertices;
        let def = doc.objects.get(&u.definition_handle).or_else(|| file_doc.objects.get(&u.definition_handle));
        if let Some(ObjectType::UnderlayDefinition(def)) = def {
            let page = def.page_name.trim().parse::<usize>().ok().filter(|p| *p >= 1).unwrap_or(1);
            out.push((u, def.file_path.clone(), page));
        }
    }
    Ok(out)
}

/// What the drawing holds, for PT_CONVERT's report: entity types with their
/// count, underlays with their type and whether their definition is found,
/// and the file of every raster image.
fn drawing_summary(host: &dyn HostApi) -> String {
    let doc = host.document();
    let mut counts: Vec<(String, usize)> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for e in doc.entities() {
        let name = e.as_entity().entity_type().to_string();
        match counts.iter_mut().find(|(n, _)| *n == name) {
            Some((_, c)) => *c += 1,
            None => counts.push((name, 1)),
        }
        match e {
            EntityType::Underlay(u) => {
                let def = match doc.objects.get(&u.definition_handle) {
                    Some(ObjectType::UnderlayDefinition(d)) => format!("{:?} \"{}\"", d.underlay_type, d.file_path),
                    Some(_) => "definizione di altro tipo / other definition".into(),
                    None => format!("definizione {:X} mancante / missing", u.definition_handle.value()),
                };
                notes.push(format!("Underlay {:?} → {def}", u.underlay_type));
            }
            EntityType::RasterImage(i) => notes.push(format!("Raster Image \"{}\"", i.file_path)),
            _ => {}
        }
    }
    if counts.is_empty() {
        return tr!("nessuno", "none").into();
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    let mut s = counts.iter().map(|(n, c)| format!("{n} {c}")).collect::<Vec<_>>().join(", ");
    for n in notes.iter().take(10) {
        s.push_str("; ");
        s.push_str(n);
    }
    s
}

fn is_pdf_name(name: &str) -> bool {
    is_pdf(name)
}

/// `PT_CONVERT [folder]`: every PDF underlay (the selected ones, or all)
/// becomes a PDF Tools picture in the same place, with the same scale,
/// rotation and clip, so it shows even when Open CAD Studio cannot find the
/// PDF at the path stored in the drawing, and can be cut and made
/// transparent. The PDF is looked for at the stored path, next to the
/// drawing and, when given, in `folder` and its subfolders.
fn convert_underlays(host: &mut dyn HostApi, folder: Option<&Path>, dpi: f64) {
    let sel = host.selection();
    let mut list = pdf_underlays(host, &sel);
    if list.is_empty() && !sel.is_empty() {
        list = pdf_underlays(host, &[]);
    }
    // PDFs saved as PDFREFERENCE: unknown to the CAD, decoded from the file
    let mut refs = pdfreference_underlays(host, &sel);
    if matches!(&refs, Ok(r) if r.is_empty()) && !sel.is_empty() {
        refs = pdfreference_underlays(host, &[]);
    }
    match refs {
        Ok(r) => list.extend(r),
        Err(e) => host.push_error(&tr!(
            format!("PT_CONVERT: il disegno contiene PDF che Open CAD Studio non riconosce (PDFREFERENCE), ma non riesco a leggerli: {e}"),
            format!("PT_CONVERT: the drawing has PDFs Open CAD Studio does not recognise (PDFREFERENCE), but they cannot be read: {e}")
        )),
    }
    if list.is_empty() {
        let seen = drawing_summary(host);
        host.push_info(&tr!(
            format!("PT_CONVERT: nel disegno non ci sono PDF Underlay da convertire. Oggetti presenti: {seen}."),
            format!("PT_CONVERT: the drawing has no PDF underlays to convert. Objects found: {seen}.")
        ));
        return;
    }
    let dir = dwg_dir(host);
    let index = folder.map(|f| index_folder(f, true, is_pdf_name));
    let (mut done, mut missing, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for (u, stored, page) in list {
        let name = file_name_only(&stored).to_string();
        let found = resolve(&stored, dir.as_deref())
            .or_else(|| index.as_ref().and_then(|ix| ix.get(&name.to_lowercase()).cloned()));
        let Some(pdf) = found else {
            missing.push(stored);
            continue;
        };
        match convert_one(host, &u, &pdf, page, dpi) {
            Ok(h) => done.push(h),
            Err(e) => failed.push(format!("{name}: {e}")),
        }
    }
    if !done.is_empty() {
        host.set_dirty();
        let _ = host.set_selection(&done);
        host.push_info(&tr!(
            format!(
                "PT_CONVERT: {} PDF convertito/i, nella stessa posizione e scala. Ora puoi usare \
                 trasparenza e tagli; Ctrl+Z annulla.",
                done.len()
            ),
            format!(
                "PT_CONVERT: {} PDF(s) converted, in the same place and scale. Transparency and \
                 cuts now work on them; Ctrl+Z undoes.",
                done.len()
            )
        ));
    }
    for f in failed {
        host.push_error(&format!("PT_CONVERT: {f}"));
    }
    if !missing.is_empty() {
        let names = missing.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(", ");
        host.push_error(&tr!(
            format!(
                "PT_CONVERT: PDF non trovato/i: {names}. Né al percorso salvato nel disegno né nella \
                 cartella del disegno. Usa Converti PDF › Cerca in cartella e scegli un file nella \
                 cartella dove si trovano."
            ),
            format!(
                "PT_CONVERT: PDF(s) not found: {names}. Neither at the path stored in the drawing nor \
                 in the drawing's folder. Use Convert PDF › Search in folder and pick a file in the \
                 folder where they are."
            )
        ));
    }
}

/// One underlay → one picture, put in its place in the draw order; the
/// underlay is erased. Returns the picture's handle.
fn convert_one(host: &mut dyn HostApi, u: &Underlay, pdf: &Path, page: usize, dpi: f64) -> Result<Handle, String> {
    if u.normal.z < 0.999_999 {
        return Err(tr!("underlay non sul piano XY, saltato", "underlay not in the XY plane, skipped").into());
    }
    let (png, _dpi, page_pt, (w, h)) = pdf_to_image(host, pdf, page, dpi)?;
    let page_in = (page_pt.0 / 72.0, page_pt.1 / 72.0);
    let place = geom::UnderlayPlace {
        ins: [u.insertion_point.x, u.insertion_point.y, u.insertion_point.z],
        rotation: u.rotation,
        sx: u.x_scale,
        sy: u.y_scale,
    };
    let f = place.image_frame(page_in, w, h);
    let mut img = RasterImage::new(&png, v3(f.ins), w as f64, h as f64);
    img.u_vector = v3(f.u);
    img.v_vector = v3(f.v);
    img.fade = u.fade.min(100);
    img.common = u.common.clone();
    img.common.handle = Handle::NULL;
    img.common.reactors.clear();
    img.common.xdictionary_handle = None;
    let clip: Vec<P2> = u.clip_boundary_vertices.iter().map(|p| [p.x, p.y]).collect();
    if u.flags.contains(UnderlayDisplayFlags::CLIPPING) && clip.len() >= 2 {
        let px = geom::underlay_clip_px(&clip, page_in, w, h);
        if let Some(shape) = geom::shape_from_px(h as f64, &px) {
            set_shape(&mut img, &shape, if u.clip_inverted { ClipMode::Inside } else { ClipMode::Outside });
        }
    }
    host.begin_undo_group("PT_CONVERT");
    let new = host.add_entity(EntityType::RasterImage(img));
    if new.is_null() {
        host.end_undo_group();
        return Err(tr!("il CAD non ha accettato l'immagine (layer bloccato?)", "the CAD did not accept the picture (locked layer?)").into());
    }
    let old = u.common.handle;
    let placed = host.set_selection(&[new]).is_ok() && host.execute_command(&format!("DRAWORDER ABOVE {}", hex(old)));
    if !placed {
        crate::diag::log(&format!("  PT_CONVERT: DRAWORDER ABOVE {} refused", hex(old)));
    }
    host.remove_entity(old);
    host.end_undo_group();
    Ok(new)
}

// ── Find moved files ────────────────────────────────────────────────────────

const FIND_MAX_DEPTH: usize = 8;
const FIND_MAX_FILES: usize = 50_000;

/// Raster files under `root`, by lower-case file name (shallowest wins).
fn index_folder(root: &Path, recurse: bool, want: fn(&str) -> bool) -> HashMap<String, PathBuf> {
    let mut out = HashMap::new();
    let mut queue = VecDeque::from([(root.to_path_buf(), 0usize)]);
    let mut seen = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            seen += 1;
            if seen > FIND_MAX_FILES {
                return out;
            }
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if recurse && depth < FIND_MAX_DEPTH {
                    queue.push_back((path, depth + 1));
                }
            } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if want(name) {
                    out.entry(name.to_lowercase()).or_insert(path);
                }
            }
        }
    }
    out
}

fn find_in_folder(host: &mut dyn HostApi, picked: &Path, recurse: bool) {
    let root = if picked.is_dir() { picked.to_path_buf() } else { picked.parent().map(Path::to_path_buf).unwrap_or_default() };
    if !root.is_dir() {
        host.push_error(&tr!(format!("PT_FIND: la cartella \"{}\" non esiste.", root.display()), format!("PT_FIND: the folder \"{}\" does not exist.", root.display())));
        return;
    }
    let dir = dwg_dir(host);
    let missing: Vec<Group> = groups_for(host, None)
        .into_iter()
        .filter(|g| resolve(&g.path, dir.as_deref()).is_none())
        .collect();
    if missing.is_empty() {
        host.push_info(tr!("PT_FIND: tutte le immagini del disegno hanno il file al suo posto.", "PT_FIND: every image in the drawing has its file in place."));
        return;
    }
    let index = index_folder(&root, recurse, imgsize::is_raster_name);
    let (mut fixed, mut not_found) = (0usize, Vec::new());
    for g in missing {
        let name = file_name_only(&g.path).to_lowercase();
        match index.get(&name) {
            Some(found) => {
                let p = found.to_string_lossy().to_string();
                let dims = imgsize::read_dims(found).ok();
                fixed += relink_group(host, g, &p, dims, "PT_FIND", false);
            }
            None => not_found.push(file_name_only(&g.path).to_string()),
        }
    }
    let mut msg = tr!(format!("PT_FIND: in \"{}\" ricollegate {fixed} immagine/i.", root.display()), format!("PT_FIND: relinked {fixed} image(s) in \"{}\".", root.display()));
    if !not_found.is_empty() {
        msg.push_str(&tr!(format!(" Non trovati: {}.", not_found.join(", ")), format!(" Not found: {}.", not_found.join(", "))));
    }
    host.push_info(&msg);
}

/// Write the manual next to the temporary files and open it with the
/// system's PDF viewer.
fn open_manual(host: &mut dyn HostApi) {
    let lang = crate::i18n::current().code();
    let path = std::env::temp_dir().join(format!("PDFTools_manual_{lang}_{}.pdf", env!("CARGO_PKG_VERSION")));
    let shown = path.display().to_string();
    if let Err(e) = std::fs::write(&path, crate::manual::pdf()) {
        host.push_error(&tr!(
            format!("PT_MANUAL: non riesco a scrivere il manuale in {shown}: {e}"),
            format!("PT_MANUAL: cannot write the manual to {shown}: {e}")
        ));
        return;
    }
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("cmd").args(["/C", "start", ""]).arg(&path).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(&path).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(&path).spawn();
    match r {
        Ok(_) => host.push_info(&tr!(
            format!("PT_MANUAL: manuale aperto ({shown})."),
            format!("PT_MANUAL: manual opened ({shown}).")
        )),
        Err(e) => host.push_error(&tr!(
            format!("PT_MANUAL: il manuale è in {shown} ma non riesco ad aprirlo ({e}): aprilo a mano."),
            format!("PT_MANUAL: the manual is at {shown} but cannot be opened ({e}): open it by hand.")
        )),
    }
}
