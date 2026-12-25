//! Resistance and inductance of copper of any shape on any number of layers.
//!
//! Partial element equivalent circuits: every piece of copper is a resistance and an inductance,
//! coupled to every other piece. Currents that no wire leads, such as those a changing field drives
//! in a plane nearby, come out by themselves. The couplings are a convolution on a uniform grid
//! (Torchio et al., “FFT-PEEC”, 2022).
//!
//! Each layer is two sheets, one near each face. At high frequency current keeps to the faces, and
//! to the one that looks at its way back; at low frequency both carry the same.

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use crate::convolution::Convolution;
use crate::kernel::{between_lines, mean_inverse, mean_inverse_of_two};
use crate::network::Network;
use crate::raster::{Conductors, Link, FINE};
use crate::{Complex64, NH_PER_MM};

const ZERO: Complex64 = Complex64::new(0.0, 0.0);
/// Most sheets per layer.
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
    fn new(metal: &Conductors, faces: &[(f64, f64)], each: usize) -> Self {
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
        let mut known = HashMap::new();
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
                                    if k / FACES >= each || k % FACES >= each {
                                        return 0.0;
                                    }
                                    let z = faces[each * layer + k / FACES].0
                                        - faces[each * other + k % FACES].0;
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
        let each = amps.len() / count.max(1);
        for (face, volts) in volts.chunks_exact_mut(count.max(1)).enumerate() {
            for (n, v) in volts.iter_mut().enumerate() {
                let mut sum = ZERO;
                for &(to, k) in &self.to[self.start[n]..self.start[n + 1]] {
                    let values = &self.values[k as usize][FACES * face..];
                    for (other, nh) in values[..each].iter().enumerate() {
                        sum += amps[to as usize + other * count] * *nh;
                    }
                }
                *v += jw * sum;
            }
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

/// What a set of ports looks like to fast edges.
#[derive(Debug, Clone)]
pub struct Fast {
    pub nanohenries: Vec<Vec<f64>>,
    /// With the current where inductance puts it, at the frequency of the [`Field`].
    pub ohms: Vec<Vec<f64>>,
    /// For every port at one ampere, the current in every branch and the flux it goes against, in
    /// nanohenry-amperes. Half of their product is the energy that branch answers for.
    pub amps: Vec<Vec<f64>>,
    pub flux: Vec<Vec<f64>>,
    pub steps: usize,
    pub unsettled: f64,
}

/// How the copper couples, which only depends on where it is and at what frequency.
#[derive(Debug)]
pub struct Field<'a> {
    metal: &'a Conductors,
    hertz: f64,
    /// Sheets per layer.
    each: usize,
    /// Ohms and nanohenries of every branch by itself: links on the upper face, links on the lower
    /// face, risers.
    ohms: Vec<f64>,
    near: Near,
    flat: Convolution,
    upright: Option<Convolution>,
    /// Risers of one hole, with what the grid gets wrong between each two of them.
    holes: Vec<(Vec<usize>, Vec<f64>)>,
    /// One over the size of each branch's own impedance.
    ease: Vec<[f64; 2]>,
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
        Self::with_sheets(metal, hertz, FACES)
    }

    /// For [`Self::fast`]. On a board of two layers well apart, current at fast edges is on the
    /// faces that look at each other, which is half the work.
    #[must_use]
    pub fn for_edges(metal: &'a Conductors, hertz: f64) -> Self {
        let one = match &metal.layers[..] {
            [_] => true,
            [a, b] => (b.depth - a.depth) > 15.0 * a.thickness.max(b.thickness),
            _ => false,
        };
        Self::with_sheets(metal, hertz, if one { 1 } else { FACES })
    }

    fn with_sheets(metal: &'a Conductors, hertz: f64, each: usize) -> Self {
        let h = metal.grid.pitch;
        let size = (metal.grid.nx, metal.grid.ny);
        let omega_nh = TAU * hertz * 1e-9;
        let count = metal.links.len();

        // Where the current of each face runs, and how thick the copper it uses is.
        let faces: Vec<(f64, f64)> = metal
            .layers
            .iter()
            .enumerate()
            .flat_map(|(n, l)| {
                let (thick, deep) = face(l.thickness, skin_depth(l.ohm_mm, hertz));
                let sides: &[f64] = match (each, metal.layers.len(), n) {
                    (1, 1, _) => &[0.0],
                    (1, _, 0) => &[1.0],
                    (1, _, _) => &[-1.0],
                    _ => &[-1.0, 1.0],
                };
                // One sheet stands for both faces, which carry about as much with nothing close by.
                let thick = if each == 1 { 2.0 * thick } else { thick };
                let at = move |s: &f64| (l.depth + s * (l.thickness / 2.0 - deep), thick);
                sides.iter().map(at).collect::<Vec<_>>()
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

        let mut ohms = Vec::with_capacity(each * count + metal.risers.len());
        for face in 0..each {
            for l in &metal.links {
                let layer = metal.nodes[l.from as usize].layer as usize;
                ohms.push(metal.layers[layer].ohm_mm / (faces[each * layer + face].1 * l.share));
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

        // The two faces of a foil are so close that they all but share their field, so the pair is
        // answered for as a whole: `i = own·v − other·v'`, exact but for resistance.
        let mut mutual = HashMap::new();
        let ease: Vec<[f64; 2]> = (0..ohms.len())
            .map(|b| {
                let nh = if b < each * count {
                    NH_PER_MM * h * h * own(h, metal.links[b % count].share * h)
                } else {
                    let r = &metal.risers[b - each * count];
                    let g = gap(level(b - each * count));
                    NH_PER_MM * between_lines(g, g, r.radius)
                };
                let alone = ohms[b].hypot(omega_nh * nh);
                if each == 1 || b >= each * count {
                    return [1.0 / alone, 0.0];
                }
                let link = &metal.links[b % count];
                let layer = metal.nodes[link.from as usize].layer as usize;
                let with = *mutual
                    .entry((layer, link.share.to_bits()))
                    .or_insert_with(|| {
                        let z = faces[each * layer].0 - faces[each * layer + 1].0;
                        let size = [h, link.share * h];
                        omega_nh * NH_PER_MM * h * h * mean_inverse_of_two(0.0, 0.0, z, size, size)
                    });
                let all = alone * alone - with * with;
                [alone / all, with / all]
            })
            .collect();
        let at: Vec<crate::Point> = metal
            .nodes
            .iter()
            .map(|n| metal.grid.middle(n.x as usize, n.y as usize))
            .collect();
        let edges: Vec<(usize, usize, f64)> = Self::ends_of(metal, each)
            .zip(&ease)
            .map(|((a, b), &[own, other])| (a, b, own - other))
            .collect();
        Self {
            metal,
            hertz,
            each,
            ohms,
            near: Near::new(metal, &faces, each),
            flat,
            upright,
            holes,
            ease,
            network: Network::new(&at, &edges),
        }
    }

    fn ends_of(metal: &Conductors, each: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        let links = metal
            .links
            .iter()
            .cycle()
            .take(each * metal.links.len())
            .map(|l| (l.from as usize, l.to as usize));
        let risers = metal
            .risers
            .iter()
            .map(|r| (r.from as usize, r.to as usize));
        links.chain(risers)
    }

    /// Voltage along every branch for a current in every branch.
    fn voltages(&self, amps: &[Complex64]) -> Vec<Complex64> {
        let resist: Vec<Complex64> = amps.iter().zip(&self.ohms).map(|(i, r)| i * *r).collect();
        let jw = Complex64::new(0.0, TAU * self.hertz * 1e-9);
        self.couple(amps, resist, jw)
    }

    /// Add what every current induces in every branch, `jw` for each nanohenry.
    fn couple(&self, amps: &[Complex64], mut out: Vec<Complex64>, jw: Complex64) -> Vec<Complex64> {
        let m = self.metal;
        let (nx, ny) = (m.grid.nx, m.grid.ny);
        let count = m.links.len();
        if self.hertz <= 0.0 {
            return out;
        }
        let place = |b: usize| {
            let l = &m.links[b % count];
            let n = &m.nodes[l.from as usize];
            let sheet = self.each * n.layer as usize + b / count;
            (l.along_x, (sheet * ny + n.y as usize) * nx + n.x as usize)
        };
        let mut sheets = vec![ZERO; nx * ny * m.layers.len() * self.each];
        for along_x in [true, false] {
            sheets.fill(ZERO);
            for (b, i) in amps[..self.each * count].iter().enumerate() {
                let (way, at) = place(b);
                if way == along_x {
                    sheets[at] += i;
                }
            }
            self.flat.apply(&mut sheets);
            for (b, v) in out[..self.each * count].iter_mut().enumerate() {
                let (way, at) = place(b);
                if way == along_x {
                    *v += jw * sheets[at];
                }
            }
        }
        self.near.add(
            &amps[..self.each * count],
            &mut out[..self.each * count],
            jw,
        );
        if let Some(upright) = &self.upright {
            let start = self.each * count;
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
    fn answer(&self, volts: &[Complex64], push: Option<[&[f64]; 2]>) -> Vec<Complex64> {
        let mut into = match push {
            Some([a, b]) => a
                .iter()
                .zip(b)
                .map(|(a, b)| Complex64::new(*a, *b))
                .collect(),
            None => vec![ZERO; self.metal.nodes.len()],
        };
        // Branches on the faces come in two halves, the upper faces first.
        let (count, flat) = (self.metal.links.len(), self.each * self.metal.links.len());
        let mut amps: Vec<Complex64> = (0..volts.len())
            .map(|b| {
                let [own, other] = self.ease[b];
                let twin = if self.each == 1 || b >= flat {
                    b
                } else {
                    (b + count) % flat
                };
                volts[b] * own - volts[twin] * other
            })
            .collect();
        for ((a, b), i) in Self::ends_of(self.metal, self.each).zip(&amps) {
            into[a] -= i;
            into[b] += i;
        }
        let found = self.network.solve_pair(&into);
        let ends = Self::ends_of(self.metal, self.each);
        for (((a, b), i), [own, other]) in ends.zip(&mut amps).zip(&self.ease) {
            *i += (found[a] - found[b]) * (own - other);
        }
        amps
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

    /// One ampere through one or more ports, as what goes into every node.
    fn push(&self, port: &[Port]) -> Vec<f64> {
        let mut push = vec![0.0; self.metal.nodes.len()];
        for port in port {
            for (side, sign) in [(&port.plus, 1.0), (&port.minus, -1.0)] {
                for &n in side {
                    push[n as usize] += sign / side.len() as f64;
                }
            }
        }
        push
    }

    /// What ports look like to edges so fast that resistance has no say in where current flows,
    /// which is above a few megahertz on a board. Two ports take the work of one in [`Self::solve`].
    /// `done` is told how many ports are finished, and stops the work by returning false.
    #[must_use]
    pub fn fast(
        &self,
        ports: &[Port],
        accuracy: f64,
        done: &mut dyn FnMut(usize) -> bool,
    ) -> Option<Fast> {
        let loops: Vec<Vec<Port>> = ports.iter().map(|p| vec![p.clone()]).collect();
        self.fast_loops(&loops, accuracy, done)
    }

    /// The same for loops, each of ports the same current goes through: out on one net and back on
    /// another, for example. As much work as so many single ports.
    #[must_use]
    pub fn fast_loops(
        &self,
        ports: &[Vec<Port>],
        accuracy: f64,
        done: &mut dyn FnMut(usize) -> bool,
    ) -> Option<Fast> {
        let good = |l: &Vec<Port>| !l.is_empty() && l.iter().all(|p| self.joins(p));
        if ports.is_empty() || !ports.iter().all(good) {
            return None;
        }
        // The two halves of a complex number are two ports that know nothing of each other.
        let dot = |a: &[Complex64], b: &[Complex64]| {
            a.iter().zip(b).fold([0.0; 2], |s, (a, b)| {
                [s[0] + a.re * b.re, s[1] + a.im * b.im]
            })
        };
        let ratio = |a: [f64; 2], b: [f64; 2]| {
            [0, 1].map(|k| if b[k] > 1e-300 { a[k] / b[k] } else { 0.0 })
        };
        let each = |k: [f64; 2], v: &Complex64| Complex64::new(k[0] * v.re, k[1] * v.im);
        let nil = vec![ZERO; self.ohms.len()];
        // `ease` is in siemens at this frequency, so the couplings are in ohms as well.
        let omega = Complex64::new(TAU * self.hertz * 1e-9, 0.0);
        let mut out = Fast {
            nanohenries: vec![vec![0.0; ports.len()]; ports.len()],
            ohms: vec![vec![0.0; ports.len()]; ports.len()],
            amps: Vec::with_capacity(ports.len()),
            flux: Vec::with_capacity(ports.len()),
            steps: 0,
            unsettled: 0.0,
        };
        for pair in ports.chunks(2) {
            let of = |k: usize| self.push(pair.get(k).map_or(&[], Vec::as_slice));
            let push = [of(0), of(1)];
            let mut amps = self.answer(&nil, Some([&push[0], &push[1]]));
            let mut volts = self.couple(&amps, nil.clone(), omega);
            let mut left: Vec<Complex64> = volts.iter().map(|v| -v).collect();
            let mut better = self.answer(&left, None);
            let mut way = better.clone();
            let mut size = dot(&left, &better);
            // A half that has settled stays as it is, and one without a port never moves. Steps
            // made of rounding errors alone would lead away from the answer again.
            let mut off = [f64::INFINITY, 0.0];
            if pair.len() > 1 {
                off[1] = f64::INFINITY;
            }
            let moves = |off: f64| off >= accuracy * 0.1;
            for _ in 0..MOST_STEPS {
                let shares = ratio(size, dot(&amps, &volts));
                for (off, share) in off.iter_mut().zip(shares) {
                    if moves(*off) {
                        *off = share.abs();
                    }
                }
                if !off.iter().any(|o| moves(*o)) {
                    break;
                }
                let push = self.couple(&way, nil.clone(), omega);
                let mut k = ratio(size, dot(&way, &push));
                for (k, off) in k.iter_mut().zip(off) {
                    if !moves(off) {
                        *k = 0.0;
                    }
                }
                for (((i, v), r), (w, p)) in amps
                    .iter_mut()
                    .zip(&mut volts)
                    .zip(&mut left)
                    .zip(way.iter().zip(&push))
                {
                    *i += each(k, w);
                    *v += each(k, p);
                    *r -= each(k, p);
                }
                better = self.answer(&left, None);
                let next = dot(&left, &better);
                let keep = ratio(next, size);
                size = next;
                for (w, z) in way.iter_mut().zip(&better) {
                    *w = z + each(keep, w);
                }
                out.steps += 1;
            }
            out.unsettled = out.unsettled.max(off[0]).max(off[1]);
            for k in 0..pair.len() {
                let part = |c: &Complex64| if k == 0 { c.re } else { c.im };
                out.amps.push(amps.iter().map(part).collect());
                out.flux
                    .push(volts.iter().map(|v| part(v) / omega.re).collect());
            }
            if !done(out.amps.len()) {
                return None;
            }
        }
        for a in 0..ports.len() {
            for b in 0..=a {
                let sum =
                    |x: &[f64], y: &[f64]| -> f64 { x.iter().zip(y).map(|(x, y)| x * y).sum() };
                let nh = (sum(&out.amps[a], &out.flux[b]) + sum(&out.amps[b], &out.flux[a])) / 2.0;
                let ohms = out.amps[a]
                    .iter()
                    .zip(&out.amps[b])
                    .zip(&self.ohms)
                    .map(|((x, y), r)| x * y * r)
                    .sum();
                for (i, j) in [(a, b), (b, a)] {
                    out.nanohenries[i][j] = nh;
                    out.ohms[i][j] = ohms;
                }
            }
        }
        Some(out)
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
            let push = self.push(std::slice::from_ref(port));
            let none = self.push(&[]);
            let mut amps = self.answer(&vec![ZERO; self.ohms.len()], Some([&push, &none]));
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
