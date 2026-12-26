//! Vias on the way of a signal, with the openings, planes and ground vias that a board has there.

use std::sync::Arc;

use probio_field::vias::{ring_of, Sheet, Via, ViaShape};
use probio_field::waves::Laminate;
use probio_kicad::layout::{distance, is_inside, BoardLayout, Point};

use super::impedance::Slicer;
use super::route::Route;
use super::wiring::USUAL_PERMITTIVITY;
use super::PLATING_MM;

/// Up to here waves in vias are solved.
const UP_TO_GHZ: f64 = 30.0;
/// Openings and ground vias further away than this count as none.
const REACH_MM: f64 = 5.0;
const USUAL_LOSS: f64 = 0.02;
/// What a drill leaves of a stub.
const LEFT_BY_DRILL_MM: f64 = 0.2;
/// A shorter stub than this can't be drilled.
pub(super) const SHORTEST_STUB_MM: f64 = 0.3;

/// Where a way goes through the board: how far from its start, by which via, and from which layer to
/// which.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Crossing {
    pub mm: f64,
    pub via: usize,
    pub layers: [usize; 2],
}

/// Every change of layer on a way.
pub(super) fn crossings(layout: &BoardLayout, way: &Route) -> Vec<Crossing> {
    let nearest = |at: Point| -> Option<usize> {
        let far = |v: &usize| distance(layout.vias[*v].at, at);
        way.vias
            .iter()
            .copied()
            .min_by(|a, b| far(a).total_cmp(&far(b)))
            .filter(|v| far(v) < layout.vias[*v].size)
    };
    // A pad on one side may be joined to a track on another by a via in it.
    let pad_layer = |end: usize| {
        let pad = &layout.pads[way.ends[end]];
        (pad.layers.len() == 1).then(|| pad.layers[0])
    };
    let mut out = Vec::new();
    let mut add = |mm: f64, at: Point, from: usize, to: usize| {
        if let (Some(via), true) = (nearest(at), from != to) {
            let layers = [from, to];
            out.push(Crossing { mm, via, layers });
        }
    };
    let (Some(first), Some(last)) = (way.steps.first(), way.steps.last()) else {
        return out;
    };
    add(
        0.0,
        first.from,
        pad_layer(0).unwrap_or(first.layer),
        first.layer,
    );
    let mut mm = 0.0;
    for w in way.steps.windows(2) {
        mm += w[0].mm();
        add(mm, w[0].to, w[0].layer, w[1].layer);
    }
    mm += last.mm();
    add(mm, last.to, last.layer, pad_layer(1).unwrap_or(last.layer));
    out
}

/// Longest part of a via that leads nowhere, and whether it is below what is used.
pub(super) fn stub_of(layout: &BoardLayout, c: &Crossing) -> (f64, bool) {
    let via = &layout.vias[c.via];
    let depth = |l: usize| layout.layers[l].depth_mm;
    let above = depth(c.layers[0].min(c.layers[1])) - depth(via.layers.0);
    let below = depth(via.layers.1) - depth(c.layers[0].max(c.layers[1]));
    (above.max(below), below >= above)
}

fn from_edge(outline: &[Point], at: Point) -> f64 {
    let mut least = f64::INFINITY;
    let Some(&last) = outline.last() else {
        return least;
    };
    let mut a = last;
    for &b in outline {
        let d = [b[0] - a[0], b[1] - a[1]];
        let long = d[0] * d[0] + d[1] * d[1];
        let k = (((at[0] - a[0]) * d[0] + (at[1] - a[1]) * d[1]) / long.max(1e-12)).clamp(0.0, 1.0);
        least = least.min(distance(at, [a[0] + k * d[0], a[1] + k * d[1]]));
        a = b;
    }
    least
}

/// To the nearest twentieth of a millimetre, so that vias that are alike are solved once.
fn about(mm: f64) -> f64 {
    (mm * 20.0).round() / 20.0
}

/// Give planes the opening of the first of them.
fn alike<'a>(sheets: impl Iterator<Item = &'a mut Sheet>) {
    let mut first = None;
    for opening in sheets.filter_map(|s| s.opening.as_mut()) {
        *opening = *first.get_or_insert(*opening);
    }
}

/// From where to where the copper of a via goes, in mm from the top of the board.
pub(super) fn barrel_of(layout: &BoardLayout, c: &Crossing, is_drilled: bool) -> [f64; 2] {
    let via = &layout.vias[c.via];
    let depth = |l: usize| layout.layers[l].depth_mm;
    let half = |l: usize| layout.layers[l].thickness_mm / 2.0;
    let mut barrel = [
        depth(via.layers.0) - half(via.layers.0),
        depth(via.layers.1) + half(via.layers.1),
    ];
    if is_drilled {
        let (mm, is_below) = stub_of(layout, c);
        let left = LEFT_BY_DRILL_MM.min(mm);
        let used = [c.layers[0].min(c.layers[1]), c.layers[0].max(c.layers[1])];
        if is_below {
            barrel[1] = depth(used[1]) + half(used[1]) + left;
        } else {
            barrel[0] = depth(used[0]) - half(used[0]) - left;
        }
    }
    barrel
}

/// A via as the field solver wants it. `partner` is the via of the other half of a pair. `is_drilled`
/// leaves out what a drill from the far side can take away. None without planes around it.
pub(super) fn shape_of(
    layout: &BoardLayout,
    c: &Crossing,
    partner: Option<usize>,
    is_drilled: bool,
) -> Option<ViaShape> {
    let via = &layout.vias[c.via];
    let radius = via.drill / 2.0 + PLATING_MM;
    let mut nets: Vec<usize> = Vec::new();
    let opening = |layer: usize, nets: &mut Vec<usize>| -> Option<f64> {
        let near: Vec<_> = layout
            .fills
            .iter()
            .filter(|f| f.layer == layer && f.net != via.net)
            .map(|f| (f, from_edge(&f.outline, via.at)))
            .filter(|f| f.1 < REACH_MM / 2.0)
            .collect();
        let least = near.iter().map(|f| f.1).fold(f64::INFINITY, f64::min);
        // It has to go around the via, or most of the way.
        let around = (0..16)
            .filter(|&k| {
                let (sin, cos) = (f64::from(k) * std::f64::consts::PI / 8.0).sin_cos();
                let r = least + 0.3;
                let at = [via.at[0] + r * cos, via.at[1] + r * sin];
                near.iter().any(|f| is_inside(&f.0.outline, at))
            })
            .count();
        if around < 8 {
            return None;
        }
        nets.extend(near.iter().map(|f| f.0.net));
        Some(about(least).max(about(radius) + 0.05))
    };
    let depth = |l: usize| layout.layers[l].depth_mm;
    let barrel = barrel_of(layout, c, is_drilled);
    let mut sheets: Vec<Sheet> = (0..layout.layers.len())
        .map(|l| {
            let has_pad = (via.layers.0..=via.layers.1).contains(&l)
                && depth(l) > barrel[0] - 1e-6
                && depth(l) < barrel[1] + 1e-6;
            Sheet {
                depth: depth(l),
                thickness: layout.layers[l].thickness_mm,
                opening: opening(l, &mut nets),
                pad: has_pad.then_some(via.size / 2.0),
            }
        })
        .collect();
    // Behind the first plane past its end a via has no field. Taken alike, more vias are the same.
    alike(sheets.iter_mut().filter(|s| s.depth > barrel[1]));
    alike(sheets.iter_mut().rev().filter(|s| s.depth < barrel[0]));
    // Vias and plated holes of the planes bring the current back.
    let mut away: Vec<(f64, f64)> = layout
        .vias
        .iter()
        .filter(|v| nets.contains(&v.net))
        .map(|v| (distance(v.at, via.at), v.drill / 2.0))
        .chain(
            layout
                .pads
                .iter()
                .filter(|p| p.hole > 0.0 && p.net.is_some_and(|n| nets.contains(&n)))
                .map(|p| (distance(p.at, via.at), p.hole / 2.0)),
        )
        .filter(|v| v.0 < REACH_MM)
        .collect();
    away.sort_by(|a, b| a.0.total_cmp(&b.0));
    let nearest = away.first().copied();
    away.retain(|v| nearest.is_some_and(|n| v.0 < 1.5 * n.0));
    #[allow(clippy::cast_precision_loss)]
    let mean = away.iter().map(|v| v.0).sum::<f64>() / away.len().max(1) as f64;
    let grounds = nearest.map_or(REACH_MM, |n| ring_of(away.len(), mean, n.1).min(REACH_MM));
    // Halfway to the other half of a pair the voltage is nothing, which is worth a wall as far away
    // as the other via.
    let ring = partner.map_or(grounds, |p| {
        grounds.min(distance(layout.vias[p].at, via.at))
    });
    let index = |l: usize| (l < sheets.len()).then_some(l);
    Some(ViaShape {
        radius,
        barrel,
        // Only its logarithm counts, so steps of 10 % are fine enough.
        ring: 1.1_f64.powf((ring.max(0.05).ln() / 1.1_f64.ln()).round()),
        ports: vec![index(c.layers[0])?, index(c.layers[1])?],
        laminate: laminate(layout),
        sheets,
    })
    .filter(|s| s.sheets.iter().any(|s| s.opening.is_some()))
}

/// Mean of what is between the layers.
pub(super) fn laminate(layout: &BoardLayout) -> Laminate {
    let all: Vec<(f64, f64, f64)> = layout
        .layers
        .windows(2)
        .map(|w| {
            let mm = w[1].depth_mm - w[0].depth_mm;
            w[0].below
                .map_or((mm, USUAL_PERMITTIVITY, USUAL_LOSS), |d| {
                    (mm, d.permittivity, d.loss_tangent)
                })
        })
        .collect();
    let mm: f64 = all.iter().map(|a| a.0).sum::<f64>().max(1e-9);
    Laminate {
        permittivity: all.iter().map(|a| a.0 * a.1).sum::<f64>() / mm,
        loss_tangent: all.iter().map(|a| a.0 * a.2).sum::<f64>() / mm,
        known_at_ghz: 1.0,
    }
}

impl Slicer<'_> {
    /// A via, solved once for all that are like it.
    pub(super) fn via(&self, shape: &ViaShape) -> Option<Arc<Via>> {
        if let [first, last] = shape.ports[..] {
            if first > last {
                let ports = vec![last, first];
                let same = self.via(&ViaShape {
                    ports,
                    ..shape.clone()
                })?;
                return Some(Arc::new(same.turned()));
            }
        }
        #[allow(clippy::cast_possible_truncation)]
        let um = |mm: f64| (mm * 1e3).round() as i64;
        let mut key = vec![um(shape.radius), um(shape.ring)];
        key.extend(shape.barrel.map(um));
        key.extend(shape.ports.iter().filter_map(|&p| i64::try_from(p).ok()));
        for s in &shape.sheets {
            key.extend([s.opening, s.pad].map(|r| r.map_or(-1, um)));
        }
        let mut known = self.vias.borrow_mut();
        known
            .entry(key)
            .or_insert_with(|| Via::new(shape, UP_TO_GHZ).map(Arc::new))
            .clone()
    }
}

/// First frequency at which almost nothing goes through, up to [`UP_TO_GHZ`]. `through` is the share that does.
pub(super) fn notch_ghz(through: impl Fn(f64) -> Option<f64>) -> Option<f64> {
    let all: Vec<f64> = (1..=60)
        .map(|k| through(f64::from(k) * UP_TO_GHZ / 60.0))
        .collect::<Option<_>>()?;
    #[allow(clippy::cast_precision_loss)]
    all.windows(3)
        .position(|w| w[1] < 0.5 && w[1] < w[0] && w[1] <= w[2])
        .map(|k| (k + 2) as f64 * UP_TO_GHZ / 60.0)
}
