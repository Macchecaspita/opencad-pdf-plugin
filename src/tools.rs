//! Interactive tools: picking an image, drawing the clip window, dragging a
//! corner, and the dialogs. Interactive callbacks get no host access, so each
//! tool works on a snapshot taken when it starts and ends by handing the host
//! an apply command (see `commands.rs`).

use std::collections::HashMap;
use std::sync::Mutex;

use ocs_plugin_api::dialog::{DialogControl, DialogDef, DialogResponse, DialogValue};
use ocs_plugin_api::host::codec;
use ocs_plugin_api::host::{CommandStep, HostApi, InteractiveCommand, PreviewWire};

use codec::entities::RasterImage;
use codec::Handle;

use crate::commands::{self, frame, join_handles, visible_px};
use crate::geom::{self, Frame, P2, P3};
use crate::imgsize::EXTENSIONS;

const CYAN: [f32; 4] = [0.43, 0.72, 0.93, 1.0];
const GREEN: [f32; 4] = [0.35, 0.85, 0.45, 1.0];
const RED: [f32; 4] = [0.95, 0.35, 0.30, 1.0];
const ORANGE: [f32; 4] = [1.0, 0.65, 0.2, 1.0];
const GREY: [f32; 4] = [0.6, 0.6, 0.62, 0.8];

/// What a tool needs to know about one image.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub handle: Handle,
    pub frame: Frame,
    /// Visible part, pixel space.
    pub visible: Vec<P2>,
    pub name: String,
}

impl Snapshot {
    fn of(img: &RasterImage) -> Self {
        Snapshot {
            handle: img.common.handle,
            frame: frame(img),
            visible: visible_px(img),
            name: commands::file_name_only(&img.file_path).to_string(),
        }
    }

    fn outline(&self) -> Vec<P3> {
        ring(self.frame.corners().to_vec())
    }

    fn visible_outline(&self) -> Vec<P3> {
        ring(self.visible.iter().map(|&p| self.frame.to_world(p)).collect())
    }

    /// World corners of the visible part's bounding box, in pixel and world
    /// coordinates, counter-clockwise from bottom-left.
    fn visible_corners(&self) -> ([P2; 4], [P3; 4]) {
        let (lo, hi) = geom::bbox(&self.visible).unwrap_or(([0.0, 0.0], [self.frame.w, self.frame.h]));
        let px = [lo, [hi[0], lo[1]], hi, [lo[0], hi[1]]];
        (px, px.map(|p| self.frame.to_world(p)))
    }
}

fn ring(mut pts: Vec<P3>) -> Vec<P3> {
    if let Some(&f) = pts.first() {
        pts.push(f);
    }
    pts
}

/// Snapshot every raster image in the drawing.
pub fn snapshots(host: &dyn HostApi) -> Vec<Snapshot> {
    commands::all_images(host).iter().map(Snapshot::of).collect()
}

/// Index of the topmost image under a world point.
fn hit(images: &[Snapshot], pt: P3) -> Option<usize> {
    images.iter().rposition(|s| s.frame.contains(pt))
}

fn index_of(images: &[Snapshot], h: Handle) -> Option<usize> {
    images.iter().position(|s| s.handle == h)
}

fn with_msg(msg: &Option<String>, prompt: String) -> String {
    match msg {
        Some(m) => format!("{m}  |  {prompt}"),
        None => prompt,
    }
}

// ── Pick one image, then dispatch `<verb> <handle>` ────────────────────────

pub struct PickTool {
    images: Vec<Snapshot>,
    verb: &'static str,
    what: &'static str,
    msg: Option<String>,
}

/// Arguments of a command handed to the host as a bare verb (see
/// [`deferred`]).
static DEFERRED: Mutex<Option<(String, String)>> = Mutex::new(None);

/// Hand `verb args` to the host as the bare `verb`, keeping `args` here.
///
/// Needed when the command opens a dialog or a new interactive step: the
/// host runs a multi-word line by dispatching it and then feeding the words
/// after the verb — and a final Enter — to whatever command is active, which
/// is the step just opened. That Enter ended the step at once (the dialog
/// still showed, but its button then did nothing). A single word is
/// dispatched with nothing fed after it.
pub fn deferred(verb: &str, args: String) -> CommandStep {
    *DEFERRED.lock().unwrap_or_else(|e| e.into_inner()) = Some((verb.to_string(), args));
    CommandStep::Dispatch(verb.to_string())
}

/// The arguments [`deferred`] kept for `verb`, once.
pub fn take_deferred(verb: &str) -> Option<String> {
    let mut slot = DEFERRED.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|(v, _)| v.eq_ignore_ascii_case(verb)) {
        return slot.take().map(|(_, a)| a);
    }
    None
}

impl PickTool {
    pub fn new(images: Vec<Snapshot>, verb: &'static str, what: &'static str) -> Self {
        PickTool { images, verb, what, msg: None }
    }

    fn take(&mut self, idx: Option<usize>) -> CommandStep {
        match idx {
            Some(i) => deferred(self.verb, format!("{:X}", self.images[i].handle.value())),
            None => {
                self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into());
                CommandStep::NeedPoint
            }
        }
    }
}

impl InteractiveCommand for PickTool {
    fn prompt(&self) -> String {
        with_msg(&self.msg, tr!(format!("Seleziona l'immagine da {} (Invio per annullare)", self.what), format!("Select the image to {} (Enter to cancel)", self.what)))
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let i = hit(&self.images, pt);
        self.take(i)
    }
    fn needs_object_pick(&self) -> bool {
        true
    }
    fn on_object_pick(&mut self, handle: Handle, pt: [f64; 3]) -> CommandStep {
        let i = index_of(&self.images, handle).or_else(|| hit(&self.images, pt));
        self.take(i)
    }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        hit(&self.images, pt)
            .map(|i| vec![PreviewWire::with_color(self.images[i].outline(), CYAN)])
            .unwrap_or_default()
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
}

// ── Rectangular clip / hole / cut ──────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipKind {
    /// Keep what is inside the window.
    Keep,
    /// Hide what is inside the window.
    Hole,
    /// Split the window off into a new image entity.
    Cut,
}

impl ClipKind {
    pub fn keyword(self) -> &'static str {
        match self {
            ClipKind::Keep => "KEEP",
            ClipKind::Hole => "HOLE",
            ClipKind::Cut => "CUT",
        }
    }
    fn name(self) -> &'static str {
        match self {
            ClipKind::Keep => "PT_CLIP",
            ClipKind::Hole => "PT_CLIPHOLE",
            ClipKind::Cut => "PT_CUT",
        }
    }
    fn poly_name(self) -> &'static str {
        match self {
            ClipKind::Keep => "PT_CLIPPOLY",
            ClipKind::Hole => "PT_HOLEPOLY",
            ClipKind::Cut => "PT_CUTPOLY",
        }
    }
    pub fn pline_name(self) -> &'static str {
        match self {
            ClipKind::Keep => "PT_CLIPPL",
            ClipKind::Hole => "PT_HOLEPL",
            ClipKind::Cut => "PT_CUTPL",
        }
    }
    fn color(self) -> [f32; 4] {
        match self {
            ClipKind::Keep => GREEN,
            ClipKind::Hole => RED,
            ClipKind::Cut => ORANGE,
        }
    }
}

pub struct ClipTool {
    images: Vec<Snapshot>,
    kind: ClipKind,
    target: Option<usize>,
    first: Option<P3>,
    msg: Option<String>,
}

impl ClipTool {
    pub fn new(images: Vec<Snapshot>, kind: ClipKind, preselected: Option<Handle>) -> Self {
        let target = preselected.and_then(|h| index_of(&images, h));
        ClipTool { images, kind, target, first: None, msg: None }
    }

    fn choose(&mut self, idx: Option<usize>) -> CommandStep {
        match idx {
            Some(i) => {
                self.target = Some(i);
                self.msg = None;
            }
            None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
        }
        CommandStep::NeedPoint
    }
}

impl InteractiveCommand for ClipTool {
    fn prompt(&self) -> String {
        let p = match (self.target, self.first) {
            (None, _) => tr!(format!("{}: seleziona l'immagine", self.kind.name()), format!("{}: select the image", self.kind.name())),
            (Some(_), None) => tr!(format!("{}: primo angolo del rettangolo", self.kind.name()), format!("{}: first corner of the rectangle", self.kind.name())),
            (Some(_), Some(_)) => tr!(format!("{}: angolo opposto", self.kind.name()), format!("{}: opposite corner", self.kind.name())),
        };
        with_msg(&self.msg, p)
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let Some(t) = self.target else {
            let i = hit(&self.images, pt);
            return self.choose(i);
        };
        let Some(p1) = self.first else {
            self.first = Some(pt);
            return CommandStep::NeedPoint;
        };
        if (p1[0] - pt[0]).abs() < 1e-12 || (p1[1] - pt[1]).abs() < 1e-12 {
            self.msg = Some(tr!("il rettangolo ha area nulla", "the rectangle has zero area").into());
            return CommandStep::NeedPoint;
        }
        CommandStep::Dispatch(format!(
            "PT_CLIPAPPLY {:X} {} {} {} {} {} {}",
            self.images[t].handle.value(),
            self.kind.keyword(),
            p1[0],
            p1[1],
            pt[0],
            pt[1],
            p1[2]
        ))
    }

    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }

    fn needs_object_pick(&self) -> bool {
        self.target.is_none()
    }

    fn on_object_pick(&mut self, handle: Handle, pt: [f64; 3]) -> CommandStep {
        let i = index_of(&self.images, handle).or_else(|| hit(&self.images, pt));
        self.choose(i)
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        match (self.target, self.first) {
            (None, _) => hit(&self.images, pt)
                .map(|i| vec![PreviewWire::with_color(self.images[i].outline(), CYAN)])
                .unwrap_or_default(),
            (Some(t), None) => vec![
                PreviewWire::with_color(self.images[t].outline(), GREY),
                PreviewWire::with_color(self.images[t].visible_outline(), CYAN),
            ],
            (Some(t), Some(p1)) => {
                let z = p1[2];
                let rect = vec![
                    [p1[0], p1[1], z],
                    [pt[0], p1[1], z],
                    [pt[0], pt[1], z],
                    [p1[0], pt[1], z],
                    [p1[0], p1[1], z],
                ];
                vec![
                    PreviewWire::with_color(self.images[t].outline(), GREY),
                    PreviewWire::with_color(rect, self.kind.color()),
                ]
            }
        }
    }
}

// ── Polygon drawn point by point ───────────────────────────────────────────

/// Pick an image, then click the polygon's vertices; Enter (or a click on
/// the first vertex) closes it.
pub struct PolyClipTool {
    images: Vec<Snapshot>,
    kind: ClipKind,
    target: Option<usize>,
    pts: Vec<P3>,
    msg: Option<String>,
}

impl PolyClipTool {
    pub fn new(images: Vec<Snapshot>, kind: ClipKind, preselected: Option<Handle>) -> Self {
        let target = preselected.and_then(|h| index_of(&images, h));
        PolyClipTool { images, kind, target, pts: Vec::new(), msg: None }
    }

    /// A click this close to the first vertex closes the polygon.
    fn close_tolerance(&self) -> f64 {
        let t = self.target.unwrap_or(0);
        let (w, h) = self.images[t].frame.world_size();
        (w.hypot(h) * 0.015).max(1e-9)
    }

    fn finish(&mut self) -> CommandStep {
        if self.pts.len() < 3 {
            self.msg = Some(tr!("servono almeno 3 vertici", "at least 3 vertices are needed").into());
            return CommandStep::NeedPoint;
        }
        let t = self.target.expect("target chosen before vertices");
        commands::set_pending_poly(std::mem::take(&mut self.pts));
        CommandStep::Dispatch(format!(
            "PT_CLIPPOLYAPPLY {:X} {}",
            self.images[t].handle.value(),
            self.kind.keyword()
        ))
    }

    fn choose(&mut self, idx: Option<usize>) -> CommandStep {
        match idx {
            Some(i) => {
                self.target = Some(i);
                self.msg = None;
            }
            None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
        }
        CommandStep::NeedPoint
    }
}

impl InteractiveCommand for PolyClipTool {
    fn prompt(&self) -> String {
        let name = self.kind.poly_name();
        let p = match (self.target, self.pts.len()) {
            (None, _) => tr!(format!("{name}: seleziona l'immagine"), format!("{name}: select the image")),
            (Some(_), 0) => tr!(format!("{name}: primo vertice del poligono"), format!("{name}: first vertex of the polygon")),
            (Some(_), n) if n < 3 => tr!(format!("{name}: vertice {} (Esc per annullare)", n + 1), format!("{name}: vertex {} (Esc to cancel)", n + 1)),
            (Some(_), n) => tr!(
                format!("{name}: vertice {} — Invio o clic sul primo vertice per chiudere", n + 1),
                format!("{name}: vertex {} — Enter or click the first vertex to close", n + 1)
            ),
        };
        with_msg(&self.msg, p)
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        if self.target.is_none() {
            let i = hit(&self.images, pt);
            return self.choose(i);
        }
        if self.pts.len() >= 3 {
            let f = self.pts[0];
            if (f[0] - pt[0]).hypot(f[1] - pt[1]) <= self.close_tolerance() {
                return self.finish();
            }
        }
        if let Some(l) = self.pts.last() {
            if (l[0] - pt[0]).abs() < 1e-12 && (l[1] - pt[1]).abs() < 1e-12 {
                return CommandStep::NeedPoint; // double click on the same spot
            }
        }
        self.msg = None;
        self.pts.push(pt);
        CommandStep::NeedPoint
    }

    fn on_enter(&mut self) -> CommandStep {
        if self.target.is_none() || self.pts.is_empty() {
            return CommandStep::Cancel;
        }
        self.finish()
    }

    fn needs_object_pick(&self) -> bool {
        self.target.is_none()
    }

    fn on_object_pick(&mut self, handle: Handle, pt: [f64; 3]) -> CommandStep {
        let i = index_of(&self.images, handle).or_else(|| hit(&self.images, pt));
        self.choose(i)
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let Some(t) = self.target else {
            return hit(&self.images, pt)
                .map(|i| vec![PreviewWire::with_color(self.images[i].outline(), CYAN)])
                .unwrap_or_default();
        };
        let mut wires = vec![PreviewWire::with_color(self.images[t].outline(), GREY)];
        if self.pts.is_empty() {
            return wires;
        }
        let mut path = self.pts.clone();
        path.push(pt);
        if self.pts.len() >= 2 {
            path.push(self.pts[0]);
        }
        wires.push(PreviewWire::with_color(path, self.kind.color()));
        if self.pts.len() >= 3 {
            wires.push(PreviewWire::circle(self.pts[0], self.close_tolerance(), Some(self.kind.color())));
        }
        wires
    }
}

// ── Existing closed polyline / circle / ellipse ────────────────────────────

/// Pick an image, then a closed outline already in the drawing (or click
/// inside one).
pub struct PlineClipTool {
    images: Vec<Snapshot>,
    shapes: Vec<(Handle, Vec<P3>)>,
    kind: ClipKind,
    target: Option<usize>,
    msg: Option<String>,
}

impl PlineClipTool {
    pub fn new(images: Vec<Snapshot>, shapes: Vec<(Handle, Vec<P3>)>, kind: ClipKind, preselected: Option<Handle>) -> Self {
        let target = preselected.and_then(|h| index_of(&images, h));
        PlineClipTool { images, shapes, kind, target, msg: None }
    }

    /// The smallest outline containing a point.
    fn shape_at(&self, pt: P3) -> Option<usize> {
        self.shapes
            .iter()
            .enumerate()
            .filter(|(_, (_, ring))| {
                let r: Vec<P2> = ring.iter().map(|p| [p[0], p[1]]).collect();
                geom::point_in_polygon(&r, [pt[0], pt[1]])
            })
            .min_by(|a, b| {
                let area = |ring: &Vec<P3>| {
                    let r: Vec<P2> = ring.iter().map(|p| [p[0], p[1]]).collect();
                    geom::signed_area(&r).abs()
                };
                area(&a.1 .1).total_cmp(&area(&b.1 .1))
            })
            .map(|(i, _)| i)
    }

    fn take_shape(&mut self, idx: Option<usize>) -> CommandStep {
        let (Some(t), Some(i)) = (self.target, idx) else {
            self.msg = Some(tr!("non è una polilinea chiusa, un cerchio o un'ellisse", "not a closed polyline, circle or ellipse").into());
            return CommandStep::NeedPoint;
        };
        commands::set_pending_poly(self.shapes[i].1.clone());
        CommandStep::Dispatch(format!(
            "PT_CLIPPOLYAPPLY {:X} {}",
            self.images[t].handle.value(),
            self.kind.keyword()
        ))
    }

    fn ring(&self, i: usize) -> Vec<P3> {
        ring(self.shapes[i].1.clone())
    }
}

impl InteractiveCommand for PlineClipTool {
    fn prompt(&self) -> String {
        let name = self.kind.pline_name();
        let p = match self.target {
            None => tr!(format!("{name}: seleziona l'immagine"), format!("{name}: select the image")),
            Some(_) => tr!(
                format!("{name}: seleziona la polilinea chiusa (o clicca al suo interno)"),
                format!("{name}: select the closed polyline (or click inside it)")
            ),
        };
        with_msg(&self.msg, p)
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        match self.target {
            None => {
                match hit(&self.images, pt) {
                    Some(i) => {
                        self.target = Some(i);
                        self.msg = None;
                    }
                    None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
                }
                CommandStep::NeedPoint
            }
            Some(_) => {
                let i = self.shape_at(pt);
                self.take_shape(i)
            }
        }
    }

    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }

    fn needs_object_pick(&self) -> bool {
        true
    }

    fn on_object_pick(&mut self, handle: Handle, pt: [f64; 3]) -> CommandStep {
        match self.target {
            None => {
                match index_of(&self.images, handle).or_else(|| hit(&self.images, pt)) {
                    Some(i) => {
                        self.target = Some(i);
                        self.msg = None;
                    }
                    None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
                }
                CommandStep::NeedPoint
            }
            Some(_) => {
                let i = self.shapes.iter().position(|(h, _)| *h == handle).or_else(|| self.shape_at(pt));
                self.take_shape(i)
            }
        }
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        match self.target {
            None => hit(&self.images, pt)
                .map(|i| vec![PreviewWire::with_color(self.images[i].outline(), CYAN)])
                .unwrap_or_default(),
            Some(t) => {
                let mut w = vec![PreviewWire::with_color(self.images[t].outline(), GREY)];
                if let Some(i) = self.shape_at(pt) {
                    w.push(PreviewWire::with_color(self.ring(i), self.kind.color()));
                }
                w
            }
        }
    }
}

// ── Cut along an open line, side to side ───────────────────────────────────

/// Pick a PDF, draw the cut line by clicks (Enter ends it) or pick a line /
/// open polyline already in the drawing, then click the side to keep.
/// `split`: keep both sides, the clicked one as a new picture.
pub struct CutLineTool {
    images: Vec<Snapshot>,
    lines: Vec<(Handle, Vec<P3>)>,
    split: bool,
    target: Option<usize>,
    pts: Vec<P3>,
    /// The finished line, waiting for the side.
    line: Option<Vec<P3>>,
    msg: Option<String>,
}

impl CutLineTool {
    pub fn new(images: Vec<Snapshot>, lines: Vec<(Handle, Vec<P3>)>, split: bool, preselected: Option<Handle>) -> Self {
        let target = preselected.and_then(|h| index_of(&images, h));
        CutLineTool { images, lines, split, target, pts: Vec::new(), line: None, msg: None }
    }

    fn name(&self) -> &'static str {
        if self.split {
            "PT_SPLITLINE"
        } else {
            "PT_CUTLINE"
        }
    }

    fn color(&self) -> [f32; 4] {
        if self.split {
            ORANGE
        } else {
            GREEN
        }
    }

    /// The side of the line holding `pt`, in world coordinates.
    fn side(&self, line: &[P3], pt: P3) -> Result<Vec<P3>, geom::LineCutError> {
        let s = &self.images[self.target.expect("image chosen")];
        let f = s.frame;
        let px: Vec<P2> = line.iter().filter_map(|&p| f.to_pixel(p)).collect();
        let pick = f.to_pixel(pt).ok_or(geom::LineCutError::OnLine)?;
        let side = geom::line_side(&px, f.w, f.h, pick)?;
        Ok(side.into_iter().map(|p| f.to_world(p)).collect())
    }

    fn error_text(e: geom::LineCutError) -> &'static str {
        match e {
            geom::LineCutError::TooShort => tr!("servono almeno 2 punti", "at least 2 points are needed"),
            geom::LineCutError::Crossing => tr!(
                "la linea (o il suo prolungamento fino ai bordi) si incrocia: disegnala da lato a lato",
                "the line (or its extension to the edges) crosses itself: draw it from side to side"
            ),
            geom::LineCutError::OnLine => tr!("clicca da una parte della linea, non sopra", "click on one side of the line, not on it"),
        }
    }

    fn end_line(&mut self, line: Vec<P3>) -> CommandStep {
        if line.len() < 2 {
            self.msg = Some(Self::error_text(geom::LineCutError::TooShort).into());
            return CommandStep::NeedPoint;
        }
        // check the extensions now, before asking for the side
        let s = &self.images[self.target.expect("image chosen")];
        let px: Vec<P2> = line.iter().filter_map(|&p| s.frame.to_pixel(p)).collect();
        if let Err(e) = geom::line_sides(&px, s.frame.w, s.frame.h) {
            self.msg = Some(Self::error_text(e).into());
            self.pts.clear();
            return CommandStep::NeedPoint;
        }
        self.msg = None;
        self.line = Some(line);
        CommandStep::NeedPoint
    }

    fn choose_image(&mut self, idx: Option<usize>) -> CommandStep {
        match idx {
            Some(i) => {
                self.target = Some(i);
                self.msg = None;
            }
            None => self.msg = Some(tr!("non è un PDF o un'immagine", "not a PDF or image").into()),
        }
        CommandStep::NeedPoint
    }

    fn add_point(&mut self, pt: P3) -> CommandStep {
        if let Some(l) = self.pts.last() {
            if (l[0] - pt[0]).abs() < 1e-12 && (l[1] - pt[1]).abs() < 1e-12 {
                return CommandStep::NeedPoint; // double click on the same spot
            }
        }
        self.msg = None;
        self.pts.push(pt);
        CommandStep::NeedPoint
    }

    fn pick_side(&mut self, pt: P3) -> CommandStep {
        let line = self.line.clone().expect("line finished");
        match self.side(&line, pt) {
            Ok(side) => {
                let t = self.target.expect("image chosen");
                commands::set_pending_poly(side);
                CommandStep::Dispatch(format!(
                    "PT_CLIPPOLYAPPLY {:X} {}",
                    self.images[t].handle.value(),
                    if self.split { "CUTLINE" } else { "KEEPLINE" }
                ))
            }
            Err(e) => {
                self.msg = Some(Self::error_text(e).into());
                CommandStep::NeedPoint
            }
        }
    }
}

impl InteractiveCommand for CutLineTool {
    fn prompt(&self) -> String {
        let name = self.name();
        let p = match (self.target, self.pts.len(), &self.line) {
            (None, _, _) => tr!(format!("{name}: seleziona il PDF da tagliare"), format!("{name}: select the PDF to cut")),
            (Some(_), _, Some(_)) if self.split => tr!(
                format!("{name}: clicca la parte che diventa un PDF separato"),
                format!("{name}: click the part that becomes a separate PDF")
            ),
            (Some(_), _, Some(_)) => tr!(format!("{name}: clicca la parte da tenere"), format!("{name}: click the part to keep")),
            (Some(_), 0, None) => tr!(
                format!("{name}: primo punto della linea di taglio, oppure seleziona una linea o polilinea aperta"),
                format!("{name}: first point of the cut line, or select a line or open polyline")
            ),
            (Some(_), 1, None) => tr!(format!("{name}: punto successivo"), format!("{name}: next point")),
            (Some(_), _, None) => tr!(
                format!("{name}: punto successivo — Invio per finire la linea"),
                format!("{name}: next point — Enter to finish the line")
            ),
        };
        with_msg(&self.msg, p)
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        if self.target.is_none() {
            let i = hit(&self.images, pt);
            return self.choose_image(i);
        }
        if self.line.is_some() {
            return self.pick_side(pt);
        }
        self.add_point(pt)
    }

    fn on_enter(&mut self) -> CommandStep {
        if self.target.is_none() || (self.pts.is_empty() && self.line.is_none()) {
            return CommandStep::Cancel;
        }
        if self.line.is_some() {
            return CommandStep::NeedPoint;
        }
        let line = std::mem::take(&mut self.pts);
        self.end_line(line)
    }

    fn needs_object_pick(&self) -> bool {
        self.target.is_none() || (self.pts.is_empty() && self.line.is_none())
    }

    fn on_object_pick(&mut self, handle: Handle, pt: [f64; 3]) -> CommandStep {
        if self.target.is_none() {
            let i = index_of(&self.images, handle).or_else(|| hit(&self.images, pt));
            return self.choose_image(i);
        }
        // an existing line or open polyline; anything else is a first point
        match self.lines.iter().find(|(h, _)| *h == handle) {
            Some((_, l)) if self.pts.is_empty() && self.line.is_none() => {
                let l = l.clone();
                self.end_line(l)
            }
            _ => self.on_point(pt),
        }
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let Some(t) = self.target else {
            return hit(&self.images, pt)
                .map(|i| vec![PreviewWire::with_color(self.images[i].outline(), CYAN)])
                .unwrap_or_default();
        };
        let s = &self.images[t];
        let mut wires = vec![PreviewWire::with_color(s.visible_outline(), GREY)];
        if let Some(line) = &self.line {
            wires.push(PreviewWire::with_color(line.clone(), RED));
            if let Ok(side) = self.side(line, pt) {
                // the chosen part, trimmed to the picture
                let px: Vec<P2> = side.iter().filter_map(|&p| s.frame.to_pixel(p)).collect();
                let on_pic = geom::clip_convex(&px, &s.frame.full_px());
                if on_pic.len() >= 3 {
                    wires.push(PreviewWire::with_color(ring(on_pic.iter().map(|&p| s.frame.to_world(p)).collect()), self.color()));
                }
            }
            return wires;
        }
        if self.pts.is_empty() {
            if let Some((_, l)) = self.lines.iter().find(|(_, l)| near_line(l, pt, s)) {
                wires.push(PreviewWire::with_color(l.clone(), RED));
            }
            return wires;
        }
        let mut path = self.pts.clone();
        path.push(pt);
        wires.push(PreviewWire::with_color(path, RED));
        wires
    }
}

/// Whether `pt` is close to the line `l` (1% of the picture's diagonal).
fn near_line(l: &[P3], pt: P3, s: &Snapshot) -> bool {
    let (w, h) = s.frame.world_size();
    let tol = w.hypot(h) * 0.01;
    l.windows(2).any(|seg| {
        let (a, b) = (seg[0], seg[1]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l2 = dx * dx + dy * dy;
        if l2 <= 0.0 {
            return false;
        }
        let t = (((pt[0] - a[0]) * dx + (pt[1] - a[1]) * dy) / l2).clamp(0.0, 1.0);
        (a[0] + dx * t - pt[0]).hypot(a[1] + dy * t - pt[1]) <= tol
    })
}

// ── Proportional resize by dragging a corner ───────────────────────────────

pub struct ResizeTool {
    images: Vec<Snapshot>,
    target: Option<usize>,
    /// Fixed corner (pixel, world) and the dragged opposite corner (world).
    anchor: Option<(P2, P3, P3)>,
    msg: Option<String>,
}

impl ResizeTool {
    pub fn new(images: Vec<Snapshot>, preselected: Option<Handle>) -> Self {
        let target = preselected.and_then(|h| index_of(&images, h));
        ResizeTool { images, target, anchor: None, msg: None }
    }

    fn nearest_corner(&self, t: usize, pt: P3) -> (usize, [P2; 4], [P3; 4]) {
        let (px, w) = self.images[t].visible_corners();
        (geom::nearest(&w, pt), px, w)
    }
}

impl InteractiveCommand for ResizeTool {
    fn prompt(&self) -> String {
        let p = match (self.target, self.anchor) {
            (None, _) => tr!("PT_RESIZE: seleziona l'immagine", "PT_RESIZE: select the image").to_string(),
            (Some(_), None) => tr!(
                "PT_RESIZE: clicca vicino all'angolo che deve restare fermo",
                "PT_RESIZE: click near the corner that must stay fixed"
            )
            .to_string(),
            (Some(_), Some(_)) => tr!(
                "PT_RESIZE: porta l'angolo opposto alla nuova posizione",
                "PT_RESIZE: move the opposite corner to its new position"
            )
            .to_string(),
        };
        with_msg(&self.msg, p)
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let Some(t) = self.target else {
            match hit(&self.images, pt) {
                Some(i) => {
                    self.target = Some(i);
                    self.msg = None;
                }
                None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
            }
            return CommandStep::NeedPoint;
        };
        let Some((anchor_px, anchor_w, opp_w)) = self.anchor else {
            let (i, px, w) = self.nearest_corner(t, pt);
            self.anchor = Some((px[i], w[i], w[(i + 2) % 4]));
            return CommandStep::NeedPoint;
        };
        let k = geom::drag_factor(anchor_w, opp_w, pt);
        if !(k.is_finite() && k > 1e-6) {
            self.msg = Some(tr!("porta l'angolo dalla parte dell'immagine", "move the corner towards the image").into());
            return CommandStep::NeedPoint;
        }
        CommandStep::Dispatch(format!(
            "PT_SCALEAPPLY {:X} {} {} {} {}",
            self.images[t].handle.value(),
            anchor_px[0],
            anchor_px[1],
            k,
            k
        ))
    }

    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }

    fn needs_object_pick(&self) -> bool {
        self.target.is_none()
    }

    fn on_object_pick(&mut self, handle: Handle, pt: [f64; 3]) -> CommandStep {
        match index_of(&self.images, handle).or_else(|| hit(&self.images, pt)) {
            Some(i) => {
                self.target = Some(i);
                self.msg = None;
            }
            None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
        }
        CommandStep::NeedPoint
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let Some(t) = self.target else {
            return hit(&self.images, pt)
                .map(|i| vec![PreviewWire::with_color(self.images[i].outline(), CYAN)])
                .unwrap_or_default();
        };
        let snap = &self.images[t];
        match self.anchor {
            None => {
                let (i, _, w) = self.nearest_corner(t, pt);
                let (fw, fh) = snap.frame.world_size();
                let r = (fw.hypot(fh) * 0.02).max(1e-9);
                vec![
                    PreviewWire::with_color(snap.visible_outline(), CYAN),
                    PreviewWire::circle(w[i], r, Some(ORANGE)),
                ]
            }
            Some((anchor_px, anchor_w, opp_w)) => {
                let k = geom::drag_factor(anchor_w, opp_w, pt);
                if !(k.is_finite() && k > 1e-6) {
                    return vec![PreviewWire::with_color(snap.visible_outline(), GREY)];
                }
                let (ins, u, v) = snap.frame.scaled(anchor_px, k, k);
                let scaled = Frame { ins, u, v, ..snap.frame };
                let vis = ring(snap.visible.iter().map(|&p| scaled.to_world(p)).collect());
                vec![
                    PreviewWire::with_color(snap.visible_outline(), GREY),
                    PreviewWire::with_color(vis, ORANGE),
                    PreviewWire::line(anchor_w, pt, Some(GREY)),
                ]
            }
        }
    }
}

// ── Dialog helpers ──────────────────────────────────────────────────────────

fn number(id: &str, label: &str, default: f64) -> DialogControl {
    DialogControl::Number {
        id: id.into(),
        label: label.into(),
        default,
        min: Some(0.0),
        max: None,
        step: None,
    }
}

fn choice(id: &str, label: &str, options: &[&str], default_index: usize) -> DialogControl {
    DialogControl::Choice {
        id: id.into(),
        label: label.into(),
        options: options.iter().map(|s| s.to_string()).collect(),
        default_index,
    }
}

fn info(text: String) -> DialogControl {
    DialogControl::InfoText { text, align_h: None }
}

fn get_num(m: &HashMap<String, DialogValue>, id: &str) -> Option<f64> {
    match m.get(id)? {
        DialogValue::Number(v) => Some(*v),
        DialogValue::Text(s) => s.trim().replace(',', ".").parse().ok(),
        _ => None,
    }
}

fn get_choice(m: &HashMap<String, DialogValue>, id: &str) -> usize {
    match m.get(id) {
        Some(DialogValue::Choice { index, .. }) => *index,
        Some(DialogValue::Number(v)) => *v as usize,
        _ => 0,
    }
}

fn get_bool(m: &HashMap<String, DialogValue>, id: &str, default: bool) -> bool {
    match m.get(id) {
        Some(DialogValue::Bool(b)) => *b,
        _ => default,
    }
}

fn get_path(m: &HashMap<String, DialogValue>, id: &str) -> Option<String> {
    match m.get(id)? {
        DialogValue::FilePath(s) | DialogValue::Text(s) => {
            let s = s.trim().trim_matches('"').to_string();
            (!s.is_empty()).then_some(s)
        }
        _ => None,
    }
}

// ── PT_SIZE dialog ──────────────────────────────────────────────────────────

/// Choice lists: (code sent to the apply command, label in the interface language).
type Options = &'static [(&'static str, fn() -> &'static str)];

fn labels(opts: Options) -> Vec<&'static str> {
    opts.iter().map(|o| (o.1)()).collect()
}

const SIZE_MODES: Options = &[
    ("W", || tr!("Larghezza (proporzionale)", "Width (proportional)")),
    ("H", || tr!("Altezza (proporzionale)", "Height (proportional)")),
    ("WH", || tr!("Larghezza e altezza (libere)", "Width and height (free)")),
    ("F", || tr!("Fattore di scala", "Scale factor")),
    ("DPI", || tr!("Risoluzione di stampa (DPI)", "Print resolution (DPI)")),
];
pub const UNITS: Options = &[
    ("MM", || tr!("millimetri", "millimetres")),
    ("CM", || tr!("centimetri", "centimetres")),
    ("M", || tr!("metri", "metres")),
    ("IN", || tr!("pollici", "inches")),
];
const ANCHORS: Options = &[("BL", || tr!("Angolo in basso a sinistra", "Bottom-left corner")), ("CTR", || tr!("Centro", "Centre"))];

pub struct SizeDialog {
    handles: Vec<Handle>,
    def: DialogDef,
    done: bool,
}

impl SizeDialog {
    pub fn new(handles: Vec<Handle>, first: &RasterImage) -> Self {
        let f = frame(first);
        let (w, h) = f.world_size();
        let clipped = commands::clip_active(first);
        let (n, name) = (handles.len(), commands::file_name_only(&first.file_path));
        let (px_w, px_h) = (first.size.x as u64, first.size.y as u64);
        let header = tr!(
            format!("{n} immagine/i. {name}: {px_w} × {px_h} px, cornice {w:.4} × {h:.4} unità di disegno."),
            format!("{n} image(s). {name}: {px_w} × {px_h} px, frame {w:.4} × {h:.4} drawing units.")
        );
        let mut def = DialogDef::new(tr!("Dimensioni immagine raster", "Raster image size"))
            .with_control(info(header))
            .with_control(choice("mode", tr!("Modo", "Mode"), &labels(SIZE_MODES), 0))
            .with_control(number("width", tr!("Larghezza", "Width"), w))
            .with_control(number("height", tr!("Altezza", "Height"), h))
            .with_control(number("factor", tr!("Fattore di scala", "Scale factor"), 1.0))
            .with_control(number("dpi", "DPI", 300.0))
            .with_control(choice("unit", tr!("Unità del disegno (per DPI)", "Drawing units (for DPI)"), &labels(UNITS), 0))
            .with_control(choice("anchor", tr!("Punto fisso", "Fixed point"), &labels(ANCHORS), 0))
            .with_control(DialogControl::Checkbox {
                id: "visible".into(),
                label: tr!("Misure riferite alla parte visibile (ritagliata)", "Sizes refer to the visible (clipped) part").into(),
                default: clipped,
            })
            .submit_label(tr!("Applica", "Apply"))
            .cancel_label(tr!("Annulla", "Cancel"));
        def = def.width(460.0);
        SizeDialog { handles, def, done: false }
    }
}

impl InteractiveCommand for SizeDialog {
    fn prompt(&self) -> String {
        tr!("PT_SIZE: imposta le dimensioni nella finestra", "PT_SIZE: set the size in the dialog").into()
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.done).then(|| self.def.clone())
    }
    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        self.done = true;
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        let mode = SIZE_MODES[get_choice(&m, "mode").min(SIZE_MODES.len() - 1)].0;
        let unit = UNITS[get_choice(&m, "unit").min(UNITS.len() - 1)].0;
        let anchor = ANCHORS[get_choice(&m, "anchor").min(ANCHORS.len() - 1)].0;
        let vis = if get_bool(&m, "visible", false) { "VIS" } else { "FULL" };
        let n = |id| get_num(&m, id).unwrap_or(0.0);
        CommandStep::Dispatch(format!(
            "PT_SIZEAPPLY {} {} {} {} {} {} {} {} {}",
            join_handles(&self.handles),
            mode,
            n("width"),
            n("height"),
            n("factor"),
            n("dpi"),
            unit,
            anchor,
            vis
        ))
    }
}

// ── PT_PATH dialog ──────────────────────────────────────────────────────────

pub struct PathDialog {
    handles: Vec<Handle>,
    def: DialogDef,
    done: bool,
}

impl PathDialog {
    pub fn new(handles: Vec<Handle>, current: String, found: bool) -> Self {
        let state = if found { tr!("file trovato", "file found") } else { tr!("FILE MANCANTE", "FILE MISSING") };
        let def = DialogDef::new(tr!("Percorso immagine raster", "Raster image path"))
            .with_control(info(tr!(
                format!("Percorso attuale ({state}):\n{current}"),
                format!("Current path ({state}):\n{current}")
            )))
            .with_control(info(
                tr!(
                    "Tutte le immagini che usano lo stesso file verranno ricollegate. \
                     La larghezza nel disegno resta la stessa.",
                    "Every image using the same file will be relinked. \
                     The width in the drawing stays the same."
                )
                .into(),
            ))
            .with_control(DialogControl::FilePicker {
                id: "file".into(),
                label: tr!("Nuovo file", "New file").into(),
                default_path: current,
                filter_name: tr!("Immagini raster", "Raster images").into(),
                extensions: EXTENSIONS.iter().map(|e| e.to_string()).collect(),
                save: false,
            })
            .submit_label(tr!("Ricollega", "Relink"))
            .cancel_label(tr!("Annulla", "Cancel"))
            .width(560.0);
        PathDialog { handles, def, done: false }
    }
}

impl InteractiveCommand for PathDialog {
    fn prompt(&self) -> String {
        tr!("PT_PATH: scegli il nuovo file nella finestra", "PT_PATH: choose the new file in the dialog").into()
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.done).then(|| self.def.clone())
    }
    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        self.done = true;
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        match get_path(&m, "file") {
            Some(p) => {
                commands::set_pending_path(p);
                CommandStep::Dispatch(format!("PT_PATHAPPLY {}", join_handles(&self.handles)))
            }
            None => CommandStep::Cancel,
        }
    }
}

// ── PT_FIND dialog ──────────────────────────────────────────────────────────

pub struct FindDialog {
    def: DialogDef,
    done: bool,
}

impl FindDialog {
    pub fn new() -> Self {
        let def = DialogDef::new(tr!("Cerca le immagini mancanti", "Find missing images"))
            .with_control(info(
                tr!(
                    "Scegli un file qualsiasi nella cartella in cui si trovano ora le immagini. \
                     Ogni immagine il cui file manca viene ricollegata al file con lo stesso nome.",
                    "Choose any file in the folder where the images are now. \
                     Every image whose file is missing is relinked to the file with the same name."
                )
                .into(),
            ))
            .with_control(DialogControl::FilePicker {
                id: "file".into(),
                label: tr!("Un file nella cartella", "A file in the folder").into(),
                default_path: String::new(),
                filter_name: tr!("Immagini raster", "Raster images").into(),
                extensions: EXTENSIONS.iter().map(|e| e.to_string()).collect(),
                save: false,
            })
            .with_control(DialogControl::Checkbox {
                id: "sub".into(),
                label: tr!("Cerca anche nelle sottocartelle", "Search subfolders too").into(),
                default: true,
            })
            .submit_label(tr!("Cerca", "Search"))
            .cancel_label(tr!("Annulla", "Cancel"))
            .width(520.0);
        FindDialog { def, done: false }
    }
}

impl Default for FindDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl InteractiveCommand for FindDialog {
    fn prompt(&self) -> String {
        tr!("PT_FIND: scegli la cartella nella finestra", "PT_FIND: choose the folder in the dialog").into()
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.done).then(|| self.def.clone())
    }
    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        self.done = true;
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        match get_path(&m, "file") {
            Some(p) => {
                commands::set_pending_path(p);
                let mode = if get_bool(&m, "sub", true) { "SUB" } else { "TOP" };
                CommandStep::Dispatch(format!("PT_FINDAPPLY {mode}"))
            }
            None => CommandStep::Cancel,
        }
    }
}

// ── PT_ATTACH: insert a PDF page (or a raster image) ───────────────────────

/// How a new PDF or image gets its size; `IMAGE_MODES` has the same keys in
/// the same order, worded for a raster image.
const ATTACH_MODES: Options = &[
    ("DPI", || tr!("Dimensioni reali: scala del disegno nel PDF 1:N", "Real size: scale of the drawing in the PDF 1:N")),
    ("SCREEN", || tr!("Indica sullo schermo (punto e angolo opposto)", "Specify on screen (point and opposite corner)")),
    ("WIDTH", || tr!("Larghezza nel disegno", "Width in the drawing")),
    ("PIXEL", || tr!("1 pixel = 1 unità di disegno", "1 pixel = 1 drawing unit")),
];

const IMAGE_MODES: Options = &[
    ("DPI", || tr!("Dimensioni reali: DPI e scala 1:N", "Real size: DPI and scale 1:N")),
    ("SCREEN", || tr!("Indica sullo schermo (punto e angolo opposto)", "Specify on screen (point and opposite corner)")),
    ("WIDTH", || tr!("Larghezza nel disegno", "Width in the drawing")),
    ("PIXEL", || tr!("1 pixel = 1 unità di disegno", "1 pixel = 1 drawing unit")),
];

pub struct AttachDialog {
    /// Command shown in the prompt.
    label: &'static str,
    def: DialogDef,
    done: bool,
    /// The layer list shown: (name, needs creating).
    layers: Vec<(String, bool)>,
}

/// Layer choices for a new PDF or image: the layer `raster` first (marked new
/// when the drawing has none), then the drawing's other layers.
pub fn attach_layer_options(existing: &[String], raster: &str) -> Vec<(String, bool)> {
    let found = existing.iter().find(|n| n.eq_ignore_ascii_case(raster));
    let mut out = vec![match found {
        Some(n) => (n.clone(), false),
        None => (raster.to_string(), true),
    }];
    out.extend(existing.iter().filter(|n| !n.eq_ignore_ascii_case(raster)).map(|n| (n.clone(), false)));
    out
}

const DPI_PRESETS: Options = &[
    ("0", || tr!("Automatica (300 DPI / scansione)", "Automatic (300 DPI / scan)")),
    ("150", || tr!("150 DPI (bozza, leggero)", "150 DPI (draft, light)")),
    ("300", || tr!("300 DPI (standard, nitido)", "300 DPI (standard, sharp)")),
    ("450", || tr!("450 DPI (alta definizione)", "450 DPI (high definition)")),
    ("600", || tr!("600 DPI (massima definizione)", "600 DPI (maximum definition)")),
    ("CUSTOM", || tr!("Personalizzata (usa il valore DPI sotto)", "Custom (use the DPI value below)")),
];

const PDF_STYLES: Options = &[
    ("DARK", || tr!("Sfondo trasparente — adatto a sfondo scuro (consigliato)", "Transparent background — for dark viewport (recommended)")),
    ("TRANSP", || tr!("Sfondo trasparente — colori originali", "Transparent background — original colours")),
    ("WHITE", || tr!("Foglio bianco — colori originali", "White paper — original colours")),
];

/// The layer list as shown in the dialog.
fn layer_labels(layers: &[(String, bool)], current: Option<&str>) -> Vec<String> {
    layers
        .iter()
        .map(|(n, new)| {
            let mut l = n.clone();
            if *new {
                l.push_str(tr!(" (nuovo, bianco)", " (new, white)"));
            }
            if current.is_some_and(|c| c.eq_ignore_ascii_case(n)) {
                l.push_str(tr!(" — corrente", " — current"));
            }
            l
        })
        .collect()
}

impl AttachDialog {
    /// Insert a raster image (`PT_IMAGE`): no PDF page, quality or
    /// appearance to choose. The controls kept have the ids of [`Self::new`],
    /// so both answers are read the same way.
    pub fn image(default_path: String, unit_index: usize, layers: Vec<String>, current: Option<String>) -> Self {
        let layers = attach_layer_options(&layers, commands::IMAGE_LAYER);
        let layer_labels = layer_labels(&layers, current.as_deref());
        let def = DialogDef::new(tr!("Inserisci immagine", "Insert image"))
            .with_control(DialogControl::FilePicker {
                id: "file".into(),
                label: tr!("File immagine", "Image file").into(),
                default_path,
                filter_name: tr!("Immagini raster", "Raster images").into(),
                extensions: EXTENSIONS.iter().map(|e| e.to_string()).collect(),
                save: false,
            })
            .with_control(choice("mode", tr!("Dimensione", "Size"), &labels(IMAGE_MODES), 1))
            .with_control(number("width", tr!("Larghezza (unità di disegno)", "Width (drawing units)"), 100.0))
            .with_control(number("dpi", tr!("DPI (per Dimensioni reali)", "DPI (for Real size)"), 300.0))
            .with_control(DialogControl::Number {
                id: "mapscale".into(),
                label: tr!("Scala 1: (per Dimensioni reali; 1 = foglio di carta)", "Scale 1: (for Real size; 1 = paper sheet)").into(),
                default: 1.0,
                min: Some(1.0),
                max: None,
                step: Some(50.0),
            })
            .with_control(choice(
                "unit",
                tr!("Unità del disegno (per Dimensioni reali)", "Drawing units (for Real size)"),
                &labels(UNITS),
                unit_index.min(UNITS.len() - 1),
            ))
            .with_control(DialogControl::Choice {
                id: "layer".into(),
                label: tr!("Layer", "Layer").into(),
                options: layer_labels,
                default_index: 0,
            })
            .with_control(info(
                tr!(
                    "L'immagine va dietro al disegno e resta collegata al suo file: se lo sposti, usa Cambia percorso o Cerca in cartella.",
                    "The image goes behind the drawing and stays linked to its file: if you move the file, use Change path or Find in folder."
                )
                .into(),
            ))
            .submit_label(tr!("Inserisci", "Insert"))
            .cancel_label(tr!("Annulla", "Cancel"))
            .width(540.0);
        AttachDialog { label: "PT_IMAGE", def, done: false, layers }
    }

    /// `unit_index` preselects the drawing unit (index into `UNITS`);
    /// `layers` are the drawing's layers, `current` the current one.
    pub fn new(default_path: String, unit_index: usize, layers: Vec<String>, current: Option<String>) -> Self {
        let layers = attach_layer_options(&layers, commands::RASTER_LAYER);
        let layer_labels = layer_labels(&layers, current.as_deref());
        let def = DialogDef::new(tr!("Inserisci PDF", "Insert PDF"))
            .with_control(DialogControl::FilePicker {
                id: "file".into(),
                label: tr!("File PDF (o immagine raster)", "PDF file (or raster image)").into(),
                default_path,
                filter_name: tr!("PDF e immagini raster", "PDF and raster images").into(),
                extensions: ["pdf".to_string()].into_iter().chain(EXTENSIONS.iter().map(|e| e.to_string())).collect(),
                save: false,
            })
            .with_control(DialogControl::Number {
                id: "page".into(),
                label: tr!("Pagina del PDF", "PDF page").into(),
                default: 1.0,
                min: Some(1.0),
                max: None,
                step: Some(1.0),
            })
            .with_control(choice("dpi_preset", tr!("Qualità / risoluzione PDF", "PDF quality / resolution"), &labels(DPI_PRESETS), 0))
            .with_control(DialogControl::Number {
                id: "rdpi".into(),
                label: tr!("DPI personalizzati (0 = usa la scelta sopra)", "Custom DPI (0 = use the choice above)").into(),
                default: 0.0,
                min: Some(0.0),
                max: Some(1200.0),
                step: Some(50.0),
            })
            .with_control(choice("style", tr!("Aspetto del PDF", "PDF appearance"), &labels(PDF_STYLES), 0))
            .with_control(DialogControl::Checkbox {
                id: "boost".into(),
                label: tr!("Rinforza linee sottili (0,05–0,15 mm)", "Strengthen thin lines (0.05–0.15 mm)").into(),
                default: false,
            })
            .with_control(DialogControl::Checkbox {
                id: "interp".into(),
                label: tr!("Smussa scansioni a bassa risoluzione", "Smooth low-resolution scans").into(),
                default: false,
            })
            .with_control(choice("mode", tr!("Dimensione", "Size"), &labels(ATTACH_MODES), 0))
            .with_control(DialogControl::Number {
                id: "mapscale".into(),
                label: tr!("Scala 1: (per Dimensioni reali; 1 = foglio di carta)", "Scale 1: (for Real size; 1 = paper sheet)").into(),
                default: 100.0,
                min: Some(1.0),
                max: None,
                step: Some(50.0),
            })
            .with_control(choice(
                "unit",
                tr!("Unità del disegno (per Dimensioni reali)", "Drawing units (for Real size)"),
                &labels(UNITS),
                unit_index.min(UNITS.len() - 1),
            ))
            .with_control(number("width", tr!("Larghezza (unità di disegno)", "Width (drawing units)"), 100.0))
            .with_control(number("dpi", tr!("DPI (solo immagini raster, per Dimensioni reali)", "DPI (raster images only, for Real size)"), 300.0))
            .with_control(DialogControl::Choice {
                id: "layer".into(),
                label: tr!("Layer", "Layer").into(),
                options: layer_labels,
                default_index: 0,
            })
            .with_control(info(
                tr!(
                    "La pagina del PDF diventa un'immagine PNG nuova accanto al PDF \
                     (<nome>_p<pagina>-<n>.png). Con \"Sfondo trasparente — adatto a sfondo scuro\" \
                     le linee nere diventano chiare e i colori (rosso, blu, verde…) restano fedeli, \
                     senza aloni bianchi. Risoluzione automatica: quella della scansione, altrimenti 300 DPI.",
                    "The PDF page becomes a new PNG image next to the PDF \
                     (<name>_p<page>-<n>.png). With \"Transparent background — for dark viewport\" \
                     black lines turn bright while colours (red, blue, green…) keep their hues, \
                     with no white halos. Automatic resolution: the scan's own, else 300 DPI."
                )
                .into(),
            ))
            .submit_label(tr!("Inserisci", "Insert"))
            .cancel_label(tr!("Annulla", "Cancel"))
            .width(580.0);
        AttachDialog { label: "PT_ATTACH", def, done: false, layers }
    }
}

impl InteractiveCommand for AttachDialog {
    fn prompt(&self) -> String {
        if self.label == "PT_IMAGE" {
            return tr!("PT_IMAGE: scegli l'immagine e la dimensione nella finestra", "PT_IMAGE: choose the image and size in the dialog").into();
        }
        tr!("PT_ATTACH: scegli il PDF e la dimensione nella finestra", "PT_ATTACH: choose the PDF and size in the dialog").into()
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.done).then(|| self.def.clone())
    }
    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        self.done = true;
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        let Some(path) = get_path(&m, "file") else {
            return CommandStep::Cancel;
        };
        commands::set_pending_path(path);
        if let Some((name, create)) = self.layers.get(get_choice(&m, "layer")) {
            commands::set_pending_layer(name.clone(), *create);
        }
        let mode = ATTACH_MODES[get_choice(&m, "mode").min(ATTACH_MODES.len() - 1)].0;
        let unit = UNITS[get_choice(&m, "unit").min(UNITS.len() - 1)].0;
        let preset_key = DPI_PRESETS[get_choice(&m, "dpi_preset").min(DPI_PRESETS.len() - 1)].0;
        let custom_dpi = get_num(&m, "rdpi").filter(|d| *d > 0.0).unwrap_or(0.0);
        let rdpi = match preset_key {
            "CUSTOM" => custom_dpi,
            "0" => custom_dpi, // if user typed a custom DPI while leaving Automatic, honour it
            val => val.parse::<f64>().unwrap_or(0.0),
        };
        let style = PDF_STYLES[get_choice(&m, "style").min(PDF_STYLES.len() - 1)].0;
        let boost = if get_bool(&m, "boost", false) { 1 } else { 0 };
        let interp = if get_bool(&m, "interp", false) { 1 } else { 0 };
        deferred("PT_ATTACHPLACE", format!(
            "{} {} {} {} {} {} {} {} {} {}",
            mode,
            get_num(&m, "width").unwrap_or(0.0),
            get_num(&m, "dpi").unwrap_or(0.0),
            unit,
            get_num(&m, "mapscale").filter(|k| *k > 0.0).unwrap_or(1.0),
            get_num(&m, "page").filter(|p| *p >= 1.0).unwrap_or(1.0).round(),
            rdpi,
            style,
            boost,
            interp
        ))
    }
}

/// Place a new image: click the insertion corner, then (when the size is
/// not fixed yet) the opposite corner — proportional. Enter at the second
/// step uses 1 pixel = 1 unit.
pub struct AttachTool {
    path: String,
    w: f64,
    h: f64,
    /// Size of one pixel in drawing units, when already decided.
    px: Option<f64>,
    ins: Option<P3>,
    msg: Option<String>,
}

impl AttachTool {
    pub fn new(path: String, w: u32, h: u32, px: Option<f64>) -> Self {
        AttachTool { path, w: w as f64, h: h as f64, px, ins: None, msg: None }
    }

    fn frame_ring(&self, corner: P3, px: f64) -> Vec<P3> {
        let (ww, hh, z) = (self.w * px, self.h * px, corner[2]);
        vec![
            corner,
            [corner[0] + ww, corner[1], z],
            [corner[0] + ww, corner[1] + hh, z],
            [corner[0], corner[1] + hh, z],
            corner,
        ]
    }

    fn finish(&mut self, corner: P3, px: f64) -> CommandStep {
        commands::set_pending_path(self.path.clone());
        CommandStep::Dispatch(format!("PT_ATTACHAPPLY {} {} {} {}", corner[0], corner[1], corner[2], px))
    }
}

impl InteractiveCommand for AttachTool {
    fn prompt(&self) -> String {
        let name = commands::file_name_only(&self.path);
        let p = match (self.ins, self.px) {
            (None, _) => tr!(
                format!("PT_ATTACH {name}: punto di inserimento (angolo in basso a sinistra)"),
                format!("PT_ATTACH {name}: insertion point (bottom-left corner)")
            ),
            (Some(_), _) => tr!(
                format!("PT_ATTACH {name}: angolo opposto (Invio = 1 pixel per unità)"),
                format!("PT_ATTACH {name}: opposite corner (Enter = 1 pixel per unit)")
            ),
        };
        with_msg(&self.msg, p)
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        if let Some(px) = self.px {
            return self.finish(pt, px);
        }
        match self.ins {
            None => {
                self.ins = Some(pt);
                CommandStep::NeedPoint
            }
            Some(a) => match geom::fit_proportional(a, pt, self.w, self.h) {
                Some((corner, px)) => self.finish(corner, px),
                None => {
                    self.msg = Some(tr!("l'angolo opposto coincide con il primo", "the opposite corner is the same as the first").into());
                    CommandStep::NeedPoint
                }
            },
        }
    }

    fn on_enter(&mut self) -> CommandStep {
        match self.ins {
            Some(a) if self.px.is_none() => self.finish(a, 1.0),
            _ => CommandStep::Cancel,
        }
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        if let Some(px) = self.px {
            return vec![PreviewWire::with_color(self.frame_ring(pt, px), CYAN)];
        }
        match self.ins {
            None => Vec::new(),
            Some(a) => match geom::fit_proportional(a, pt, self.w, self.h) {
                Some((corner, px)) => vec![
                    PreviewWire::with_color(self.frame_ring(corner, px), CYAN),
                    PreviewWire::line(a, pt, Some(GREY)),
                ],
                None => Vec::new(),
            },
        }
    }
}

// ── PT_TRANSP: pick the image, then the colour ─────────────────────────────

pub struct TranspTool {
    images: Vec<Snapshot>,
    target: Option<usize>,
    msg: Option<String>,
}

impl TranspTool {
    pub fn new(images: Vec<Snapshot>, preselected: Option<Handle>) -> Self {
        let target = preselected.and_then(|h| index_of(&images, h));
        TranspTool { images, target, msg: None }
    }

    fn choose(&mut self, idx: Option<usize>) -> CommandStep {
        match idx {
            Some(i) => {
                self.target = Some(i);
                self.msg = None;
            }
            None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
        }
        CommandStep::NeedPoint
    }
}

impl InteractiveCommand for TranspTool {
    fn prompt(&self) -> String {
        let p = match self.target {
            None => tr!("PT_TRANSP: seleziona l'immagine", "PT_TRANSP: select the image").to_string(),
            Some(_) => tr!(
                "PT_TRANSP: clicca sull'immagine il colore da rendere trasparente",
                "PT_TRANSP: click the colour to make transparent on the image"
            )
            .to_string(),
        };
        with_msg(&self.msg, p)
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let Some(t) = self.target else {
            let i = hit(&self.images, pt);
            return self.choose(i);
        };
        let snap = &self.images[t];
        let Some(p) = snap.frame.to_pixel(pt) else {
            self.msg = Some(tr!("l'immagine ha una cornice degenere", "the image has a degenerate frame").into());
            return CommandStep::NeedPoint;
        };
        // Only the part that shows can be clicked.
        if !snap.frame.contains(pt) || !geom::point_in_polygon(&snap.visible, p) {
            self.msg = Some(tr!("clicca dentro la parte visibile dell'immagine", "click inside the visible part of the image").into());
            return CommandStep::NeedPoint;
        }
        crate::diag::log(&format!("TranspTool: click on {:X} at pixel ({}, {})", snap.handle.value(), p[0], p[1]));
        deferred("PT_TRANSPPICK", format!("{:X} {} {}", snap.handle.value(), p[0], p[1]))
    }

    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }

    fn needs_object_pick(&self) -> bool {
        self.target.is_none()
    }

    fn on_object_pick(&mut self, handle: Handle, pt: [f64; 3]) -> CommandStep {
        let i = index_of(&self.images, handle).or_else(|| hit(&self.images, pt));
        self.choose(i)
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        match self.target {
            None => hit(&self.images, pt)
                .map(|i| vec![PreviewWire::with_color(self.images[i].outline(), CYAN)])
                .unwrap_or_default(),
            Some(t) => {
                // A small crosshair marks the pixel that will be sampled.
                let snap = &self.images[t];
                let (fw, fh) = snap.frame.world_size();
                let r = (fw.hypot(fh) * 0.01).max(1e-9);
                vec![
                    PreviewWire::with_color(snap.visible_outline(), CYAN),
                    PreviewWire::line([pt[0] - r, pt[1], pt[2]], [pt[0] + r, pt[1], pt[2]], Some(ORANGE)),
                    PreviewWire::line([pt[0], pt[1] - r, pt[2]], [pt[0], pt[1] + r, pt[2]], Some(ORANGE)),
                ]
            }
        }
    }
}

pub struct TranspDialog {
    handle: Handle,
    x: u32,
    y: u32,
    def: DialogDef,
    done: bool,
}

impl TranspDialog {
    /// `lossy`: JPEG/WebP, whose colours are never perfectly even — a higher
    /// default tolerance.
    /// `layer` / `ink`: the image's layer and its colour, for the option
    /// that colours the rest of the picture.
    pub fn new(handle: Handle, x: u32, y: u32, color: [u8; 3], lossy: bool, layer: String, ink: [u8; 3]) -> Self {
        let hex = crate::pixels::hex_color(color);
        let ink_hex = crate::pixels::hex_color(ink);
        let [r, g, b] = color;
        let is_light_bg = r >= 200 && g >= 200 && b >= 200;
        let def = DialogDef::new(tr!("Colore trasparente", "Transparent colour"))
            .with_control(info(tr!(
                format!("Colore scelto: {hex}  (R {r}, G {g}, B {b})"),
                format!("Chosen colour: {hex}  (R {r}, G {g}, B {b})")
            )))
            .with_control(DialogControl::Number {
                id: "tol".into(),
                label: tr!(
                    "Tolleranza % (0 = solo questo colore esatto)",
                    "Tolerance % (0 = this exact colour only)"
                )
                .into(),
                default: if lossy { 12.0 } else { 8.0 },
                min: Some(0.0),
                max: Some(100.0),
                step: Some(1.0),
            })
            .with_control(DialogControl::Checkbox {
                id: "soft".into(),
                label: tr!(
                    "Bordi sfumati senza alone (rimuove l'alone attorno a linee e testi)",
                    "Soft edges without halo (removes the halo around lines and text)"
                )
                .into(),
                default: true,
            })
            .with_control(DialogControl::Checkbox {
                id: "hatch".into(),
                label: tr!(
                    "Preserva tratteggi chiari allo zoom-out (evita fabbricati neri nelle mappe)",
                    "Keep light hatches at zoom-out (prevents solid black buildings in maps)"
                )
                .into(),
                default: is_light_bg,
            })
            .with_control(DialogControl::Checkbox {
                id: "area".into(),
                label: tr!(
                    "Solo l'area collegata al punto cliccato (es. solo margine esterno)",
                    "Only the area connected to the clicked point (e.g. outer margin only)"
                )
                .into(),
                default: false,
            })
            .with_control(DialogControl::Checkbox {
                id: "dark".into(),
                label: tr!(
                    "Adatta linee a sfondo scuro del CAD (nero → bianco, mantiene i colori)",
                    "Adapt lines for dark CAD background (black → white, keeps colours)"
                )
                .into(),
                default: false,
            })
            .with_control(DialogControl::Checkbox {
                id: "tint".into(),
                label: tr!(
                    format!("Colora il resto con il colore del layer {layer} ({ink_hex}), bordi sfumati"),
                    format!("Colour the rest with layer {layer}'s colour ({ink_hex}), soft edges")
                ),
                default: false,
            })
            .with_control(info(
                tr!(
                    "La trasparenza vale solo per questo PDF: gli altri restano come sono. \
                     Colorare il resto è adatto alle scansioni: le linee nere prendono il colore \
                     del layer e risaltano sullo sfondo scuro (vale per tutta l'immagine, anche con \
                     l'opzione dell'area). Viene creata una copia PNG nuova; il file originale non \
                     viene modificato. Per tornare indietro: Annulla (Ctrl+Z) oppure PT_TRANSPOFF.",
                    "Transparency applies to this PDF only: the others stay as they are. \
                     Colouring the rest suits scans: black lines take the layer's colour and stand \
                     out on the dark background (it applies to the whole image, even with the area \
                     option). A new PNG copy is created; the original file is left unchanged. To go \
                     back: Undo (Ctrl+Z) or PT_TRANSPOFF."
                )
                .into(),
            ))
            .submit_label(tr!("Rendi trasparente", "Make transparent"))
            .cancel_label(tr!("Annulla", "Cancel"))
            .width(500.0);
        TranspDialog { handle, x, y, def, done: false }
    }
}

impl InteractiveCommand for TranspDialog {
    fn prompt(&self) -> String {
        tr!("PT_TRANSP: imposta la tolleranza nella finestra", "PT_TRANSP: set the tolerance in the dialog").into()
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        crate::diag::log("TranspDialog: point ignored");
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        crate::diag::log("TranspDialog: Enter → cancel");
        CommandStep::Cancel
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.done).then(|| self.def.clone())
    }
    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        self.done = true;
        crate::diag::log(&format!("TranspDialog: response {response:?}"));
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        let tol = get_num(&m, "tol").unwrap_or(0.0).clamp(0.0, 100.0);
        let mode = if get_bool(&m, "area", false) { "AREA" } else { "ALL" };
        let mut extra = String::new();
        if get_bool(&m, "tint", false) {
            extra.push_str(" TINT");
        } else {
            if get_bool(&m, "soft", true) {
                extra.push_str(" SOFT");
            }
            if get_bool(&m, "hatch", false) {
                extra.push_str(" HATCH");
            }
            if get_bool(&m, "dark", false) {
                extra.push_str(" DARK");
            }
        }
        CommandStep::Dispatch(format!(
            "PT_TRANSPAPPLY {:X} {} {} {} {}{}",
            self.handle.value(),
            self.x,
            self.y,
            tol,
            mode,
            extra
        ))
    }
}

// ── PT_APPEARANCE: fade / contrast / brightness + pixel quality filters ────

const APPEARANCE_FILTERS: Options = &[
    ("NONE", || tr!("Nessuna (solo dissolvenza / contrasto / luminosità)", "None (fade / contrast / brightness only)")),
    ("DARK", || tr!("Adatta colori a sfondo scuro (mantieni i colori)", "Adapt colours for dark viewport (keep hues)")),
    ("BOOST", || tr!("Rinforza linee sottili", "Strengthen thin lines")),
    ("SCAN", || tr!("Pulisci scansione (auto-livelli carta e inchiostro)", "Clean scan (auto-levels paper and ink)")),
    ("DARKBOOST", || tr!("Sfondo scuro + rinforza linee sottili", "Dark viewport + strengthen thin lines")),
];

pub struct AppearanceDialog {
    handles: Vec<Handle>,
    def: DialogDef,
    done: bool,
}

impl AppearanceDialog {
    pub fn new(handles: Vec<Handle>, first: &RasterImage) -> Self {
        let name = commands::file_name_only(&first.file_path);
        let title_info = if handles.len() == 1 {
            tr!(format!("PDF/immagine: {name}"), format!("PDF/image: {name}"))
        } else {
            tr!(format!("{} immagini selezionate", handles.len()), format!("{} selected images", handles.len()))
        };
        let def = DialogDef::new(tr!("Aspetto e qualità", "Appearance and quality"))
            .with_control(info(title_info))
            .with_control(DialogControl::Number {
                id: "fade".into(),
                label: tr!("Dissolvenza % (0 = pieno, 50 = tenue sullo sfondo)", "Fade % (0 = full, 50 = subtle background)").into(),
                default: first.fade as f64,
                min: Some(0.0),
                max: Some(100.0),
                step: Some(5.0),
            })
            .with_control(DialogControl::Number {
                id: "contrast".into(),
                label: tr!("Contrasto (0–100, normale = 50)", "Contrast (0–100, normal = 50)").into(),
                default: first.contrast as f64,
                min: Some(0.0),
                max: Some(100.0),
                step: Some(5.0),
            })
            .with_control(DialogControl::Number {
                id: "brightness".into(),
                label: tr!("Luminosità (0–100, normale = 50)", "Brightness (0–100, normal = 50)").into(),
                default: first.brightness as f64,
                min: Some(0.0),
                max: Some(100.0),
                step: Some(5.0),
            })
            .with_control(choice(
                "filter",
                tr!("Filtro qualità pixel (facoltativo, crea copia PNG)", "Pixel quality filter (optional, creates PNG copy)"),
                &labels(APPEARANCE_FILTERS),
                0,
            ))
            .with_control(info(
                tr!(
                    "Dissolvenza, contrasto e luminosità sono istantanei e non creano file su disco: \
                     ideali per attenuare il PDF sotto le linee CAD. I filtri qualità creano una copia \
                     PNG elaborata (l'originale non cambia); Ctrl+Z annulla.",
                    "Fade, contrast and brightness are instant and create no files on disk: ideal for \
                     toning down the PDF under CAD lines. Quality filters create a processed PNG copy \
                     (the original is unchanged); Ctrl+Z undoes."
                )
                .into(),
            ))
            .submit_label(tr!("Applica", "Apply"))
            .cancel_label(tr!("Annulla", "Cancel"))
            .width(540.0);
        AppearanceDialog { handles, def, done: false }
    }
}

impl InteractiveCommand for AppearanceDialog {
    fn prompt(&self) -> String {
        tr!("PT_APPEARANCE: imposta dissolvenza, contrasto e filtri nella finestra", "PT_APPEARANCE: set fade, contrast and filters in the dialog").into()
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.done).then(|| self.def.clone())
    }
    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        self.done = true;
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        let fade = get_num(&m, "fade").unwrap_or(0.0).clamp(0.0, 100.0);
        let contrast = get_num(&m, "contrast").unwrap_or(50.0).clamp(0.0, 100.0);
        let brightness = get_num(&m, "brightness").unwrap_or(50.0).clamp(0.0, 100.0);
        let filter = APPEARANCE_FILTERS[get_choice(&m, "filter").min(APPEARANCE_FILTERS.len() - 1)].0;
        CommandStep::Dispatch(format!(
            "PT_APPEARANCEAPPLY {} {} {} {} {}",
            join_handles(&self.handles),
            fade,
            contrast,
            brightness,
            filter
        ))
    }
}

// ── PT_HIRES: re-render an existing PDF at higher DPI / clipped zone ───────

pub struct HiresDialog {
    handle: Handle,
    def: DialogDef,
    done: bool,
}

impl HiresDialog {
    pub fn new(handle: Handle, detected_pdf: String, page: usize, has_outside_clip: bool, is_transp: bool) -> Self {
        let style_default = if is_transp { 0 } else { 2 };
        let mut def = DialogDef::new(tr!("Rigenera PDF ad alta risoluzione", "Re-render PDF at high resolution"))
            .with_control(DialogControl::FilePicker {
                id: "file".into(),
                label: tr!("File PDF sorgente", "Source PDF file").into(),
                default_path: detected_pdf,
                filter_name: tr!("PDF", "PDF").into(),
                extensions: vec!["pdf".into()],
                save: false,
            })
            .with_control(DialogControl::Number {
                id: "page".into(),
                label: tr!("Pagina del PDF", "PDF page").into(),
                default: page.max(1) as f64,
                min: Some(1.0),
                max: None,
                step: Some(1.0),
            })
            .with_control(DialogControl::Number {
                id: "dpi".into(),
                label: tr!("Nuova risoluzione (DPI, es. 450 o 600)", "New resolution (DPI, e.g. 450 or 600)").into(),
                default: if has_outside_clip { 600.0 } else { 450.0 },
                min: Some(72.0),
                max: Some(1200.0),
                step: Some(50.0),
            })
            .with_control(choice("style", tr!("Aspetto del PDF", "PDF appearance"), &labels(PDF_STYLES), style_default))
            .with_control(DialogControl::Checkbox {
                id: "boost".into(),
                label: tr!("Rinforza linee sottili (0,05–0,15 mm)", "Strengthen thin lines (0.05–0.15 mm)").into(),
                default: false,
            })
            .with_control(DialogControl::Checkbox {
                id: "interp".into(),
                label: tr!("Smussa scansioni a bassa risoluzione", "Smooth low-resolution scans").into(),
                default: false,
            });
        if has_outside_clip {
            def = def.with_control(DialogControl::Checkbox {
                id: "clip_only".into(),
                label: tr!(
                    "Rigenera solo la zona ritagliata (molto più veloce e nitida)",
                    "Re-render clipped zone only (much faster and sharper)"
                )
                .into(),
                default: true,
            });
        }
        let def = def
            .with_control(info(
                tr!(
                    "Rigenera il PNG dal PDF originale mantenendo posizione, scala, rotazione, \
                     dissolvenza e ritaglio. Se il PDF è ritagliato, rigenerare solo la zona visibile \
                     consente 600–1200 DPI anche su tavole A0 con file leggeri.",
                    "Re-renders the PNG from the original PDF keeping position, scale, rotation, \
                     fade and clip. When the PDF is clipped, re-rendering just the visible zone \
                     allows 600–1200 DPI even on A0 sheets with lightweight files."
                )
                .into(),
            ))
            .submit_label(tr!("Rigenera", "Re-render"))
            .cancel_label(tr!("Annulla", "Cancel"))
            .width(560.0);
        HiresDialog { handle, def, done: false }
    }
}

impl InteractiveCommand for HiresDialog {
    fn prompt(&self) -> String {
        tr!("PT_HIRES: imposta risoluzione e opzioni nella finestra", "PT_HIRES: set resolution and options in the dialog").into()
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.done).then(|| self.def.clone())
    }
    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        self.done = true;
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        let Some(path) = get_path(&m, "file") else {
            return CommandStep::Cancel;
        };
        commands::set_pending_path(path);
        let page = get_num(&m, "page").filter(|p| *p >= 1.0).unwrap_or(1.0).round();
        let dpi = get_num(&m, "dpi").filter(|d| *d >= 72.0).unwrap_or(450.0);
        let clip_only = if get_bool(&m, "clip_only", false) { 1 } else { 0 };
        let style = PDF_STYLES[get_choice(&m, "style").min(PDF_STYLES.len() - 1)].0;
        let boost = if get_bool(&m, "boost", false) { 1 } else { 0 };
        let interp = if get_bool(&m, "interp", false) { 1 } else { 0 };
        CommandStep::Dispatch(format!(
            "PT_HIRESAPPLY {:X} {} {} {} {} {} {}",
            self.handle.value(),
            page,
            dpi,
            clip_only,
            style,
            boost,
            interp
        ))
    }
}

// ── Two-point alignment (georeferencing) ────────────────────────────────────

/// Pick an image, then a point on it and where it must go, then a second
/// pair: the image moves, turns and scales so both points land in place.
/// Enter after the first pair moves it only.
pub struct AlignTool {
    images: Vec<Snapshot>,
    target: Option<usize>,
    /// p1, q1, p2 so far (world).
    pts: Vec<P3>,
    msg: Option<String>,
}

impl AlignTool {
    pub fn new(images: Vec<Snapshot>, preselected: Option<Handle>) -> Self {
        let target = preselected.and_then(|h| index_of(&images, h));
        AlignTool { images, target, pts: Vec::new(), msg: None }
    }

    fn mark(&self, t: usize, p: P3) -> PreviewWire {
        let (fw, fh) = self.images[t].frame.world_size();
        PreviewWire::circle(p, (fw.hypot(fh) * 0.01).max(1e-9), Some(ORANGE))
    }

    fn preview_frame(&self, t: usize, s: &geom::Similarity) -> PreviewWire {
        let snap = &self.images[t];
        let f = s.frame(&snap.frame);
        PreviewWire::with_color(ring(snap.visible.iter().map(|&p| f.to_world(p)).collect()), ORANGE)
    }

    fn apply_line(&self, t: usize, pts: &[P3]) -> String {
        let mut line = format!("PT_ALIGNAPPLY {:X}", self.images[t].handle.value());
        for p in pts {
            line.push_str(&format!(" {} {}", p[0], p[1]));
        }
        line
    }
}

impl InteractiveCommand for AlignTool {
    fn prompt(&self) -> String {
        let p = match (self.target, self.pts.len()) {
            (None, _) => tr!("PT_ALIGN: seleziona l'immagine", "PT_ALIGN: select the image"),
            (Some(_), 0) => tr!(
                "PT_ALIGN: 1° punto sull'immagine (un punto riconoscibile, es. uno spigolo)",
                "PT_ALIGN: 1st point on the image (a recognisable point, e.g. a corner)"
            ),
            (Some(_), 1) => tr!("PT_ALIGN: dove deve andare il 1° punto", "PT_ALIGN: where the 1st point must go"),
            (Some(_), 2) => tr!(
                "PT_ALIGN: 2° punto sull'immagine, lontano dal primo  (Invio = solo spostamento)",
                "PT_ALIGN: 2nd point on the image, far from the first  (Enter = move only)"
            ),
            _ => tr!("PT_ALIGN: dove deve andare il 2° punto", "PT_ALIGN: where the 2nd point must go"),
        };
        with_msg(&self.msg, p.to_string())
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let Some(t) = self.target else {
            match hit(&self.images, pt) {
                Some(i) => {
                    self.target = Some(i);
                    self.msg = None;
                }
                None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
            }
            return CommandStep::NeedPoint;
        };
        if self.pts.len() == 2 && geom::len3([pt[0] - self.pts[0][0], pt[1] - self.pts[0][1], 0.0]) < 1e-9 {
            self.msg = Some(tr!("il 2° punto deve essere diverso dal 1°", "the 2nd point must differ from the 1st").into());
            return CommandStep::NeedPoint;
        }
        self.msg = None;
        self.pts.push(pt);
        if self.pts.len() < 4 {
            return CommandStep::NeedPoint;
        }
        CommandStep::Dispatch(self.apply_line(t, &self.pts))
    }

    fn on_enter(&mut self) -> CommandStep {
        match (self.target, self.pts.len()) {
            (Some(t), 2) => CommandStep::Dispatch(self.apply_line(t, &self.pts)),
            _ => CommandStep::Cancel,
        }
    }

    fn needs_object_pick(&self) -> bool {
        self.target.is_none()
    }

    fn on_object_pick(&mut self, handle: Handle, pt: [f64; 3]) -> CommandStep {
        match index_of(&self.images, handle).or_else(|| hit(&self.images, pt)) {
            Some(i) => {
                self.target = Some(i);
                self.msg = None;
            }
            None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
        }
        CommandStep::NeedPoint
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let Some(t) = self.target else {
            return hit(&self.images, pt)
                .map(|i| vec![PreviewWire::with_color(self.images[i].outline(), CYAN)])
                .unwrap_or_default();
        };
        let mut out = vec![PreviewWire::with_color(self.images[t].visible_outline(), GREY)];
        for p in &self.pts {
            out.push(self.mark(t, *p));
        }
        match self.pts.len() {
            0 => out.push(self.mark(t, pt)),
            1 => {
                let p1 = self.pts[0];
                out.push(PreviewWire::line(p1, pt, Some(ORANGE)));
                out.push(self.preview_frame(t, &geom::Similarity::translation([pt[0] - p1[0], pt[1] - p1[1]])));
            }
            2 => {
                let (p1, q1) = (self.pts[0], self.pts[1]);
                out.push(PreviewWire::line(p1, q1, Some(ORANGE)));
                out.push(self.preview_frame(t, &geom::Similarity::translation([q1[0] - p1[0], q1[1] - p1[1]])));
                out.push(self.mark(t, pt));
            }
            _ => {
                let (p1, q1, p2) = (self.pts[0], self.pts[1], self.pts[2]);
                out.push(PreviewWire::line(p1, q1, Some(ORANGE)));
                out.push(PreviewWire::line(p2, pt, Some(ORANGE)));
                if let Some(s) = geom::Similarity::from_pairs([p1[0], p1[1]], [q1[0], q1[1]], [p2[0], p2[1]], [pt[0], pt[1]]) {
                    out.push(self.preview_frame(t, &s));
                }
            }
        }
        out
    }
}

// ── Rotation ────────────────────────────────────────────────────────────────

/// Pick an image, a pivot, then a reference direction and the direction it
/// must take (aligns the image to a line). Enter instead of the reference
/// point asks for an exact angle.
pub struct RotateTool {
    images: Vec<Snapshot>,
    target: Option<usize>,
    base: Option<P3>,
    reference: Option<(P3, f64)>,
    msg: Option<String>,
}

impl RotateTool {
    pub fn new(images: Vec<Snapshot>, preselected: Option<Handle>) -> Self {
        let target = preselected.and_then(|h| index_of(&images, h));
        RotateTool { images, target, base: None, reference: None, msg: None }
    }

    fn centre(&self, t: usize) -> P3 {
        let (px, _) = self.images[t].visible_corners();
        self.images[t].frame.to_world([(px[0][0] + px[2][0]) / 2.0, (px[0][1] + px[2][1]) / 2.0])
    }
}

impl InteractiveCommand for RotateTool {
    fn prompt(&self) -> String {
        let p = match (self.target, self.base, self.reference) {
            (None, ..) => tr!("PT_ROTATE: seleziona l'immagine", "PT_ROTATE: select the image"),
            (Some(_), None, _) => tr!(
                "PT_ROTATE: punto base (centro di rotazione)  (Invio = centro dell'immagine, angolo esatto)",
                "PT_ROTATE: base point (centre of rotation)  (Enter = image centre, exact angle)"
            ),
            (Some(_), Some(_), None) => tr!(
                "PT_ROTATE: punto di riferimento sull'immagine (es. lungo una linea)  (Invio = angolo esatto)",
                "PT_ROTATE: reference point on the image (e.g. along a line)  (Enter = exact angle)"
            ),
            _ => tr!("PT_ROTATE: nuova direzione del riferimento", "PT_ROTATE: new direction of the reference"),
        };
        with_msg(&self.msg, p.to_string())
    }

    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let Some(t) = self.target else {
            match hit(&self.images, pt) {
                Some(i) => {
                    self.target = Some(i);
                    self.msg = None;
                }
                None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
            }
            return CommandStep::NeedPoint;
        };
        let Some(base) = self.base else {
            self.base = Some(pt);
            return CommandStep::NeedPoint;
        };
        let Some(dir) = geom::direction(base, pt) else {
            self.msg = Some(tr!("scegli un punto diverso dal punto base", "pick a point other than the base point").into());
            return CommandStep::NeedPoint;
        };
        self.msg = None;
        let Some((_, from)) = self.reference else {
            self.reference = Some((pt, dir));
            return CommandStep::NeedPoint;
        };
        CommandStep::Dispatch(format!(
            "PT_ROTATEAPPLY {:X} {} {} {}",
            self.images[t].handle.value(),
            (dir - from).to_degrees(),
            base[0],
            base[1]
        ))
    }

    fn on_enter(&mut self) -> CommandStep {
        let Some(t) = self.target else { return CommandStep::Cancel };
        if self.reference.is_some() {
            return CommandStep::Cancel;
        }
        let c = self.base.unwrap_or_else(|| self.centre(t));
        deferred("PT_ROTATEDLG", format!("{:X} {} {}", self.images[t].handle.value(), c[0], c[1]))
    }

    fn needs_object_pick(&self) -> bool {
        self.target.is_none()
    }

    fn on_object_pick(&mut self, handle: Handle, pt: [f64; 3]) -> CommandStep {
        match index_of(&self.images, handle).or_else(|| hit(&self.images, pt)) {
            Some(i) => {
                self.target = Some(i);
                self.msg = None;
            }
            None => self.msg = Some(tr!("non è un'immagine raster", "not a raster image").into()),
        }
        CommandStep::NeedPoint
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let Some(t) = self.target else {
            return hit(&self.images, pt)
                .map(|i| vec![PreviewWire::with_color(self.images[i].outline(), CYAN)])
                .unwrap_or_default();
        };
        let snap = &self.images[t];
        let mut out = vec![PreviewWire::with_color(snap.visible_outline(), GREY)];
        let Some(base) = self.base else { return out };
        let (fw, fh) = snap.frame.world_size();
        out.push(PreviewWire::circle(base, (fw.hypot(fh) * 0.01).max(1e-9), Some(ORANGE)));
        match self.reference {
            None => out.push(PreviewWire::line(base, pt, Some(GREY))),
            Some((rp, from)) => {
                out.push(PreviewWire::line(base, rp, Some(GREY)));
                out.push(PreviewWire::line(base, pt, Some(ORANGE)));
                if let Some(dir) = geom::direction(base, pt) {
                    let r = geom::Similarity::rotation([base[0], base[1]], dir - from);
                    let f = r.frame(&snap.frame);
                    out.push(PreviewWire::with_color(ring(snap.visible.iter().map(|&p| f.to_world(p)).collect()), ORANGE));
                }
            }
        }
        out
    }
}

/// Exact rotation angle around a given point.
pub struct RotateDialog {
    handle: Handle,
    centre: P2,
    def: DialogDef,
    done: bool,
}

impl RotateDialog {
    pub fn new(handle: Handle, centre: P2) -> Self {
        let def = DialogDef::new(tr!("Ruota immagine", "Rotate image"))
            .with_control(DialogControl::Number {
                id: "angle".into(),
                label: tr!("Angolo in gradi (positivo = antiorario)", "Angle in degrees (positive = counter-clockwise)").into(),
                default: 0.0,
                min: Some(-360.0),
                max: Some(360.0),
                step: Some(1.0),
            })
            .with_control(info(
                tr!(
                    format!("Centro di rotazione: {:.3}, {:.3}.", centre[0], centre[1]),
                    format!("Centre of rotation: {:.3}, {:.3}.", centre[0], centre[1])
                ),
            ))
            .submit_label(tr!("Ruota", "Rotate"));
        RotateDialog { handle, centre, def, done: false }
    }
}

impl InteractiveCommand for RotateDialog {
    fn prompt(&self) -> String {
        tr!("PT_ROTATE: angolo nella finestra", "PT_ROTATE: angle in the dialog").into()
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.done).then(|| self.def.clone())
    }
    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        self.done = true;
        let DialogResponse::Submitted(m) = response else {
            return CommandStep::Cancel;
        };
        let angle = get_num(&m, "angle").unwrap_or(0.0);
        if angle.abs() < 1e-12 {
            return CommandStep::Cancel;
        }
        CommandStep::Dispatch(format!("PT_ROTATEAPPLY {:X} {} {} {}", self.handle.value(), angle, self.centre[0], self.centre[1]))
    }
}

// ── PT_PURGE confirmation ───────────────────────────────────────────────────

pub struct PurgeDialog {
    def: DialogDef,
    done: bool,
}

impl PurgeDialog {
    pub fn new(paths: Vec<String>) -> Self {
        let n = paths.len();
        let mut list: Vec<String> = paths.iter().take(12).map(|p| format!("• {}", commands::file_name_only(p))).collect();
        if n > 12 {
            list.push(tr!(format!("… e altre {}", n - 12), format!("… and {} more", n - 12)));
        }
        let def = DialogDef::new(tr!("Pulisci le copie trasparenti", "Clean up transparent copies"))
            .with_control(info(tr!(
                format!("{n} copie create da \"Colore trasparente\" non sono usate da nessuna immagine di questo disegno:"),
                format!("{n} copies made by \"Transparent colour\" are not used by any image of this drawing:")
            )))
            .with_control(info(list.join("\n")))
            .with_control(info(
                tr!(
                    "Verranno spostate nella sottocartella \"_trasp-non-usate\", non cancellate: \
                     un altro disegno potrebbe usarle. Quando sei sicuro, cancella quella cartella.",
                    "They will be moved to the \"_trasp-non-usate\" subfolder, not deleted: \
                     another drawing may use them. Once you are sure, delete that folder."
                )
                .into(),
            ))
            .submit_label(tr!("Sposta", "Move"))
            .cancel_label(tr!("Annulla", "Cancel"))
            .width(560.0);
        PurgeDialog { def, done: false }
    }
}

impl InteractiveCommand for PurgeDialog {
    fn prompt(&self) -> String {
        tr!("PT_PURGE: conferma nella finestra", "PT_PURGE: confirm in the dialog").into()
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.done).then(|| self.def.clone())
    }
    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        self.done = true;
        match response {
            DialogResponse::Submitted(_) => CommandStep::Dispatch("PT_PURGEAPPLY".into()),
            _ => CommandStep::Cancel,
        }
    }
}

// ── PT_GUIDE ────────────────────────────────────────────────────────────────

/// The guide's sections: (title, text) in the interface language.
pub fn guide_sections() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            tr!("Inserisci PDF", "Insert PDF"),
            tr!(
                "Scegli il PDF, la pagina, la qualità (automatica = 300 DPI o risoluzione della scansione) e l'aspetto: \"Sfondo trasparente — adatto a sfondo scuro\" elimina gli aloni bianchi e rende leggibili le linee nere mantenendo fedeli tutti i colori. Dimensioni reali: indica la scala 1:N e le unità del disegno. Ogni PDF diventa un PNG suo sul layer PDF, dietro al disegno.",
                "Choose the PDF, page, quality (automatic = 300 DPI or the scan's resolution) and appearance: \"Transparent background — for dark viewport\" avoids white halos and makes black lines bright while keeping all colours true. Real size: give the 1:N scale and drawing units. Every PDF becomes a PNG of its own on layer PDF, behind the drawing."
            ),
        ),
        (
            tr!("Alta risoluzione (PT_HIRES)", "High resolution (PT_HIRES)"),
            tr!(
                "Rigenera un PDF già inserito a una risoluzione più alta (es. 450–1200 DPI) mantenendo posizione, scala, rotazione e ritaglio. Se il PDF è ritagliato, rigenera solo la zona visibile: velocissimo e nitidissimo anche su tavole A0.",
                "Re-renders an already placed PDF at a higher resolution (e.g. 450–1200 DPI) keeping position, scale, rotation and clip. When the PDF is clipped, re-renders just the visible zone: fast and razor-sharp even on A0 sheets."
            ),
        ),
        (
            tr!("Converti PDF esistenti", "Convert existing PDFs"),
            tr!(
                "Per i PDF già nel disegno come PDF Underlay (per esempio messi con AutoCAD), anche quando Open CAD Studio non li mostra perché il percorso salvato non porta al file. Li trasforma in PDF del plugin nella stessa posizione, scala, rotazione e ritaglio; il PDF viene cercato al percorso salvato e nella cartella del disegno. Se manca ancora, Cerca PDF in cartella: scegli un file nella cartella dove sono i PDF. Ctrl+Z annulla.",
                "For PDFs already in the drawing as PDF underlays (e.g. placed with AutoCAD), even when Open CAD Studio does not show them because the stored path does not lead to the file. Turns them into plugin PDFs in the same place, scale, rotation and clip; the PDF is looked for at the stored path and in the drawing's folder. If still missing, Find PDFs in folder: pick a file in the folder where the PDFs are. Ctrl+Z undoes."
            ),
        ),
        (
            tr!("Scala / dimensioni", "Scale / size"),
            tr!(
                "Scala il PDF con un fattore che calcoli tu (es. 0,5 o 2,37), oppure a larghezza, altezza o DPI esatti. Trascina: a occhio tenendo fermo un angolo. Allinea 2 punti: sposta, ruota e scala portando due punti del PDF sui punti giusti.",
                "Scale the PDF by a factor you work out (e.g. 0.5 or 2.37), or to an exact width, height or DPI. Drag: by eye keeping a corner fixed. Align 2 points: move, turn and scale by bringing two points of the PDF onto the right spots."
            ),
        ),
        (
            tr!("Taglia con linea", "Cut with line"),
            tr!(
                "Clic sul PDF, poi i punti della linea di taglio (anche spezzata, non serve chiuderla né arrivare ai bordi: viene prolungata da lato a lato) e Invio; oppure seleziona una linea o polilinea aperta già disegnata. Poi clicca la parte da tenere: l'altra sparisce.",
                "Click the PDF, then the points of the cut line (it may bend; it need not be closed nor reach the edges: it is extended from side to side) and Enter; or select a line or open polyline already drawn. Then click the part to keep: the other one disappears."
            ),
        ),
        (
            tr!("Separa con linea", "Split with line"),
            tr!(
                "Come Taglia con linea, ma le due parti restano entrambe, come due PDF distinti: la parte cliccata diventa un PDF nuovo che puoi spostare.",
                "Like Cut with line, but both parts stay, as two separate PDFs: the part clicked becomes a new PDF you can move."
            ),
        ),
        (
            tr!("Ritaglia / Foro / Separa pezzo", "Clip / Hole / Split piece"),
            tr!(
                "Con un rettangolo (due angoli), un poligono a clic o una polilinea chiusa / cerchio / ellisse: tiene l'interno, lo nasconde o lo stacca in un PDF nuovo. Togli ritaglio annulla.",
                "With a rectangle (two corners), a polygon by clicks or a closed polyline / circle / ellipse: keeps the inside, hides it or splits it off into a new PDF. Remove clip undoes it."
            ),
        ),
        (
            tr!("Colore trasparente", "Transparent colour"),
            tr!(
                "Clic sul PDF, poi sul colore da togliere (il bianco della carta, un rosso…). La trasparenza vale SOLO per il PDF scelto. Con \"Bordi sfumati senza alone\" (attivo di serie) elimina l'alone bianco attorno a linee e testi mantenendo i colori. \"Solo l'area\" toglie solo la zona collegata. Togli trasparenza la spegne.",
                "Click the PDF, then the colour to drop (the paper's white, a red…). Transparency applies to the chosen PDF ONLY. With \"Soft edges without halo\" (on by default) it removes the white halo around lines and text while keeping colours. \"Area only\" drops just the connected region. Transparency off turns it off."
            ),
        ),
        (
            tr!("Aspetto e qualità (PT_APPEARANCE)", "Appearance and quality (PT_APPEARANCE)"),
            tr!(
                "Regola dissolvenza (fade), contrasto e luminosità in modo istantaneo senza creare nuovi file (ideale per attenuare il PDF sotto le linee CAD), oppure applica filtri qualità: adattamento a sfondo scuro mantenendo i colori, rinforzo linee sottili o pulizia scansioni (auto-livelli).",
                "Adjusts fade, contrast and brightness instantly without creating new files (ideal for toning down the PDF under CAD lines), or applies quality filters: dark-viewport adaptation keeping colours, thin-line boost or scan cleanup (auto-levels)."
            ),
        ),
        (
            tr!("Vedere un PDF sotto l'altro", "Seeing one PDF under another"),
            tr!(
                "Rendi trasparente lo sfondo del PDF che sta sopra, poi usa Porta davanti / Porta dietro per scegliere quale sta sopra: attraverso le parti trasparenti si vede quello sotto.",
                "Make the background of the PDF on top transparent, then use Bring to front / Send behind to choose which one is on top: the one below shows through the transparent parts."
            ),
        ),
        (
            tr!("Scheda Raster", "Raster tab"),
            tr!(
                "Per foto, scansioni e mappe in JPG, PNG, TIFF, BMP, GIF o WebP: Inserisci immagine le mette sul layer RASTER; ritaglio, trasparenza, scala, allineamento e aspetto sono gli stessi strumenti dei PDF. Cambia percorso collega un'immagine a un altro file; Cerca in cartella ritrova le immagini il cui file è stato spostato.",
                "For photos, scans and maps in JPG, PNG, TIFF, BMP, GIF or WebP: Insert image puts them on layer RASTER; clip, transparency, scale, alignment and appearance are the same tools as for PDFs. Change path links an image to another file; Find in folder finds images whose file was moved."
            ),
        ),
        (
            tr!("Elenco / Pulisci copie", "List / Clean up copies"),
            tr!(
                "Elenco: PDF e immagini con percorso, pixel, dimensioni e stato del file. Pulisci copie: sposta in una sottocartella le copie trasparenti non più usate.",
                "List: PDFs and images with path, pixels, size and file status. Clean up copies: moves unused transparent copies to a subfolder."
            ),
        ),
        (
            tr!("Altro", "More"),
            tr!(
                "Ogni comando si annulla con Ctrl+Z. Comandi da tastiera: PT_HELP (riepilogo), PT_PATH / PT_FIND (file spostati), PT_LANG AUTO|IT|EN|ES|FR|DE|PT, PT_DIAG ON|OFF. Progetto amatoriale, senza garanzia: tieni una copia dei disegni.",
                "Every command undoes with Ctrl+Z. Typed commands: PT_HELP (summary), PT_PATH / PT_FIND (moved files), PT_LANG AUTO|IT|EN|ES|FR|DE|PT, PT_DIAG ON|OFF. Hobby project, no warranty: keep a copy of your drawings."
            ),
        ),
    ]
}

pub struct GuideDialog {
    def: DialogDef,
    done: bool,
}

impl GuideDialog {
    pub fn new() -> Self {
        let mut def = DialogDef::new(tr!("PDF Tools — guida rapida", "PDF Tools — quick guide"));
        for (title, text) in guide_sections() {
            def = def.with_control(info(format!("▸ {title}\n{text}")));
        }
        let def = def.submit_label(tr!("Chiudi", "Close")).cancel_label(tr!("Chiudi", "Close")).width(680.0);
        GuideDialog { def, done: false }
    }
}

impl Default for GuideDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl InteractiveCommand for GuideDialog {
    fn prompt(&self) -> String {
        tr!("PT_GUIDE: guida rapida", "PT_GUIDE: quick guide").into()
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.done).then(|| self.def.clone())
    }
    fn on_dialog_response(&mut self, _response: DialogResponse) -> CommandStep {
        self.done = true;
        CommandStep::Cancel
    }
}

#[cfg(test)]
mod attach_tests {
    use super::*;

    #[test]
    fn image_sizes_match_the_pdf_ones() {
        // the answer is read with ATTACH_MODES whichever dialog was shown
        let keys = |o: Options| o.iter().map(|(k, _)| *k).collect::<Vec<_>>();
        assert_eq!(keys(ATTACH_MODES), keys(IMAGE_MODES));
    }

    #[test]
    fn layer_choices() {
        let have = ["0".to_string(), "raster".to_string()];
        assert_eq!(attach_layer_options(&have, commands::IMAGE_LAYER), [("raster".to_string(), false), ("0".to_string(), false)]);
        assert_eq!(attach_layer_options(&have[..1], commands::IMAGE_LAYER)[0], ("RASTER".to_string(), true));
    }

    #[test]
    fn image_dialog_answer_places_the_image() {
        let mut d = AttachDialog::image(String::new(), 0, Vec::new(), None);
        let m = HashMap::from([("file".to_string(), DialogValue::FilePath("a.png".into())), ("mode".to_string(), DialogValue::Number(1.0))]);
        match d.on_dialog_response(DialogResponse::Submitted(m)) {
            CommandStep::Dispatch(c) => {
                assert_eq!(c, "PT_ATTACHPLACE");
                assert!(take_deferred(&c).is_some_and(|a| a.starts_with("SCREEN ")));
            }
            _ => panic!("no command"),
        }
    }
}
