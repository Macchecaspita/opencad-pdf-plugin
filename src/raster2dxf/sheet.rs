// SPDX-License-Identifier: GPL-3.0-only
//! The border of the sheet and its title block, told apart from the building.
//!
//! They go on a layer of their own, `CARTIGLIO`: nothing is lost, and one
//! click hides them. When in doubt a line stays where it was.

use std::collections::BTreeMap;

use crate::raster2dxf::{angle_diff_deg, DetectedText, VectorSegment};

pub const LAYER: &str = "CARTIGLIO";

/// Share of the page a border must enclose.
const MIN_AREA: f64 = 0.5;
/// Ends nearer than this are joined.
const TOUCH_PX: f64 = 3.0;

/// Long level or upright line, maybe broken: position across, stretch along.
struct Run {
    pos: f64,
    lo: f64,
    hi: f64,
    ink: f64,
}

/// Rectangle: left, top, right, bottom.
type Rect = [f64; 4];

fn level(s: &VectorSegment) -> bool {
    angle_diff_deg(s.angle_deg, 0.0) <= 2.0
}

fn upright(s: &VectorSegment) -> bool {
    angle_diff_deg(s.angle_deg, 90.0) <= 2.0
}

/// Runs of collinear lines at least `min_len` long, holes included.
fn runs(segs: &[VectorSegment], horizontal: bool, min_len: f64) -> Vec<Run> {
    let mut parts: Vec<(f64, f64, f64)> = segs
        .iter()
        .filter(|s| s.enabled && if horizontal { level(s) } else { upright(s) })
        .map(|s| {
            if horizontal {
                ((s.y1 + s.y2) * 0.5, s.x1.min(s.x2), s.x1.max(s.x2))
            } else {
                ((s.x1 + s.x2) * 0.5, s.y1.min(s.y2), s.y1.max(s.y2))
            }
        })
        .collect();
    // Longest first: the others gather around it.
    parts.sort_by(|a, b| (b.2 - b.1).total_cmp(&(a.2 - a.1)));
    let mut out: Vec<Run> = Vec::new();
    for (pos, lo, hi) in parts {
        if let Some(r) = out.iter_mut().find(|r| (r.pos - pos).abs() <= 2.5) {
            r.ink += hi - lo;
            r.lo = r.lo.min(lo);
            r.hi = r.hi.max(hi);
        } else {
            out.push(Run { pos, lo, hi, ink: hi - lo });
        }
    }
    out.retain(|r| r.hi - r.lo >= min_len && r.ink >= (r.hi - r.lo) * 0.6);
    out
}

/// Rectangles that enclose most of the page, smallest first.
fn borders(segs: &[VectorSegment], w: f64, h: f64) -> Vec<Rect> {
    let (hs, vs) = (runs(segs, true, w * 0.55), runs(segs, false, h * 0.55));
    let tol = w.max(h) * 0.02;
    let mut found: Vec<Rect> = Vec::new();
    for t in &hs {
        for b in hs.iter().filter(|b| b.pos > t.pos) {
            for l in &vs {
                for r in vs.iter().filter(|r| r.pos > l.pos) {
                    let across = |x: &Run| x.lo <= l.pos + tol && x.hi >= r.pos - tol;
                    let down = |x: &Run| x.lo <= t.pos + tol && x.hi >= b.pos - tol;
                    let area = (r.pos - l.pos) * (b.pos - t.pos);
                    if across(t) && across(b) && down(l) && down(r) && area >= w * h * MIN_AREA {
                        found.push([l.pos, t.pos, r.pos, b.pos]);
                    }
                }
            }
        }
    }
    found.sort_by(|a, b| ((a[2] - a[0]) * (a[3] - a[1])).total_cmp(&((b[2] - b[0]) * (b[3] - b[1]))));
    found
}

fn on_border(s: &VectorSegment, r: &Rect) -> bool {
    let (x0, x1, y0, y1) = (s.x1.min(s.x2), s.x1.max(s.x2), s.y1.min(s.y2), s.y1.max(s.y2));
    let near = |a: f64, b: f64| (a - b).abs() <= 2.5;
    (level(s) && (near(y0, r[1]) || near(y0, r[3])) && x1 >= r[0] && x0 <= r[2])
        || (upright(s) && (near(x0, r[0]) || near(x0, r[2])) && y1 >= r[1] && y0 <= r[3])
}

fn dist(p: [f64; 2], s: &VectorSegment) -> f64 {
    let (dx, dy) = (s.x2 - s.x1, s.y2 - s.y1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 < 1e-9 { 0.0 } else { (((p[0] - s.x1) * dx + (p[1] - s.y1) * dy) / l2).clamp(0.0, 1.0) };
    (p[0] - s.x1 - t * dx).hypot(p[1] - s.y1 - t * dy)
}

fn touch(a: &VectorSegment, b: &VectorSegment) -> bool {
    if a.x1.max(a.x2) + TOUCH_PX < b.x1.min(b.x2)
        || b.x1.max(b.x2) + TOUCH_PX < a.x1.min(a.x2)
        || a.y1.max(a.y2) + TOUCH_PX < b.y1.min(b.y2)
        || b.y1.max(b.y2) + TOUCH_PX < a.y1.min(a.y2)
    {
        return false;
    }
    let ends = |s: &VectorSegment| [[s.x1, s.y1], [s.x2, s.y2]];
    if ends(a).into_iter().any(|p| dist(p, b) <= TOUCH_PX) || ends(b).into_iter().any(|p| dist(p, a) <= TOUCH_PX) {
        return true;
    }
    // Crossing in the middle.
    let side = |s: &VectorSegment, p: [f64; 2]| (s.x2 - s.x1) * (p[1] - s.y1) - (s.y2 - s.y1) * (p[0] - s.x1);
    let (ea, eb) = (ends(a), ends(b));
    side(a, eb[0]) * side(a, eb[1]) < 0.0 && side(b, ea[0]) * side(b, ea[1]) < 0.0
}

/// Lines joined to each other, as lists of indices.
fn components(segs: &[VectorSegment]) -> Vec<Vec<usize>> {
    let mut left: Vec<usize> = (0..segs.len()).filter(|&i| segs[i].enabled).collect();
    let mut out = Vec::new();
    while let Some(first) = left.pop() {
        let mut comp = vec![first];
        let mut head = 0;
        while head < comp.len() {
            let cur = comp[head];
            head += 1;
            left.retain(|&j| {
                let joined = touch(&segs[cur], &segs[j]);
                if joined {
                    comp.push(j);
                }
                !joined
            });
        }
        out.push(comp);
    }
    out
}

/// Moves the border of the sheet, the title block joined to it and what lies
/// outside the border to the layer `CARTIGLIO`. Returns how many lines moved.
pub fn separate_sheet_frame(
    segs: &mut [VectorSegment],
    counts: &mut BTreeMap<String, usize>,
    width_px: usize,
    height_px: usize,
) -> usize {
    let borders = borders(segs, width_px as f64, height_px as f64);
    let Some(&inner) = borders.first() else { return 0 };

    let mut moved: Vec<usize> = Vec::new();
    for comp in components(segs) {
        // Windows, doors and stairs: this is (also) the building.
        let building = comp.iter().filter(|&&i| matches!(segs[i].layer.as_str(), "FINESTRE" | "PORTE" | "SCALE")).count();
        let border: Vec<usize> = comp.iter().copied().filter(|&i| borders.iter().any(|r| on_border(&segs[i], r))).collect();
        if building >= 3 {
            // The outer walls of a building that fills the page look like a
            // border, but have windows and doors on them.
            let open = |b: &usize| {
                comp.iter().any(|&i| matches!(segs[i].layer.as_str(), "FINESTRE" | "PORTE" | "SCALE") && touch(&segs[i], &segs[*b]))
            };
            if !border.iter().any(open) {
                moved.extend(border);
            }
            continue;
        }
        let outside = comp.iter().all(|&i| {
            let s = &segs[i];
            let (x0, x1, y0, y1) = (s.x1.min(s.x2), s.x1.max(s.x2), s.y1.min(s.y2), s.y1.max(s.y2));
            x1 < inner[0] || x0 > inner[2] || y1 < inner[1] || y0 > inner[3]
        });
        if !border.is_empty() || outside {
            moved.extend(comp);
        }
    }
    for &i in &moved {
        if let Some(n) = counts.get_mut(&segs[i].layer) {
            *n = n.saturating_sub(1);
        }
        segs[i].layer = LAYER.to_string();
    }
    if !moved.is_empty() {
        counts.insert(LAYER.to_string(), moved.len());
    }
    moved.len()
}

/// Metres per pixel from a scale bar: a text such as "10 metri" halfway
/// between two ticks of the border.
pub fn scale_bar_m_per_px(segs: &[VectorSegment], texts: &[DetectedText]) -> Option<f64> {
    texts.iter().find_map(|t| {
        let metres: f64 = t.raw_text.trim().to_lowercase().strip_suffix("metri")?.trim().replace(',', ".").parse().ok()?;
        if !(1.0..=1000.0).contains(&metres) {
            return None;
        }
        let upright = t.angle_deg > 45.0;
        let axis = if upright { 90.0 } else { 0.0 };
        // Along the bar, across it.
        let split = |x: f64, y: f64| if upright { (y, x) } else { (x, y) };
        let (along, across) = split(t.cx, t.cy);
        let height = t.width_px.min(t.height_px);
        let (mut before, mut after) = (f64::MIN, f64::MAX);
        for s in segs.iter().filter(|s| s.length_px <= 40.0 && angle_diff_deg(s.angle_deg, axis) > 20.0) {
            let (a, c) = split((s.x1 + s.x2) * 0.5, (s.y1 + s.y2) * 0.5);
            if (c - across).abs() > height * 3.0 {
                continue;
            }
            if a < along { before = before.max(a) } else { after = after.min(a) }
        }
        let bar = after - before;
        let centred = ((after + before) * 0.5 - along).abs() <= bar * 0.25;
        (before > f64::MIN && after < f64::MAX && bar >= 20.0 && centred).then(|| metres / bar)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster2dxf::normalize_angle_deg;

    fn seg(layer: &str, x1: f64, y1: f64, x2: f64, y2: f64) -> VectorSegment {
        VectorSegment {
            id: String::new(),
            x1,
            y1,
            x2,
            y2,
            length_px: (x2 - x1).hypot(y2 - y1),
            angle_deg: normalize_angle_deg(x2 - x1, y2 - y1),
            layer: layer.into(),
            source: String::new(),
            enabled: true,
        }
    }

    fn rect(layer: &str, r: Rect) -> Vec<VectorSegment> {
        let [l, t, rr, b] = r;
        vec![seg(layer, l, t, rr, t), seg(layer, rr, t, rr, b), seg(layer, rr, b, l, b), seg(layer, l, b, l, t)]
    }

    fn on_layer(segs: &[VectorSegment], layer: &str) -> usize {
        segs.iter().filter(|s| s.layer == layer).count()
    }

    #[test]
    fn border_and_title_block_leave_the_walls() {
        // Border (its top broken in two), title block in a corner, a house.
        let mut segs = rect("MURI", [30.0, 300.0, 970.0, 1370.0]);
        segs[0] = seg("MURI", 30.0, 300.0, 500.0, 300.0);
        segs.push(seg("MURI", 520.0, 300.0, 970.0, 300.0));
        segs.extend(rect("MURI", [700.0, 60.0, 970.0, 300.0]));
        segs.push(seg("MURI", 700.0, 150.0, 970.0, 150.0));
        segs.push(seg("MURI", 40.0, 100.0, 52.0, 100.0)); // a leftover of the heading
        let sheet = segs.len();
        segs.extend(rect("MURI", [300.0, 500.0, 600.0, 900.0]));
        segs.extend(rect("MURI", [310.0, 510.0, 590.0, 890.0]));
        let mut counts = BTreeMap::from([("MURI".to_string(), segs.len())]);
        assert_eq!(separate_sheet_frame(&mut segs, &mut counts, 1000, 1400), sheet);
        assert_eq!(on_layer(&segs, "MURI"), 8);
        assert!(segs[sheet..].iter().all(|s| s.layer == "MURI"));
        assert_eq!((counts["MURI"], counts[LAYER]), (8, sheet));
    }

    #[test]
    fn a_house_as_large_as_the_page_stays() {
        // The outer face of the walls encloses the page, with windows on it.
        let mut segs = rect("MURI", [40.0, 40.0, 960.0, 960.0]);
        segs.extend(rect("MURI", [52.0, 52.0, 948.0, 948.0]));
        for x in [200.0, 260.0, 500.0, 560.0] {
            segs.push(seg("FINESTRE", x, 40.0, x, 52.0));
        }
        let before = on_layer(&segs, "MURI");
        let mut counts = BTreeMap::new();
        separate_sheet_frame(&mut segs, &mut counts, 1000, 1000);
        // The faces with the windows on them must stay on the walls.
        assert_eq!(on_layer(&segs, "FINESTRE"), 4);
        assert_eq!(on_layer(&segs, "MURI"), before);
    }

    #[test]
    fn without_a_border_nothing_moves() {
        let mut segs = rect("MURI", [300.0, 300.0, 600.0, 600.0]);
        assert_eq!(separate_sheet_frame(&mut segs, &mut BTreeMap::new(), 1000, 1000), 0);
    }
}
