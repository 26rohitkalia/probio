//! The way of a supply through planes: from a chip to its capacitors, over all frequencies.
//!
//! What lies between the planes is solved as cavities. From there up to a pad there are vias and
//! short tracks, which are taken by formula.

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use probio_field::planes::{Barrel, Cavities, Planes, Port, Tap};
use probio_field::ports::Matrix;
use probio_field::raster::{Conductors, Grid, Layer, Outline, Shape};
use probio_field::waves::Laminate;
use probio_field::{Complex64, COPPER_OHM_MM};
use probio_kicad::layout::{distance, is_inside, BoardLayout, Pad, Point};

use super::planes::extent;
use super::wiring::{EDGE_HZ, USUAL_PERMITTIVITY};
use super::PLATING_MM;

/// Cells of a layer, and the finest they get.
const CELLS: usize = 12_000;
const FINEST_MM: f64 = 0.2;
/// Copper around the supply that still counts.
const AROUND_MM: f64 = 5.0;
/// Track from a pad to a via, at most.
const LONGEST_MM: f64 = 8.0;
/// Places at which one side of a part goes into the planes. More of them are put together.
const MOST_TAPS: usize = 8;
/// Above this a board's planes have more resonances than anyone can use.
pub(super) const PLANES_TO_HZ: f64 = 1e9;
const USUAL_LOSS: f64 = 0.02;

/// A chip and its capacitors on the planes between them. The chip comes first.
pub(super) struct PlaneWays {
    planes: Planes,
    parts: usize,
}

impl std::fmt::Debug for PlaneWays {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PlaneWays({} parts)", self.parts)
    }
}

/// Of a round wire that comes up `high` mm from a plane, in nH.
fn riser_nh(high: f64, radius: f64) -> f64 {
    0.2 * high * ((4.0 * high / radius).ln() - 1.0).max(0.3)
}

/// Of a track over a plane, in nH/mm (Wheeler, for wide and narrow ones).
fn track_nh(width: f64, high: f64) -> f64 {
    let u = width / high.max(0.02);
    let ohm = if u <= 1.0 {
        60.0 * (8.0 / u + 0.25 * u).ln()
    } else {
        120.0 * PI / (u + 1.393 + 0.667 * (u + 1.444).ln())
    };
    ohm / 299.792_458
}

/// Vias that a pad is joined to by tracks on its own layer: which, how far, and how wide the way is.
fn vias_of(layout: &BoardLayout, pad: &Pad, net: usize, layer: usize) -> Vec<(usize, f64, f64)> {
    let reach = LONGEST_MM + pad.reach();
    let near = |p: Point| distance(p, pad.at) < reach;
    let vias: Vec<usize> = (0..layout.vias.len())
        .filter(|&v| {
            let via = &layout.vias[v];
            via.net == net && near(via.at) && (via.layers.0..=via.layers.1).contains(&layer)
        })
        .collect();
    let tracks: Vec<usize> = (0..layout.tracks.len())
        .filter(|&t| {
            let t = &layout.tracks[t];
            t.net == net && t.layer == layer && (near(t.from) || near(t.to))
        })
        .collect();
    let mut out: Vec<(usize, f64, f64)> = vias
        .iter()
        .filter(|&&v| pad.contains(layout.vias[v].at, layout.vias[v].size / 2.0))
        .map(|&v| (v, 0.0, f64::INFINITY))
        .collect();
    let mut used = vec![false; tracks.len()];
    // Places reached, with the length and the narrowest width up to there.
    let mut open: Vec<(Point, f64, f64)> = Vec::new();
    for (k, &t) in tracks.iter().enumerate() {
        let t = &layout.tracks[t];
        for (from, to) in [(t.from, t.to), (t.to, t.from)] {
            if !used[k] && pad.contains(from, 0.0) {
                used[k] = true;
                let outside = (distance(from, to) - pad.half()[0].min(pad.half()[1])).max(0.0);
                open.push((to, outside, t.width));
            }
        }
    }
    while let Some((at, mm, width)) = open.pop() {
        if mm > LONGEST_MM {
            continue;
        }
        for &v in &vias {
            let via = &layout.vias[v];
            if distance(via.at, at) < via.size / 2.0 && !out.iter().any(|o| o.0 == v) {
                out.push((v, mm, width));
            }
        }
        for (k, &t) in tracks.iter().enumerate() {
            let t = &layout.tracks[t];
            for (from, to) in [(t.from, t.to), (t.to, t.from)] {
                if !used[k] && distance(from, at) < t.width.max(width) / 2.0 {
                    used[k] = true;
                    open.push((to, mm + distance(from, to), width.min(t.width)));
                }
            }
        }
    }
    out
}

/// Put places close to each other together until there are few.
fn fewer(mut taps: Vec<Tap>, mut cell: f64) -> Vec<Tap> {
    loop {
        let mut groups: HashMap<(i64, i64, bool), Vec<Tap>> = HashMap::new();
        for t in &taps {
            #[allow(clippy::cast_possible_truncation)]
            let place = t.at.map(|v| (v / cell).floor() as i64);
            groups
                .entry((place[0], place[1], t.from_top))
                .or_default()
                .push(*t);
        }
        if groups.len() <= MOST_TAPS || cell > 200.0 {
            let mut keys: Vec<_> = groups.keys().copied().collect();
            keys.sort_unstable();
            return keys
                .iter()
                .map(|k| {
                    let all = &groups[k];
                    #[allow(clippy::cast_precision_loss)]
                    let n = all.len() as f64;
                    let mean = [0, 1].map(|a| all.iter().map(|t| t.at[a]).sum::<f64>() / n);
                    let nearest = all
                        .iter()
                        .min_by(|a, b| distance(a.at, mean).total_cmp(&distance(b.at, mean)));
                    let siemens: f64 = all.iter().map(|t| 1.0 / t.nh.max(1e-3)).sum();
                    // Several holes beside each other are one large one.
                    let spread = all.iter().map(|t| distance(t.at, mean)).fold(0.0, f64::max);
                    let mut tap = nearest.map_or(all[0], |t| *t);
                    tap.radius = tap.radius.max(0.6 * spread);
                    tap.nh = 1.0 / siemens;
                    tap
                })
                .collect();
        }
        taps.sort_by(|a, b| a.at[0].total_cmp(&b.at[0]));
        cell *= 1.5;
    }
}

impl PlaneWays {
    /// `sides` are the pads of each part on the supply and on its return. None if the supply has no
    /// plane, or if a part doesn't reach the planes within a short way.
    pub fn new(layout: &BoardLayout, sides: &[[&[usize]; 2]]) -> Option<Self> {
        let id = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let pad = |p: usize| &layout.pads[p];
        let nets = [0, 1].map(|k| sides.first().and_then(|s| pad(*s[k].first()?).net));
        let [rail, back] = [nets[0]?, nets[1]?];
        if layout.layers.len() < 3 || rail == back {
            return None;
        }
        let fills = |net: usize| layout.fills.iter().filter(move |f| f.net == net);
        let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        let places = sides
            .iter()
            .flat_map(|s| s.iter().flat_map(|p| p.iter()))
            .map(|&p| pad(p).at);
        for p in fills(rail)
            .flat_map(|f| f.outline.iter().copied())
            .chain(places)
        {
            for k in 0..2 {
                low[k] = low[k].min(p[k] - AROUND_MM);
                high[k] = high[k].max(p[k] + AROUND_MM);
            }
        }
        let edge = extent(layout)?;
        for k in 0..2 {
            low[k] = low[k].max(edge[0][k]);
            high[k] = high[k].min(edge[1][k]);
        }
        if fills(rail).next().is_none() || low[0] >= high[0] || low[1] >= high[1] {
            return None;
        }
        let grid = Grid::over(low, high, FINEST_MM, CELLS);
        let shapes: Vec<Shape> = [rail, back]
            .iter()
            .flat_map(|&n| fills(n))
            .map(|f| Shape {
                net: id(f.net),
                layer: f.layer,
                outline: Outline::Polygon(f.outline.clone()),
            })
            .collect();
        let layers = layout
            .layers
            .iter()
            .map(|l| Layer {
                depth: l.depth_mm,
                thickness: l.thickness_mm,
                ohm_mm: COPPER_OHM_MM,
            })
            .collect();
        let metal = Conductors::new(grid, layers, &shapes, &[]);
        let last = layout.layers.len() - 1;
        let mut barrels: Vec<Barrel> = layout
            .vias
            .iter()
            .filter(|v| v.net == rail || v.net == back)
            .map(|v| Barrel {
                net: id(v.net),
                at: v.at,
                radius: v.drill / 2.0 + PLATING_MM,
                layers: v.layers,
            })
            .collect();
        barrels.extend(layout.pads.iter().filter(|p| p.hole > 0.0).filter_map(|p| {
            let net = p.net.filter(|n| *n == rail || *n == back)?;
            Some(Barrel {
                net: id(net),
                at: p.at,
                radius: p.hole / 2.0,
                layers: (0, last),
            })
        }));
        let ports: Option<Vec<Port>> = sides
            .iter()
            .map(|s| {
                let side = |pads: &[usize], net: usize| -> Option<Vec<Tap>> {
                    let all: Vec<Tap> = pads
                        .iter()
                        .flat_map(|&p| taps_of(layout, pad(p), [net, back], &shapes))
                        .collect();
                    (!all.is_empty()).then(|| fewer(all, grid.pitch))
                };
                Some([side(s[0], rail)?, side(s[1], back)?])
            })
            .collect();
        let ports = ports?;
        let (cavities, is_port) = Cavities::new(&metal, &barrels, &ports, laminate(layout))?;
        if !is_port.iter().all(|p| *p) {
            return None;
        }
        Some(Self {
            planes: cavities.planes(PLANES_TO_HZ * 1e-9)?,
            parts: ports.len(),
        })
    }

    /// Voltage at each part for one ampere into each, with nothing in any of them.
    pub fn impedance(&self, hertz: f64) -> Matrix {
        self.planes
            .impedance(Complex64::new(0.0, TAU * hertz * 1e-9))
    }

    /// Loops from the chip through each capacitor and back, in nH and ohm at [`EDGE_HZ`].
    pub fn loops(&self) -> [Vec<Vec<f64>>; 2] {
        let z = self.impedance(EDGE_HZ);
        let w = TAU * EDGE_HZ * 1e-9;
        let n = self.parts - 1;
        let all = Matrix::of(n, |a, b| {
            z[(a + 1, b + 1)] + z[(0, 0)] - z[(a + 1, 0)] - z[(0, b + 1)]
        });
        let of = |f: &dyn Fn(Complex64) -> f64| -> Vec<Vec<f64>> {
            (0..n)
                .map(|a| (0..n).map(|b| f(all[(a, b)])).collect())
                .collect()
        };
        [of(&|z| z.im / w), of(&|z| z.re.max(0.0))]
    }

    /// Between the planes, with nothing on them.
    pub fn picofarads(&self) -> f64 {
        const HERTZ: f64 = 1e5;
        -1e12 / (TAU * HERTZ * self.impedance(HERTZ)[(0, 0)].im)
    }

    /// First frequency from one on at which the planes resonate by themselves.
    pub fn resonance_from(&self, hertz: f64) -> Option<f64> {
        let all = self.planes.resonances(PLANES_TO_HZ * 1e-9);
        all.iter().map(|ghz| ghz * 1e9).find(|f| *f >= hertz)
    }
}

/// Mean of what is between the layers.
fn laminate(layout: &BoardLayout) -> Laminate {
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

/// The places where a pad goes into the planes of its net.
fn taps_of(layout: &BoardLayout, pad: &Pad, [net, back]: [usize; 2], sheets: &[Shape]) -> Vec<Tap> {
    let [id, against] = [net, back].map(|n| u32::try_from(n).unwrap_or(u32::MAX));
    let Some(&layer) = pad.layers.first() else {
        return Vec::new();
    };
    let from_top = layer == 0;
    let covers = |s: &Shape, p: Point| matches!(&s.outline, Outline::Polygon(o) if is_inside(o, p));
    if pad.hole > 0.0 {
        let tap = Tap {
            net: id,
            against,
            at: pad.at,
            from_top: true,
            radius: pad.hole / 2.0,
            nh: riser_nh(0.2, pad.hole / 2.0),
        };
        return vec![tap];
    }
    // A zone on its own layer, that may stop just short of it and reach it by spokes.
    let half = pad.half();
    let around = (0..8).map(|k| {
        let (s, c) = (f64::from(k) * PI / 4.0).sin_cos();
        let r = pad.reach() + 0.7;
        [pad.at[0] + r * c, pad.at[1] + r * s]
    });
    let touching: Vec<Point> = std::iter::once(pad.at)
        .chain(around)
        .filter(|p| {
            sheets
                .iter()
                .any(|s| s.net == id && s.layer == layer && covers(s, *p))
        })
        .collect();
    if let Some(at) = touching.first() {
        let tap = Tap {
            net: id,
            against,
            at: *at,
            from_top,
            radius: (half[0] + half[1]) / 2.0,
            nh: 0.02,
        };
        return vec![tap];
    }
    // Down to the first sheet of either net.
    let depth = |l: usize| layout.layers[l].depth_mm;
    let high = |at: Point| {
        sheets
            .iter()
            .filter(|s| covers(s, at))
            .map(|s| (depth(s.layer) - depth(layer)).abs())
            .fold(f64::INFINITY, f64::min)
    };
    vias_of(layout, pad, net, layer)
        .into_iter()
        .filter_map(|(v, mm, width)| {
            let via = &layout.vias[v];
            // An antipad is not covered, but its rim is.
            let rim = via.size / 2.0 + 0.6;
            let high = high(via.at)
                .min(high([via.at[0] + rim, via.at[1]]))
                .min(high([via.at[0] - rim, via.at[1]]));
            if !high.is_finite() {
                return None;
            }
            let radius = via.drill / 2.0 + PLATING_MM;
            let track = if mm > 0.0 {
                mm * track_nh(width, high)
            } else {
                0.0
            };
            let tap = Tap {
                net: id,
                against,
                at: via.at,
                from_top,
                radius,
                nh: riser_nh(high.max(0.05), radius) + track,
            };
            Some(tap)
        })
        .collect()
}
