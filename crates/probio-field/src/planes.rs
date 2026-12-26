//! Planes of a board as cavities: what is between two sheets of copper, over frequency.
//!
//! Current runs on the two faces of a cavity in opposite directions, and only the voltage between
//! them counts. Where a sheet ends, the cavities above and below it become one, so holes and splits
//! couple them without a special case. The copper is laid on a grid of equal cells.
//!
//! The equations are `(A / s + s·C)·V = I`, with `A` in 1/nH and `C` in nF, both real. They are
//! factored once, at one real `s`. A few solutions span what the ports can see, and the modes of
//! that small system give the impedance at every frequency (a Krylov subspace, as in PRIMA).

use std::f64::consts::PI;

use crate::modes::{dot, modes_of, project, subspace, Form};
use crate::network::Network;
use crate::ports::Matrix;
use crate::raster::{Conductors, Grid};
use crate::waves::Laminate;
use crate::{Complex64, Point, COPPER_OHM_MM};

/// Permeability of empty space in nH/mm, and its permittivity in nF/mm.
const MU0: f64 = 0.4 * PI;
const EPS0: f64 = 8.854_187_8e-6;
/// A cell counts as copper from this share on.
const FULL: f64 = 0.35;
/// How far out a point that takes current sees the grid, in cells (Peaceman's radius).
const POINT_CELLS: f64 = 0.198;
/// What a pad has to the nearest sheet. Without any, its voltage at high frequencies has no bound.
const PAD_NF: f64 = 1e-4;
/// How far from a tap its sheets may begin.
const NEARBY_MM: f64 = 1.0;
/// A plated hole that joins sheets of one net, or comes from outside to one of them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Barrel {
    pub net: u32,
    pub at: Point,
    pub radius: f64,
    pub layers: (usize, usize),
}

/// Where current enters: between a sheet of a net and one of the net that all voltages of the port
/// are counted from. Of each, the first one seen from the top of the board or from its bottom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tap {
    pub net: u32,
    pub against: u32,
    pub at: Point,
    pub from_top: bool,
    /// Of the hole that it goes in by.
    pub radius: f64,
    /// What lies before the sheets, in nH.
    pub nh: f64,
}

/// A part on the planes: where it goes into one net, and where into the other. The second may be
/// left out, then the port ends at the sheet that voltages are counted from.
pub type Port = [Vec<Tap>; 2];

/// A sheet in a cell: its layer, its net, how much of the cell it fills, and its unknown. The first
/// sheet of a cell has none, all others are counted from it.
#[derive(Debug, Clone, Copy)]
struct Sheet {
    layer: usize,
    net: u32,
    fill: f64,
    node: Option<usize>,
}

/// The way from a side of a port to its sheets: what it is joined to, and 1/nH.
type Leg = ([(Option<usize>, f64); 2], f64);

/// The copper of some planes and what goes in and out of it.
#[derive(Debug)]
pub struct Cavities {
    at: Vec<Point>,
    heights: Vec<f64>,
    stiff: Vec<Form>,
    stitched: Form,
    charge: Form,
    inputs: Vec<Vec<f64>>,
    thickness: f64,
    laminate: Laminate,
}

/// Planes with their ports, ready for any frequency.
#[derive(Debug, Clone)]
pub struct Planes {
    /// For each mode: how it couples to each port, and its part in `1/s` for each cavity height.
    modes: Vec<Mode>,
    heights: Vec<f64>,
    thickness: f64,
    laminate: Laminate,
}

#[derive(Debug, Clone)]
struct Mode {
    ports: Vec<f64>,
    stiffness: Vec<f64>,
}

impl Cavities {
    /// `metal` has the sheets and nothing else. A port that has no sheets around it to go to is left
    /// out, and comes back as false.
    #[must_use]
    pub fn new(
        metal: &Conductors,
        barrels: &[Barrel],
        ports: &[Port],
        laminate: Laminate,
    ) -> Option<(Self, Vec<bool>)> {
        let grid = metal.grid;
        let cell_of = |p: Point| -> Option<usize> {
            let at = [0, 1].map(|k| ((p[k] - grid.origin[k]) / grid.pitch).floor());
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let inside = at[0] >= 0.0
                && at[1] >= 0.0
                && (at[0] as usize) < grid.nx
                && (at[1] as usize) < grid.ny;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            inside.then(|| at[1] as usize * grid.nx + at[0] as usize)
        };
        let mut sheet_of = vec![None; metal.nodes.len()];
        let mut cells: Vec<Vec<Sheet>> = vec![Vec::new(); grid.nx * grid.ny];
        for (i, n) in metal
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.fill >= FULL)
        {
            let cell = n.y as usize * grid.nx + n.x as usize;
            let layer = n.layer as usize;
            let new = Sheet {
                layer,
                net: n.net,
                fill: n.fill.min(1.0),
                node: None,
            };
            // Nodes come layer by layer. Of two nets in a cell the larger one stays.
            match cells[cell].last_mut().filter(|s| s.layer == layer) {
                Some(old) if old.fill >= new.fill => continue,
                Some(old) => *old = new,
                None => cells[cell].push(new),
            }
            sheet_of[i] = Some(cell);
        }
        let mut at = Vec::new();
        for (c, cell) in cells.iter_mut().enumerate() {
            for s in cell.iter_mut().skip(1) {
                s.node = Some(at.len());
                at.push(grid.middle(c % grid.nx, c / grid.nx));
            }
        }
        if at.is_empty() {
            return None;
        }
        let depth = |layer: usize| metal.layers[layer].depth;
        let apart = |a: usize, b: usize| {
            let copper = (metal.layers[a].thickness + metal.layers[b].thickness) / 2.0;
            (depth(b) - depth(a) - copper).max(0.01)
        };
        let mut heights: Vec<f64> = Vec::new();
        let mut stiff: Vec<Form> = Vec::new();
        let mut height_of = |d: f64| {
            heights
                .iter()
                .position(|h| (h - d).abs() < 1e-6)
                .unwrap_or_else(|| {
                    heights.push(d);
                    stiff.push(Form::new(at.len()));
                    heights.len() - 1
                })
        };
        // From each cell to the next one along a row and along a column.
        let mut faces: std::collections::BTreeMap<(usize, usize), Vec<(usize, f64)>> =
            std::collections::BTreeMap::new();
        for l in &metal.links {
            let (from, to) = (l.from as usize, l.to as usize);
            let (Some(a), Some(b)) = (sheet_of[from], sheet_of[to]) else {
                continue;
            };
            let (layer, net) = (metal.nodes[from].layer as usize, metal.nodes[from].net);
            let is_kept = |c: usize| cells[c].iter().any(|s| s.layer == layer && s.net == net);
            if is_kept(a) && is_kept(b) {
                faces.entry((a, b)).or_default().push((layer, l.share));
            }
        }
        let node = |cell: usize, layer: usize| -> Option<usize> {
            cells[cell].iter().find(|s| s.layer == layer)?.node
        };
        let mut between = Vec::new();
        for (&(a, b), on) in &faces {
            for w in on.windows(2) {
                let (upper, lower) = (w[0].0, w[1].0);
                let k = height_of(apart(upper, lower));
                let weight = w[0].1.min(w[1].1) / (MU0 * apart(upper, lower));
                let terms = [
                    (node(a, upper), 1.0),
                    (node(a, lower), -1.0),
                    (node(b, upper), -1.0),
                    (node(b, lower), 1.0),
                ];
                between.push((k, terms, weight));
            }
        }
        for (k, terms, weight) in &between {
            stiff[*k].add(terms, *weight);
        }
        let mut charge = Form::new(at.len());
        let area = grid.pitch * grid.pitch;
        for cell in &cells {
            for w in cell.windows(2) {
                let c = EPS0 * laminate.permittivity * area * w[0].fill.min(w[1].fill)
                    / apart(w[0].layer, w[1].layer);
                charge.add(&[(w[0].node, 1.0), (w[1].node, -1.0)], c);
            }
        }
        // Holes that hold sheets of one net together.
        let mut stitched = Form::new(at.len());
        let around = |radius: f64, mm: f64| {
            let far = (POINT_CELLS * grid.pitch / radius.max(1e-3)).max(1.05);
            MU0 / (2.0 * PI) * mm * far.ln()
        };
        for b in barrels {
            let Some(cell) = cell_of(b.at) else { continue };
            let joined: Vec<&Sheet> = cells[cell]
                .iter()
                .filter(|s| s.net == b.net && (b.layers.0..=b.layers.1).contains(&s.layer))
                .collect();
            for w in joined.windows(2) {
                let nh = around(b.radius, apart(w[0].layer, w[1].layer)).max(1e-3);
                stitched.add(&[(w[0].node, 1.0), (w[1].node, -1.0)], 1.0 / nh);
            }
        }

        // Each side of a port is a node of its own, joined to the sheets by what lies before them.
        let mut is_port = Vec::with_capacity(ports.len());
        let mut inputs: Vec<Vec<(usize, f64)>> = Vec::new();
        for port in ports {
            let mut found: [Vec<Leg>; 2] = [Vec::new(), Vec::new()];
            for (side, taps) in found.iter_mut().zip(port) {
                for t in taps {
                    let Some((outer, own)) =
                        cell_of(t.at).and_then(|c| nearby(&cells, &grid, c, t))
                    else {
                        continue;
                    };
                    let mm = (depth(own.layer) - depth(outer.layer)).abs();
                    let nh = (t.nh + around(t.radius, mm)).max(1e-3);
                    side.push(([(own.node, -1.0), (outer.node, 1.0)], 1.0 / nh));
                }
            }
            let is_whole = !found[0].is_empty() && found[1].is_empty() == port[1].is_empty();
            is_port.push(is_whole);
            if !is_whole {
                continue;
            }
            let mut input = Vec::new();
            for ((side, sign), taps) in found.iter().zip([1.0, -1.0]).zip(port) {
                let (Some(first), false) = (taps.first(), side.is_empty()) else {
                    continue;
                };
                let node = at.len();
                at.push(first.at);
                for form in stiff.iter_mut().chain([&mut stitched, &mut charge]) {
                    form.diagonal.push(0.0);
                }
                for (sheets, weight) in side {
                    let terms = if sheets[0].0 == sheets[1].0 {
                        [(Some(node), 1.0), (None, 0.0), (None, 0.0)]
                    } else {
                        [(Some(node), 1.0), sheets[0], sheets[1]]
                    };
                    stitched.add(&terms, *weight);
                }
                charge.add(&[(Some(node), 1.0)], PAD_NF);
                input.push((node, sign));
            }
            inputs.push(input);
        }
        let inputs: Vec<Vec<f64>> = inputs
            .iter()
            .map(|on| {
                let mut input = vec![0.0; at.len()];
                for &(n, sign) in on {
                    input[n] = sign;
                }
                input
            })
            .collect();

        let thickness = metal.layers.iter().map(|l| l.thickness).sum::<f64>()
            / metal.layers.len().max(1) as f64;
        Some((
            Self {
                at,
                heights,
                stiff,
                stitched,
                charge,
                inputs,
                thickness,
                laminate,
            },
            is_port,
        ))
    }

    /// The equations at a real frequency in 1/ns, factored.
    fn at_shift(&self, shift: f64) -> Network {
        let mut whole = Form::new(self.at.len());
        for (form, by) in self
            .stiff
            .iter()
            .chain([&self.stitched])
            .map(|f| (f, 1.0))
            .chain([(&self.charge, shift * shift)])
        {
            for (sum, d) in whole.diagonal.iter_mut().zip(&form.diagonal) {
                *sum += by * d;
            }
            whole
                .pairs
                .extend(form.pairs.iter().map(|&(a, b, v)| (a, b, by * v)));
        }
        Network::grounded(&self.at, &whole.diagonal, &whole.pairs)
    }

    /// Ready for any frequency up to one in GHz.
    #[must_use]
    pub fn planes(&self, up_to_ghz: f64) -> Option<Planes> {
        let network = self.at_shift(2.0 * PI * up_to_ghz);
        let basis = subspace(&network, &self.charge, &self.inputs);
        let small = |form: &Form| project(form, &basis);
        let (capacity, stitches) = (small(&self.charge), small(&self.stitched));
        let stiffness: Vec<Vec<f64>> = self.stiff.iter().map(small).collect();
        let n = basis.len();
        let mut total = stitches.clone();
        for part in &stiffness {
            for (t, v) in total.iter_mut().zip(part) {
                *t += v;
            }
        }
        let vectors = modes_of(&total, &capacity, n)?;
        let seen: Vec<Vec<f64>> = self
            .inputs
            .iter()
            .map(|input| basis.iter().map(|b| dot(b, input)).collect())
            .collect();
        let modes = vectors
            .iter()
            .map(|v| {
                let form = |m: &[f64]| -> f64 {
                    (0..n).map(|i| v[i] * dot(&m[i * n..(i + 1) * n], v)).sum()
                };
                Mode {
                    ports: seen.iter().map(|p| dot(p, v)).collect(),
                    // Holes lose nothing, and come last.
                    stiffness: stiffness
                        .iter()
                        .chain([&stitches])
                        .map(|m| form(m))
                        .collect(),
                }
            })
            .collect();
        Some(Planes {
            modes,
            heights: self.heights.clone(),
            thickness: self.thickness,
            laminate: self.laminate,
        })
    }
}

impl Planes {
    /// The impedance matrix of the ports at a frequency in 1/ns.
    #[must_use]
    pub fn impedance(&self, s: Complex64) -> Matrix {
        let root = (s * MU0 / COPPER_OHM_MM).sqrt();
        let steady = COPPER_OHM_MM / self.thickness;
        let deep = root * COPPER_OHM_MM;
        let face = (deep * deep + steady * steady).sqrt();
        // How much weaker loss makes the current in cavities of each height.
        let less: Vec<Complex64> = self
            .heights
            .iter()
            .map(|h| (face * 2.0 / (s * MU0 * *h) + 1.0).inv())
            .chain([Complex64::new(1.0, 0.0)])
            .collect();
        let charge = s * self.laminate.at(s) / self.laminate.permittivity;
        let n = self.modes.first().map_or(0, |m| m.ports.len());
        let mut out = Matrix::zero(n);
        for m in &self.modes {
            let springs: Complex64 = m.stiffness.iter().zip(&less).map(|(k, l)| l * *k).sum();
            let z = (springs / s + charge).inv();
            for i in 0..n {
                for j in 0..n {
                    out[(i, j)] += z * (m.ports[i] * m.ports[j]);
                }
            }
        }
        out
    }

    /// Frequencies in GHz at which the planes resonate on their own, up to one.
    #[must_use]
    pub fn resonances(&self, up_to_ghz: f64) -> Vec<f64> {
        let mut out: Vec<f64> = self
            .modes
            .iter()
            .map(|m| m.stiffness.iter().sum::<f64>().max(0.0).sqrt() / (2.0 * PI))
            .filter(|f| *f > 1e-3 && *f <= up_to_ghz)
            .collect();
        out.sort_by(f64::total_cmp);
        out
    }
}

/// The sheet that voltages are counted from and that of a tap, in the nearest cell with both.
fn nearby(cells: &[Vec<Sheet>], grid: &Grid, cell: usize, tap: &Tap) -> Option<(Sheet, Sheet)> {
    let (x, y) = (cell % grid.nx, cell / grid.nx);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let far = (NEARBY_MM / grid.pitch).ceil().max(1.0) as usize;
    let mut best: Option<(usize, Sheet, Sheet)> = None;
    for row in y.saturating_sub(far)..=(y + far).min(grid.ny - 1) {
        for column in x.saturating_sub(far)..=(x + far).min(grid.nx - 1) {
            let away = row.abs_diff(y).pow(2) + column.abs_diff(x).pow(2);
            let on = &cells[row * grid.nx + column];
            if on.len() < 2 || best.as_ref().is_some_and(|b| b.0 <= away) {
                continue;
            }
            let first = |net: u32| {
                if tap.from_top {
                    on.iter().find(|s| s.net == net)
                } else {
                    on.iter().rev().find(|s| s.net == net)
                }
            };
            let pair = first(tap.against).zip(first(tap.net));
            if let Some((outer, own)) = pair {
                best = Some((away, *outer, *own));
            }
        }
    }
    best.map(|b| (b.1, b.2))
}
