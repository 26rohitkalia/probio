//! Trying changes on a copy of a board, and what the ways of current over a board have in common.

use std::collections::BTreeMap;
use std::f64::consts::PI;

use probio_field::peec::Fast;
use probio_field::raster::Conductors;
use probio_kicad::layout::{distance, is_inside, BoardLayout, Fill, Pad, Point, Track, Via};
use serde::Serialize;

use super::planes::{extent, whole};
use super::room::room_for;

/// Distance kept from other copper by what is tried.
const CLEARANCE_MM: f64 = 0.2;

/// Current per millimetre where the loop runs, for one ampere in it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FlowMap {
    pub origin: Point,
    pub pitch: f64,
    pub columns: usize,
    /// By layer: its number, and a value for each cell, row by row.
    pub layers: Vec<(usize, Vec<f64>)>,
}

impl FlowMap {
    /// From places on the copper: layer, position, how far it reaches, and its value.
    pub(super) fn of_places(layout: &BoardLayout, places: &[(usize, Point, f64, f64)]) -> Self {
        let [low, high] = extent(layout).unwrap_or([[0.0; 2], [1.0; 2]]);
        let (w, h) = (high[0] - low[0], high[1] - low[1]);
        let pitch = (w * h / 6e4).sqrt().max(0.25);
        let (columns, rows) = (whole(w / pitch) + 1, whole(h / pitch) + 1);
        let mut layers: BTreeMap<usize, Vec<f64>> = BTreeMap::new();
        for &(layer, at, radius, value) in places {
            let cells = layers
                .entry(layer)
                .or_insert_with(|| vec![0.0; columns * rows]);
            let r = whole((radius / pitch).ceil());
            let (x, y) = (
                whole((at[0] - low[0]) / pitch),
                whole((at[1] - low[1]) / pitch),
            );
            for j in y.saturating_sub(r)..=(y + r).min(rows - 1) {
                for i in x.saturating_sub(r)..=(x + r).min(columns - 1) {
                    let cell = &mut cells[j * columns + i];
                    *cell = cell.max(value);
                }
            }
        }
        Self {
            origin: low,
            pitch,
            columns,
            layers: layers.into_iter().collect(),
        }
    }
}

/// Nodes of the grid under some pads.
pub(super) fn nodes_of(metal: &Conductors, layout: &BoardLayout, pads: &[usize]) -> Vec<u32> {
    let mut all: Vec<u32> = Vec::new();
    for pad in pads.iter().map(|&p| &layout.pads[p]) {
        let (Some(net), Some(&layer)) = (pad.net, pad.layers.first()) else {
            continue;
        };
        let net = u32::try_from(net).unwrap_or(u32::MAX);
        all.extend(metal.nodes_near(net, layer, pad.at, pad.reach(), |p| pad.contains(p, 0.0)));
    }
    all.sort_unstable();
    all.dedup();
    all
}

/// Where the current of several ports together goes, with so many amperes through each.
#[allow(clippy::cast_precision_loss)]
pub(super) fn flow_map(metal: &Conductors, fast: &Fast, amps: &[f64]) -> FlowMap {
    let sum = |of: &[Vec<f64>], branch: usize| -> f64 {
        of.iter().zip(amps).map(|(v, a)| v[branch] * a).sum()
    };
    let flat = fast.amps.first().map_or(0, Vec::len) - metal.risers.len();
    // Current along both directions of every node, then as a coarser picture.
    let g = metal.grid;
    let mut along = vec![[0.0_f64; 2]; metal.nodes.len()];
    let links = metal.links.len();
    for b in 0..flat {
        let link = &metal.links[b % links];
        let i = sum(&fast.amps, b) / 2.0;
        for node in [link.from, link.to] {
            along[node as usize][usize::from(!link.along_x)] += i;
        }
    }
    let fold = g.nx.max(g.ny).div_ceil(90).max(1);
    let (columns, rows) = (g.nx.div_ceil(fold), g.ny.div_ceil(fold));
    let mut layers: Vec<(usize, Vec<f64>)> = Vec::new();
    for (node, i) in metal.nodes.iter().zip(&along) {
        let density = i[0].hypot(i[1]) / g.pitch;
        let layer = node.layer as usize;
        if layers.last().map_or(true, |x| x.0 != layer) {
            layers.push((layer, vec![0.0; columns * rows]));
        }
        if let Some((_, cells)) = layers.last_mut() {
            let cell = &mut cells[node.y as usize / fold * columns + node.x as usize / fold];
            *cell = cell.max((density * 1e4).round() / 1e4);
        }
    }
    layers.retain(|(_, cells)| cells.iter().any(|c| *c > 0.005));
    FlowMap {
        origin: g.origin,
        pitch: g.pitch * fold as f64,
        columns,
        layers,
    }
}

pub(super) fn nearest(
    layout: &BoardLayout,
    a: &[usize],
    b: &[usize],
) -> Option<(f64, usize, usize)> {
    a.iter()
        .flat_map(|&p| b.iter().map(move |&q| (p, q)))
        .map(|(p, q)| (distance(layout.pads[p].at, layout.pads[q].at), p, q))
        .min_by(|x, y| x.0.total_cmp(&y.0))
}

pub(super) fn invert(mut m: Vec<Vec<f64>>) -> Vec<Vec<f64>> {
    let n = m.len();
    let mut out = vec![vec![0.0; n]; n];
    for (i, row) in out.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for k in 0..n {
        let pivot = m[k][k];
        for j in 0..n {
            m[k][j] /= pivot;
            out[k][j] /= pivot;
        }
        for i in (0..n).filter(|&i| i != k) {
            let f = m[i][k];
            for j in 0..n {
                let (a, b) = (m[k][j], out[k][j]);
                m[i][j] -= f * a;
                out[i][j] -= f * b;
            }
        }
    }
    out
}

/// Room to try things in: the board near the loop.
pub(super) fn nearby(layout: &BoardLayout, middle: Point, reach: f64) -> BoardLayout {
    let near = |p: Point| distance(p, middle) < reach;
    BoardLayout {
        tracks: layout
            .tracks
            .iter()
            .filter(|t| {
                let half = [(t.from[0] + t.to[0]) / 2.0, (t.from[1] + t.to[1]) / 2.0];
                distance(half, middle) < reach + distance(t.from, t.to) / 2.0
            })
            .cloned()
            .collect(),
        vias: layout.vias.iter().filter(|v| near(v.at)).cloned().collect(),
        pads: layout
            .pads
            .iter()
            .filter(|p| distance(p.at, middle) < reach + p.reach())
            .cloned()
            .collect(),
        fills: Vec::new(),
        ..layout.clone()
    }
}

/// A track of this net and width can go here without coming too close to anything.
pub(super) fn is_clear(
    local: &mut BoardLayout,
    net: usize,
    layer: usize,
    [a, b]: [Point; 2],
    w: f64,
) -> bool {
    let blocked = |p: &Pad| {
        p.net != Some(net)
            && p.layers.contains(&layer)
            && (p.contains(a, CLEARANCE_MM) || p.contains(b, CLEARANCE_MM))
    };
    if local.pads.iter().any(blocked) {
        return false;
    }
    local.tracks.push(Track {
        net,
        layer,
        from: a,
        to: b,
        width: w,
        source: usize::MAX,
    });
    let room = room_for(local, &[local.tracks.len() - 1], CLEARANCE_MM);
    local.tracks.pop();
    room.map_or(true, |r| r.width >= w - 1e-9)
}

const VIA_SIZE_MM: f64 = 0.6;
const VIA_DRILL_MM: f64 = 0.3;

/// Up to two vias beside a pad, with the track to them.
pub(super) fn add_vias(layout: &mut BoardLayout, local: &mut BoardLayout, pad: &Pad) -> usize {
    let (Some(net), Some(&layer)) = (pad.net, pad.layers.first()) else {
        return 0;
    };
    let last = layout.layers.len() - 1;
    let mut found = 0;
    for k in 0..16 {
        let (s, c) = (f64::from(k) * PI / 8.0).sin_cos();
        // Just outside the pad in this direction.
        let edge = (1..200)
            .map(|n| f64::from(n) * 0.05)
            .find(|r| !pad.contains([pad.at[0] + r * c, pad.at[1] + r * s], 0.0));
        let r = edge.unwrap_or(0.0) + VIA_SIZE_MM / 2.0;
        let at = [pad.at[0] + r * c, pad.at[1] + r * s];
        let far = layout
            .vias
            .iter()
            .all(|v| v.net != net || distance(v.at, at) > VIA_SIZE_MM + 0.1);
        let on_pad = local.pads.iter().any(|p| p.contains(at, 0.1));
        if !far || on_pad || !(0..=last).all(|l| is_clear(local, net, l, [at, at], VIA_SIZE_MM)) {
            continue;
        }
        let via = Via {
            net,
            at,
            size: VIA_SIZE_MM,
            drill: VIA_DRILL_MM,
            layers: (0, last),
        };
        let track = Track {
            net,
            layer,
            from: pad.at,
            to: at,
            width: VIA_SIZE_MM,
            source: usize::MAX,
        };
        for l in [&mut *layout, &mut *local] {
            l.vias.push(via.clone());
            l.tracks.push(track.clone());
        }
        found += 1;
        if found == 2 {
            break;
        }
    }
    found
}

/// A way for a track between two pads, straight or around one corner near the second.
pub(super) fn route(
    local: &mut BoardLayout,
    from: &Pad,
    to: &Pad,
    layer: usize,
) -> Option<Vec<Track>> {
    let net = from.net?;
    let thin = |p: &Pad| 2.0 * p.half()[0].min(p.half()[1]);
    let width = thin(from).min(thin(to)).clamp(0.2, 1.5);
    let track = |a: Point, b: Point| Track {
        net,
        layer,
        from: a,
        to: b,
        width,
        source: usize::MAX,
    };
    if is_clear(local, net, layer, [from.at, to.at], width) {
        return Some(vec![track(from.at, to.at)]);
    }
    let mut corners: Vec<Point> = Vec::new();
    for r in [0.6, 1.0, 1.6, 2.4] {
        for k in 0..8 {
            let (s, c) = (f64::from(k) * PI / 4.0).sin_cos();
            corners.push([to.at[0] + r * c, to.at[1] + r * s]);
        }
    }
    let long = |p: &Point| distance(from.at, *p) + distance(*p, to.at);
    corners.sort_by(|a, b| long(a).total_cmp(&long(b)));
    let corner = corners.into_iter().find(|&p| {
        is_clear(local, net, layer, [p, to.at], width)
            && is_clear(local, net, layer, [from.at, p], width)
    })?;
    Some(vec![track(from.at, corner), track(corner, to.at)])
}

/// Put a capacitor of two pads as close as it fits to where the current leaves and comes back.
/// Gives its pads there, with the tracks to them.
pub(super) fn fit(
    local: &mut BoardLayout,
    pads: [&Pad; 2],
    [out, home]: [&Pad; 2],
    own: &str,
    planes: &[Fill],
) -> Option<(f64, [Pad; 2], Vec<Track>)> {
    let layer = *out.layers.first()?;
    if out.hole > 0.0 || !home.layers.contains(&layer) {
        return None; // on opposite sides there is no "next to"
    }
    let back = layer > 0;
    let pivot = [0, 1].map(|k| (pads[0].at[k] + pads[1].at[k]) / 2.0);
    let centre = [0, 1].map(|k| (out.at[k] + home.at[k]) / 2.0);
    let mut spots: Vec<(f64, Point, f64)> = Vec::new();
    for x in -20..=20 {
        for y in -20..=20 {
            let to = [
                centre[0] + f64::from(x) * 0.4,
                centre[1] + f64::from(y) * 0.4,
            ];
            for turn in [0.0, 90.0, 180.0, 270.0] {
                let [a, b] = pads.map(|p| p.moved(pivot, to, turn).at);
                spots.push((distance(a, out.at) + distance(b, home.at), to, turn));
            }
        }
    }
    spots.sort_by(|a, b| a.0.total_cmp(&b.0));
    let others: Vec<[Point; 4]> = local
        .footprints
        .iter()
        .filter(|f| f.back == back && f.reference != own)
        .map(|f| f.corners)
        .collect();
    for (cost, to, turn) in spots {
        let placed = pads.map(|p| p.moved(pivot, to, turn));
        let corners: Vec<Point> = placed.iter().flat_map(Pad::rim).collect();
        let hits = |c: &[Point; 4]| {
            corners.iter().any(|p| is_inside(c, *p)) || c.iter().any(|p| distance(*p, to) < 0.5)
        };
        if others.iter().any(hits) {
            continue;
        }
        let clear = |local: &mut BoardLayout| {
            placed.iter().all(|p| {
                let Some(net) = p.net else { return false };
                // Its middle line, as a track as wide as its shorter side.
                let rim = p.rim();
                let long = usize::from(p.half()[1] > p.half()[0]);
                let ends = if long == 0 {
                    [rim[1], rim[2]]
                } else {
                    [rim[3], rim[4]]
                };
                let thin = p.half()[0].min(p.half()[1]);
                let whole = distance(ends[0], ends[1]).max(1e-6);
                let cut = |a: Point, b: Point| {
                    [0, 1].map(|k| a[k] + (b[k] - a[k]) * (thin / whole).min(0.5))
                };
                let line = [cut(ends[0], ends[1]), cut(ends[1], ends[0])];
                is_clear(local, net, layer, line, 2.0 * thin)
            })
        };
        if !clear(local) {
            continue;
        }
        let mut tracks = Vec::new();
        for (p, q) in [(&placed[0], out), (&placed[1], home)] {
            tracks.extend(route(local, p, q, layer).into_iter().flatten());
        }
        let is_led = |p: &Pad| tracks.iter().any(|t| Some(t.net) == p.net);
        // Ground can also be reached through a plane.
        let through = |p: &Pad| {
            let under = |f: &&Fill| Some(f.net) == p.net && f.layer != layer;
            planes
                .iter()
                .filter(under)
                .any(|f| is_inside(&f.outline, p.at))
                && add_vias(&mut local.clone(), &mut local.clone(), p) > 0
        };
        if is_led(&placed[0]) && (is_led(&placed[1]) || through(&placed[1])) {
            return Some((cost, placed, tracks));
        }
    }
    None
}
