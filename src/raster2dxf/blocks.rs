// SPDX-License-Identifier: GPL-3.0-only
//! Doors and windows as blocks: equal ones share a definition, whichever way
//! they are turned.

use std::collections::BTreeMap;

use crate::raster2dxf::measures::opening_of;
use crate::raster2dxf::SolvedSegment;

type Piece = [[f64; 2]; 2];

/// A block: its lines in metres, from the corner of the opening, along the
/// wall and out of it.
#[derive(Debug, Clone)]
pub struct Shape {
    pub layer: String,
    /// Width of the opening in centimetres.
    pub wide_cm: i64,
    width: f64,
    faces: Vec<Piece>,
    rest: Vec<Piece>,
}

impl Shape {
    pub fn lines(&self) -> impl Iterator<Item = &Piece> {
        self.faces.iter().chain(&self.rest)
    }

    fn like(&self, o: &Shape) -> bool {
        let near = |a: &[Piece], b: &[Piece], tol: f64| {
            a.len() == b.len() && a.iter().zip(b).all(|(p, q)| (0..2).all(|i| (0..2).all(|k| (p[i][k] - q[i][k]).abs() <= tol)))
        };
        self.layer == o.layer && (self.width - o.width).abs() <= 0.003 && near(&self.faces, &o.faces, 0.006) && near(&self.rest, &o.rest, 0.025)
    }
}

/// Where a block goes: `mirrored` is flipped across its own first axis.
#[derive(Debug, Clone)]
pub struct Place {
    pub shape: usize,
    pub at: [f64; 2],
    pub turn_deg: f64,
    pub mirrored: bool,
}

/// The openings of the drawing as shapes and places, and which of the
/// segments they stand for.
pub fn collect(segs: &[SolvedSegment]) -> (Vec<Shape>, Vec<Place>, Vec<bool>) {
    let mut used = vec![false; segs.len()];
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, s) in segs.iter().enumerate() {
        if let Some(g) = opening_of(&s.id) {
            groups.entry(g).or_default().push(i);
        }
    }
    let mut shapes: Vec<Shape> = Vec::new();
    let mut places = Vec::new();
    for ids in groups.values() {
        let (own, leaf): (Vec<usize>, Vec<usize>) = ids.iter().copied().partition(|&i| segs[i].id.starts_with("apertura_"));
        if own.len() < 2 {
            continue;
        }
        let up = {
            let s = &segs[own[0]];
            (s.y2_m - s.y1_m).abs() > (s.x2_m - s.x1_m).abs()
        };
        // Along the wall, across it.
        let tr = |i: usize| -> Piece {
            let s = &segs[i];
            if up { [[s.y1_m, s.x1_m], [s.y2_m, s.x2_m]] } else { [[s.x1_m, s.y1_m], [s.x2_m, s.y2_m]] }
        };
        let ends: Vec<[f64; 2]> = own.iter().flat_map(|&i| tr(i)).collect();
        let of = |k: usize| ends.iter().map(move |p| p[k]);
        let (lo, hi) = (of(0).fold(f64::MAX, f64::min), of(0).fold(f64::MIN, f64::max));
        let (p, q) = (of(1).fold(f64::MAX, f64::min), of(1).fold(f64::MIN, f64::max));
        if hi - lo < 0.2 || q - p < 0.02 {
            continue;
        }
        // The four ways to look at it.
        let mut ways: Vec<(Shape, f64, f64, f64, f64)> = Vec::new();
        for (t0, ts) in [(lo, 1.0), (hi, -1.0)] {
            for (r0, rs) in [(p, -1.0), (q, 1.0)] {
                let put = |list: &[usize]| -> Vec<Piece> {
                    let mut out: Vec<Piece> = list.iter().map(|&i| tr(i).map(|e| [(e[0] - t0) * ts, (e[1] - r0) * rs])).collect();
                    for l in &mut out {
                        if l[0][0] > l[1][0] + 1e-6 {
                            l.swap(0, 1);
                        }
                    }
                    out
                };
                let mut lines = put(&own);
                lines.sort_by(|a, b| b[0][1].total_cmp(&a[0][1]));
                let (faces, mut rest): (Vec<Piece>, Vec<Piece>) =
                    lines.into_iter().partition(|l| l[0][1].abs() < 0.004 || (l[0][1] + q - p).abs() < 0.004);
                rest.extend(put(&leaf));
                let shape = Shape {
                    layer: segs[own[0]].layer.clone(),
                    wide_cm: ((hi - lo) * 100.0).round() as i64,
                    width: hi - lo,
                    faces,
                    rest,
                };
                ways.push((shape, t0, ts, r0, rs));
            }
        }
        let known = ways.iter().find_map(|w| shapes.iter().position(|s| s.like(&w.0)).map(|k| (k, w)));
        let (shape, (_, t0, ts, r0, rs)) = match known {
            Some(found) => found,
            None => {
                // The leaf opens forward, hinged at the origin.
                let weight = |w: &Shape| {
                    let sum = |k: usize| w.rest.iter().flatten().map(|p| p[k]).sum::<f64>();
                    sum(0) * 0.1 - sum(1)
                };
                let best = ways.iter().min_by(|a, b| weight(&a.0).total_cmp(&weight(&b.0))).unwrap_or(&ways[0]);
                shapes.push(best.0.clone());
                (shapes.len() - 1, best)
            }
        };
        // Directions of the two axes of the block in the drawing.
        let (u, v) = if up { ([0.0, *ts], [*rs, 0.0]) } else { ([*ts, 0.0], [0.0, *rs]) };
        places.push(Place {
            shape,
            at: if up { [*r0, *t0] } else { [*t0, *r0] },
            turn_deg: f64::atan2(u[1], u[0]).to_degrees().rem_euclid(360.0),
            mirrored: u[0] * v[1] - u[1] * v[0] < 0.0,
        });
        for &i in ids {
            used[i] = true;
        }
    }
    (shapes, places, used)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(id: &str, layer: &str, a: [f64; 2], b: [f64; 2]) -> SolvedSegment {
        SolvedSegment {
            id: id.into(),
            x1_m: a[0],
            y1_m: a[1],
            x2_m: b[0],
            y2_m: b[1],
            x1_px: 0.0,
            y1_px: 0.0,
            x2_px: 0.0,
            y2_px: 0.0,
            length_m: 0.0,
            target_length_m: None,
            error_mm: None,
            constrained: false,
            layer: layer.into(),
        }
    }

    /// Back in the drawing, as the CAD does it.
    fn drawn(s: &Shape, p: &Place) -> Vec<Piece> {
        let (sin, cos) = p.turn_deg.to_radians().sin_cos();
        s.lines()
            .map(|l| {
                l.map(|e| {
                    let (x, y) = (e[0], if p.mirrored { -e[1] } else { e[1] });
                    [p.at[0] + x * cos - y * sin, p.at[1] + x * sin + y * cos]
                })
            })
            .collect()
    }

    #[test]
    fn equal_doors_share_a_block_however_turned() {
        let mut s = Vec::new();
        // The same door in a level and in an upright wall, opening each way.
        for (g, (t0, ts, r0, rs, up)) in
            [(1.0, 1.0, 2.0, 1.0, false), (5.0, -1.0, 2.0, 1.0, false), (3.0, 1.0, 7.0, -1.0, true), (9.0, -1.0, 7.0, -1.0, true)].into_iter().enumerate()
        {
            let at = |t: f64, r: f64| {
                let (t, r) = (t0 + ts * t, r0 + rs * r);
                if up { [r, t] } else { [t, r] }
            };
            s.push(seg(&format!("apertura_{g}_0"), "PORTE", at(0.0, 0.0), at(0.8, 0.0)));
            s.push(seg(&format!("apertura_{g}_1"), "PORTE", at(0.0, -0.1), at(0.8, -0.1)));
            s.push(seg(&format!("anta_{g}_0_0"), "PORTE", at(0.0, 0.0), at(0.0, 0.8)));
        }
        s.push(seg("tratto_1", "MURI", [0.0, 0.0], [1.0, 0.0]));
        let (shapes, places, used) = collect(&s);
        assert_eq!((shapes.len(), places.len(), shapes[0].wide_cm), (1, 4, 80));
        assert_eq!(used.iter().filter(|u| !**u).count(), 1);
        for (g, p) in places.iter().enumerate() {
            let lines = drawn(&shapes[p.shape], p);
            for o in &s[g * 3..g * 3 + 3] {
                let (a, b) = ([o.x1_m, o.y1_m], [o.x2_m, o.y2_m]);
                let same = |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) < 1e-6;
                assert!(lines.iter().any(|l| (same(l[0], a) && same(l[1], b)) || (same(l[0], b) && same(l[1], a))), "{} {lines:?}", o.id);
            }
        }
    }
}
