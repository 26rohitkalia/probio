//! Resistance and inductance of copper of any shape on any number of layers.
//!
//! Partial element equivalent circuits: every piece of copper is a resistance and an inductance,
//! coupled to every other piece. Currents that no wire leads, such as those a changing field drives
//! in a plane nearby, come out by themselves. The couplings are a convolution on a uniform grid
//! (Torchio et al., “FFT-PEEC”, 2022).
//!
//! Each layer is two sheets, one near each face. At high frequency current keeps to the faces, and
//! to the one that looks at its way back; at low frequency both carry the same.

use std::f64::consts::{PI, TAU};

use crate::convolution::Convolution;
use crate::kernel::{between_lines, mean_inverse, mean_inverse_of_two};
use crate::network::Network;
use crate::raster::{Conductors, Link, FINE};
use crate::{Complex64, NH_PER_MM};

const ZERO: Complex64 = Complex64::new(0.0, 0.0);
/// Sheets per layer.
const FACES: usize = 2;
/// Geometric mean distance of a square with itself, for its side.
const SQUARE: f64 = 0.447;
const MOST_STEPS: usize = 400;
/// Cells this far to the side and ahead get the exact coupling if copper fills them in part.
const BESIDE: usize = 2;
const AHEAD: usize = 1;

/// What the grid gets wrong between pieces of copper that are narrower than a cell and near each
/// other: it takes them for as wide as the cell.
#[derive(Debug, Default)]
struct Near {
    /// Those of link `n` are at `start[n]..start[n + 1]`.
    start: Vec<usize>,
    /// The other link and which of `values` it is.
    to: Vec<(u32, u32)>,
    /// In nanohenries, for the upper and the lower face of this link with those of the other.
    values: Vec<[f64; FACES * FACES]>,
}

impl Near {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn new(metal: &Conductors, faces: &[(f64, f64)]) -> Self {
        let g = &metal.grid;
        let h = g.pitch;
        let mut link_from = vec![[u32::MAX; 2]; metal.nodes.len()];
        for (n, l) in metal.links.iter().enumerate() {
            link_from[l.from as usize][usize::from(l.along_x)] =
                u32::try_from(n).unwrap_or(u32::MAX);
        }
        let partial = |l: &Link| l.share < 0.999;
        // A width and a place, both in eighths of a cell, make a small number.
        let look = |l: &Link| {
            let eighths = (l.share * FINE as f64).round() as usize;
            let place = ((l.aside + 0.5) * 2.0 * FINE as f64).round() as usize;
            (eighths * (2 * FINE + 1) + place) as u32
        };
        let depth = |l: usize| metal.layers[l].depth;
        let mut known = std::collections::HashMap::new();
        let mut near = Self {
            start: vec![0],
            ..Self::default()
        };
        for a in &metal.links {
            let n = &metal.nodes[a.from as usize];
            let (x, y, layer) = (n.x as usize, n.y as usize, n.layer as usize);
            let (rx, ry) = if a.along_x {
                (AHEAD, BESIDE)
            } else {
                (BESIDE, AHEAD)
            };
            let close = |l: &usize| (depth(*l) - depth(layer)).abs() < 1.5 * h;
            for other in (0..metal.layers.len()).filter(close) {
                for q in y.saturating_sub(ry)..(y + ry + 1).min(g.ny) {
                    for p in x.saturating_sub(rx)..(x + rx + 1).min(g.nx) {
                        for m in metal.nodes_in(other, p, q) {
                            let to = link_from[m][usize::from(a.along_x)];
                            let Some(b) = metal.links.get(to as usize) else {
                                continue;
                            };
                            if !partial(a) && !partial(b) {
                                continue;
                            }
                            let step = [p as f64 - x as f64, q as f64 - y as f64];
                            let [ahead, beside] = if a.along_x { step } else { [step[1], step[0]] };
                            let key = (layer, other, ahead as i8, beside as i8, look(a), look(b));
                            let at = *known.entry(key).or_insert_with(|| {
                                let value = |k: usize| {
                                    let z = faces[FACES * layer + k / FACES].0
                                        - faces[FACES * other + k % FACES].0;
                                    let real = mean_inverse_of_two(
                                        ahead * h,
                                        (beside + b.aside - a.aside) * h,
                                        z,
                                        [h, a.share * h],
                                        [h, b.share * h],
                                    );
                                    let taken = mean_inverse(ahead * h, beside * h, z, h, h);
                                    NH_PER_MM * h * h * (real - taken)
                                };
                                near.values.push([0, 1, 2, 3].map(value));
                                u32::try_from(near.values.len() - 1).unwrap_or(u32::MAX)
                            });
                            near.to.push((to, at));
                        }
                    }
                }
            }
            near.start.push(near.to.len());
        }
        near
    }

    fn add(&self, amps: &[Complex64], volts: &mut [Complex64], jw: Complex64) {
        let count = self.start.len() - 1;
        let (up, down) = volts.split_at_mut(count);
        for (n, (up, down)) in up.iter_mut().zip(down).enumerate() {
            let (mut a, mut b) = (ZERO, ZERO);
            for &(to, k) in &self.to[self.start[n]..self.start[n + 1]] {
                let v = &self.values[k as usize];
                let i = [amps[to as usize], amps[to as usize + count]];
                a += i[0] * v[0] + i[1] * v[1];
                b += i[0] * v[2] + i[1] * v[3];
            }
            *up += jw * a;
            *down += jw * b;
        }
    }
}

/// Current goes in at some nodes and comes out at others, shared evenly.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Port {
    pub plus: Vec<u32>,
    pub minus: Vec<u32>,
}

/// What a set of ports looks like from outside.
#[derive(Debug, Clone)]
pub struct Impedance {
    pub hertz: f64,
    /// By row and column, in ohms.
    pub ohms: Vec<Vec<Complex64>>,
    /// For every port alone at one ampere: the current in every branch.
    pub currents: Vec<Vec<Complex64>>,
    pub steps: usize,
    /// How far the last answer is from settled, as a share of it.
    pub unsettled: f64,
}

impl Impedance {
    #[must_use]
    pub fn resistance(&self, a: usize, b: usize) -> f64 {
        self.ohms[a][b].re
    }

    /// In nanohenries.
    #[must_use]
    pub fn inductance(&self, a: usize, b: usize) -> f64 {
        self.ohms[a][b].im / (TAU * self.hertz) * 1e9
    }
}

/// How the copper couples, which only depends on where it is and at what frequency.
#[derive(Debug)]
pub struct Field<'a> {
    metal: &'a Conductors,
    hertz: f64,
    /// Ohms and nanohenries of every branch by itself: links on the upper face, links on the lower
    /// face, risers.
    ohms: Vec<f64>,
    near: Near,
    flat: Convolution,
    upright: Option<Convolution>,
    /// Risers of one hole, with what the grid gets wrong between each two of them.
    holes: Vec<(Vec<usize>, Vec<f64>)>,
    /// One over the size of each branch's own impedance.
    ease: Vec<f64>,
    network: Network,
}

/// Depth current reaches into copper, in millimetres.
#[must_use]
pub fn skin_depth(ohm_mm: f64, hertz: f64) -> f64 {
    // √(ρ / (π f µ₀)), with ρ in Ω·m.
    (ohm_mm * 1e-3 / (PI * hertz.max(1e-3) * 4e-7 * PI)).sqrt() * 1e3
}

/// How thick a sheet has the resistance of one half of a foil fed from its face, and how far under
/// the face it has the same field. Exact for a flat foil: `k·ρ·coth(k·t/2)` with `k = (1 + j)/δ`.
fn face(thickness: f64, skin: f64) -> (f64, f64) {
    let u = thickness / skin;
    if u < 0.05 {
        return (thickness / 2.0, thickness / 6.0);
    }
    if u > 50.0 {
        return (skin, skin / 2.0);
    }
    let (down, up) = (u.cosh() - u.cos(), u.sinh());
    (
        skin * down / (up + u.sin()),
        skin / 2.0 * (up - u.sin()) / down,
    )
}

/// Average of 1/r of a flat rectangle with itself.
fn own(long: f64, wide: f64) -> f64 {
    mean_inverse(0.0, 0.0, 0.0, long, wide)
}

impl<'a> Field<'a> {
    #[must_use]
    pub fn new(metal: &'a Conductors, hertz: f64) -> Self {
        let h = metal.grid.pitch;
        let size = (metal.grid.nx, metal.grid.ny);
        let omega_nh = TAU * hertz * 1e-9;
        let count = metal.links.len();

        // Where the current of each face runs, and how thick the copper it uses is.
        let faces: Vec<(f64, f64)> = metal
            .layers
            .iter()
            .flat_map(|l| {
                let (thick, deep) = face(l.thickness, skin_depth(l.ohm_mm, hertz));
                [-1.0, 1.0].map(|s| (l.depth + s * (l.thickness / 2.0 - deep), thick))
            })
            .collect();
        let mut apart: Vec<f64> = Vec::new();
        let which = (0..faces.len() * faces.len())
            .map(|k| {
                let d = (faces[k / faces.len()].0 - faces[k % faces.len()].0).abs();
                apart
                    .iter()
                    .position(|a| (a - d).abs() < 1e-9)
                    .unwrap_or_else(|| {
                        apart.push(d);
                        apart.len() - 1
                    })
            })
            .collect();
        let flat = Convolution::new(size, faces.len(), which, apart.len(), &|k, i, j| {
            NH_PER_MM * h * h * mean_inverse(i as f64 * h, j as f64 * h, apart[k], h, h)
        });

        let mut ohms = Vec::with_capacity(FACES * count + metal.risers.len());
        for face in 0..FACES {
            for l in &metal.links {
                let layer = metal.nodes[l.from as usize].layer as usize;
                ohms.push(metal.layers[layer].ohm_mm / (faces[FACES * layer + face].1 * l.share));
            }
        }
        let gap = |l: usize| (metal.layers[l].depth, metal.layers[l + 1].depth);
        let gaps = metal.layers.len().saturating_sub(1);
        let mut holes: Vec<(Vec<usize>, Vec<f64>)> = Vec::new();
        let mut last = None;
        for (k, r) in metal.risers.iter().enumerate() {
            let (from, to) = gap(metal.nodes[r.from as usize].layer as usize);
            ohms.push(r.ohm_per_mm * (to - from));
            if last != Some(r.column) {
                holes.push((Vec::new(), Vec::new()));
                last = Some(r.column);
            }
            if let Some(h) = holes.last_mut() {
                h.0.push(k);
            }
        }
        let level = |k: usize| metal.nodes[metal.risers[k].from as usize].layer as usize;
        for (pieces, wrong) in &mut holes {
            for &a in pieces.iter() {
                for &b in pieces.iter() {
                    let (p, q) = (gap(level(a)), gap(level(b)));
                    let real = between_lines(p, q, metal.risers[a].radius);
                    wrong.push(NH_PER_MM * (real - between_lines(p, q, SQUARE * h)));
                }
            }
        }
        let upright = (!metal.risers.is_empty()).then(|| {
            let which = (0..gaps * gaps).collect();
            Convolution::new(size, gaps, which, gaps * gaps, &|k, i, j| {
                let d = (i as f64).hypot(j as f64).max(SQUARE) * h;
                NH_PER_MM * between_lines(gap(k / gaps), gap(k % gaps), d)
            })
        });

        let ease: Vec<f64> = (0..ohms.len())
            .map(|b| {
                let nh = if b < FACES * count {
                    NH_PER_MM * h * h * own(h, metal.links[b % count].share * h)
                } else {
                    let r = &metal.risers[b - FACES * count];
                    let g = gap(level(b - FACES * count));
                    NH_PER_MM * between_lines(g, g, r.radius)
                };
                1.0 / ohms[b].hypot(omega_nh * nh)
            })
            .collect();
        let at: Vec<crate::Point> = metal
            .nodes
            .iter()
            .map(|n| metal.grid.middle(n.x as usize, n.y as usize))
            .collect();
        let edges: Vec<(usize, usize, f64)> = Self::ends_of(metal)
            .zip(&ease)
            .map(|((a, b), &g)| (a, b, g))
            .collect();
        Self {
            metal,
            hertz,
            ohms,
            near: Near::new(metal, &faces),
            flat,
            upright,
            holes,
            ease,
            network: Network::new(&at, &edges),
        }
    }

    fn ends_of(metal: &Conductors) -> impl Iterator<Item = (usize, usize)> + '_ {
        let links = || metal.links.iter().map(|l| (l.from as usize, l.to as usize));
        let risers = metal
            .risers
            .iter()
            .map(|r| (r.from as usize, r.to as usize));
        links().chain(links()).chain(risers)
    }

    /// Voltage along every branch for a current in every branch.
    fn voltages(&self, amps: &[Complex64]) -> Vec<Complex64> {
        let m = self.metal;
        let (nx, ny) = (m.grid.nx, m.grid.ny);
        let count = m.links.len();
        let jw = Complex64::new(0.0, TAU * self.hertz * 1e-9);
        let mut out: Vec<Complex64> = amps.iter().zip(&self.ohms).map(|(i, r)| i * *r).collect();
        if self.hertz <= 0.0 {
            return out;
        }
        let place = |b: usize| {
            let l = &m.links[b % count];
            let n = &m.nodes[l.from as usize];
            let sheet = FACES * n.layer as usize + b / count;
            (l.along_x, (sheet * ny + n.y as usize) * nx + n.x as usize)
        };
        let mut sheets = vec![ZERO; nx * ny * m.layers.len() * FACES];
        for along_x in [true, false] {
            sheets.fill(ZERO);
            for (b, i) in amps[..FACES * count].iter().enumerate() {
                let (way, at) = place(b);
                if way == along_x {
                    sheets[at] += i;
                }
            }
            self.flat.apply(&mut sheets);
            for (b, v) in out[..FACES * count].iter_mut().enumerate() {
                let (way, at) = place(b);
                if way == along_x {
                    *v += jw * sheets[at];
                }
            }
        }
        self.near
            .add(&amps[..FACES * count], &mut out[..FACES * count], jw);
        if let Some(upright) = &self.upright {
            let start = FACES * count;
            let place = |k: usize| {
                let n = &m.nodes[m.risers[k].from as usize];
                (n.layer as usize * ny + n.y as usize) * nx + n.x as usize
            };
            let mut gaps = vec![ZERO; nx * ny * (m.layers.len() - 1)];
            for k in 0..m.risers.len() {
                gaps[place(k)] += amps[start + k];
            }
            upright.apply(&mut gaps);
            for k in 0..m.risers.len() {
                out[start + k] += jw * gaps[place(k)];
            }
            for (pieces, wrong) in &self.holes {
                for (a, wrong) in pieces.iter().zip(wrong.chunks_exact(pieces.len())) {
                    for (b, nh) in pieces.iter().zip(wrong) {
                        out[start + a] += jw * *nh * amps[start + b];
                    }
                }
            }
        }
        out
    }

    /// The currents that answer some voltages if branches did not couple, with `push` going into
    /// the nodes. What goes into every node comes out of it again.
    fn answer(&self, volts: &[Complex64], push: Option<&[f64]>) -> Vec<Complex64> {
        let nodes = self.metal.nodes.len();
        let mut into = [vec![0.0; nodes], vec![0.0; nodes]];
        if let Some(push) = push {
            into[0].copy_from_slice(push);
        }
        for (((a, b), v), g) in Self::ends_of(self.metal).zip(volts).zip(&self.ease) {
            let i = v * *g;
            into[0][a] -= i.re;
            into[0][b] += i.re;
            into[1][a] -= i.im;
            into[1][b] += i.im;
        }
        let mut found = [vec![0.0; nodes], vec![0.0; nodes]];
        std::thread::scope(|s| {
            for (into, found) in into.iter().zip(&mut found) {
                s.spawn(|| self.network.solve_all(into, found, &mut Vec::new()));
            }
        });
        Self::ends_of(self.metal)
            .zip(volts)
            .zip(&self.ease)
            .map(|(((a, b), v), g)| {
                let drop = Complex64::new(found[0][a] - found[0][b], found[1][a] - found[1][b]);
                (v + drop) * *g
            })
            .collect()
    }

    /// Some copper joins both ends of the port, so that current can get from one to the other.
    #[must_use]
    pub fn joins(&self, port: &Port) -> bool {
        let island = |n: &u32| self.network.island(*n as usize);
        let Some(home) = port.plus.first().map(island) else {
            return false;
        };
        !port.minus.is_empty()
            && port
                .plus
                .iter()
                .chain(&port.minus)
                .all(|n| island(n) == home)
    }

    /// Impedances of ports, to `accuracy` as a share. None if a port has nothing between its ends.
    #[must_use]
    pub fn solve(&self, ports: &[Port], accuracy: f64) -> Option<Impedance> {
        if ports.is_empty() || !ports.iter().all(|p| self.joins(p)) {
            return None;
        }
        // Without the conjugate: the couplings are the same both ways, which this keeps.
        let dot = |a: &[Complex64], b: &[Complex64]| -> Complex64 {
            a.iter().zip(b).map(|(a, b)| a * b).sum()
        };
        let mut currents = Vec::with_capacity(ports.len());
        let mut voltages = Vec::with_capacity(ports.len());
        let (mut steps, mut unsettled) = (0, 0.0_f64);
        for port in ports {
            let mut push = vec![0.0; self.metal.nodes.len()];
            for (side, sign) in [(&port.plus, 1.0), (&port.minus, -1.0)] {
                for &n in side {
                    push[n as usize] += sign / side.len() as f64;
                }
            }
            let mut amps = self.answer(&vec![ZERO; self.ohms.len()], Some(&push));
            let mut volts = self.voltages(&amps);
            let mut left: Vec<Complex64> = volts.iter().map(|v| -v).collect();
            let mut better = self.answer(&left, None);
            let mut way = better.clone();
            let mut size = dot(&left, &better);
            let mut off = f64::INFINITY;
            for _ in 0..MOST_STEPS {
                let whole = dot(&amps, &volts).norm();
                off = size.norm() / whole.max(f64::MIN_POSITIVE);
                // The answer is as good as the square of the currents, so this is on the safe side.
                if off < accuracy * 0.1 {
                    break;
                }
                let push = self.voltages(&way);
                let bend = dot(&way, &push);
                if bend.norm() <= f64::MIN_POSITIVE {
                    break;
                }
                let k = size / bend;
                for (((i, v), r), (w, p)) in amps
                    .iter_mut()
                    .zip(&mut volts)
                    .zip(&mut left)
                    .zip(way.iter().zip(&push))
                {
                    *i += k * w;
                    *v += k * p;
                    *r -= k * p;
                }
                better = self.answer(&left, None);
                let next = dot(&left, &better);
                let keep = next / size;
                size = next;
                for (w, z) in way.iter_mut().zip(&better) {
                    *w = z + keep * *w;
                }
                steps += 1;
            }
            unsettled = unsettled.max(off);
            currents.push(amps);
            voltages.push(volts);
        }
        let mut ohms: Vec<Vec<Complex64>> = currents
            .iter()
            .map(|a| voltages.iter().map(|b| dot(a, b)).collect())
            .collect();
        for a in 0..ports.len() {
            for b in 0..a {
                let mean = (ohms[a][b] + ohms[b][a]) / 2.0;
                ohms[a][b] = mean;
                ohms[b][a] = mean;
            }
        }
        Some(Impedance {
            hertz: self.hertz,
            ohms,
            currents,
            steps,
            unsettled,
        })
    }
}
