//! Capacitance between the nets of a board.
//!
//! Charge sits on every piece of copper so that all copper of a net has one voltage. The laminate is
//! a slab with air on both sides, which mirrors every charge at its two faces, again and again.
//! Solder mask is left out; it adds a few percent to traces on the outside.

use std::collections::HashMap;

use crate::convolution::Convolution;
use crate::kernel::{mean_inverse, mean_inverse_of_two};
use crate::raster::{Conductors, Node};
use crate::Complex64;

/// 1 / 4πε₀ in volt-millimetres per picocoulomb.
const V_MM_PER_PC: f64 = 8.987_551_8;
const ZERO: Complex64 = Complex64::new(0.0, 0.0);
const MOST_STEPS: usize = 300;

/// What fills the board between its outer copper layers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Laminate {
    pub top: f64,
    pub bottom: f64,
    pub permittivity: f64,
}

impl Laminate {
    /// Where the mirrored charges of one at depth `z` are, and how strong.
    fn images(&self, z: f64) -> Vec<(f64, f64)> {
        let k = (self.permittivity - 1.0) / (self.permittivity + 1.0);
        let thick = self.bottom - self.top;
        let z = z - self.top;
        let mut all = vec![(z, 1.0)];
        let (mut up, mut down) = (z, z);
        let mut weight = 1.0;
        while weight > 1e-5 && k.abs() > 1e-9 && all.len() < 400 {
            weight *= k;
            // One chain starts at the top face, the other at the bottom one.
            (up, down) = (2.0 * thick - down, -up);
            all.push((up, weight));
            all.push((down, weight));
        }
        for i in &mut all {
            i.0 += self.top;
        }
        all
    }
}

#[derive(Debug, Clone)]
pub struct Capacitance {
    /// The nets asked for, by row.
    pub nets: Vec<u32>,
    /// Every net with copper, by column.
    pub others: Vec<u32>,
    /// Charge on each net in picocoulombs with the net asked for at one volt and all others at zero.
    /// Positive on itself, negative on the others.
    pub picofarads: Vec<Vec<f64>>,
    pub steps: usize,
    pub unsettled: f64,
}

impl Capacitance {
    /// Between two nets, or of a net to everything if they are the same.
    #[must_use]
    pub fn between(&self, a: u32, b: u32) -> Option<f64> {
        let row = self.nets.iter().position(|&n| n == a)?;
        let column = self.others.iter().position(|&n| n == b)?;
        Some(self.picofarads[row][column].abs())
    }
}

/// One charge: a node on one of the sheets its layer is made of.
struct Charge {
    node: u32,
    sheet: usize,
    cell: usize,
}

/// What the grid gets wrong between copper that fills its cell only in part and copper near it.
struct Near {
    start: Vec<usize>,
    to: Vec<(u32, u32)>,
    values: Vec<f64>,
}

impl Near {
    /// Cells this far away get the exact coupling.
    const REACH: usize = 2;

    #[allow(clippy::cast_possible_truncation)]
    fn new(
        metal: &Conductors,
        charges: &[Charge],
        of_layer: &[std::ops::Range<usize>],
        depths: &[f64],
        images: &[Vec<(f64, f64)>],
        scale: f64,
    ) -> Self {
        let g = &metal.grid;
        let h = g.pitch;
        let mut first = vec![0_u32; metal.nodes.len()];
        for (k, c) in charges.iter().enumerate().rev() {
            first[c.node as usize] = u32::try_from(k).unwrap_or(u32::MAX);
        }
        let partial = |n: &Node| n.fill < 0.999;
        // Shapes that differ by less than this share of a cell are taken for the same.
        let round = |v: f64| (v * 16.0).round();
        let look =
            |n: &Node| [n.aside[0], n.aside[1], n.sides[0], n.sides[1]].map(|v| round(v) as i8);
        let shape = |n: &Node| {
            (
                n.aside.map(|v| round(v) / 16.0),
                n.sides.map(|v| round(v).max(1.0) / 16.0 * h),
            )
        };
        let mut known = HashMap::new();
        let mut near = Self {
            start: vec![0],
            to: Vec::new(),
            values: Vec::new(),
        };
        for c in charges {
            let a = &metal.nodes[c.node as usize];
            let (x, y) = (a.x as usize, a.y as usize);
            for (layer, sheets) in of_layer.iter().enumerate() {
                if (depths[sheets.start] - depths[c.sheet]).abs() > 1.5 * h {
                    continue;
                }
                for q in y.saturating_sub(Self::REACH)..(y + Self::REACH + 1).min(g.ny) {
                    for p in x.saturating_sub(Self::REACH)..(x + Self::REACH + 1).min(g.nx) {
                        for m in metal.nodes_in(layer, p, q) {
                            let b = &metal.nodes[m];
                            if !partial(a) && !partial(b) {
                                continue;
                            }
                            let (dx, dy) = (p as f64 - x as f64, q as f64 - y as f64);
                            for sheet in sheets.clone() {
                                let key = (c.sheet, sheet, dx as i8, dy as i8, look(a), look(b));
                                let at = *known.entry(key).or_insert_with(|| {
                                    let ((ma, sa), (mb, sb)) = (shape(a), shape(b));
                                    let wrong: f64 = images[c.sheet]
                                        .iter()
                                        .map(|(z, weight)| (z - depths[sheet], weight))
                                        .filter(|(z, w)| z.abs() < 2.0 * h && w.abs() > 1e-3)
                                        .map(|(z, weight)| {
                                            let (rx, ry) = (dx + mb[0] - ma[0], dy + mb[1] - ma[1]);
                                            let real =
                                                mean_inverse_of_two(rx * h, ry * h, z, sa, sb);
                                            weight * (real - mean_inverse(dx * h, dy * h, z, h, h))
                                        })
                                        .sum();
                                    near.values.push(scale * wrong);
                                    u32::try_from(near.values.len() - 1).unwrap_or(u32::MAX)
                                });
                                let of_sheet = u32::try_from(sheet - sheets.start).unwrap_or(0);
                                near.to.push((first[m] + of_sheet, at));
                            }
                        }
                    }
                }
            }
            near.start.push(near.to.len());
        }
        near
    }

    fn row(&self, k: usize) -> &[(u32, u32)] {
        &self.to[self.start[k]..self.start[k + 1]]
    }

    fn own(&self, k: usize) -> f64 {
        let me = |&&(to, _): &&(u32, u32)| to as usize == k;
        self.row(k)
            .iter()
            .find(me)
            .map_or(0.0, |&(_, v)| self.values[v as usize])
    }

    fn at(&self, k: usize, q: &[Complex64]) -> Complex64 {
        self.row(k)
            .iter()
            .map(|&(to, v)| q[to as usize] * self.values[v as usize])
            .sum()
    }
}

/// Capacitances of some nets to every other one.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn solve(metal: &Conductors, laminate: Laminate, nets: &[u32], accuracy: f64) -> Capacitance {
    let g = &metal.grid;
    let h = g.pitch;
    // Copper on the outside is a sheet where it touches the laminate, inside it has two faces.
    let mut depths = Vec::new();
    let mut of_layer = Vec::new();
    for l in &metal.layers {
        let half = l.thickness / 2.0;
        let sheets = if l.depth - half <= laminate.top + 1e-6 {
            vec![laminate.top]
        } else if l.depth + half >= laminate.bottom - 1e-6 {
            vec![laminate.bottom]
        } else {
            vec![l.depth - half, l.depth + half]
        };
        of_layer.push(depths.len()..depths.len() + sheets.len());
        depths.extend(sheets);
    }
    let sheets = depths.len();
    let images: Vec<Vec<(f64, f64)>> = depths.iter().map(|&z| laminate.images(z)).collect();
    let scale = V_MM_PER_PC / laminate.permittivity;
    let pairs: Vec<(usize, usize)> = (0..sheets)
        .flat_map(|a| (a..sheets).map(move |b| (a, b)))
        .collect();
    let mut which = vec![0; sheets * sheets];
    for (k, &(a, b)) in pairs.iter().enumerate() {
        which[a * sheets + b] = k;
        which[b * sheets + a] = k;
    }
    let potential = |a: usize, b: usize, x: f64, y: f64| -> f64 {
        let one = |&(z, weight): &(f64, f64)| weight * mean_inverse(x, y, z - depths[b], h, h);
        scale * images[a].iter().map(one).sum::<f64>()
    };
    let coupling = Convolution::new((g.nx, g.ny), sheets, which, pairs.len(), &|k, i, j| {
        potential(pairs[k].0, pairs[k].1, i as f64 * h, j as f64 * h)
    });

    let mut charges = Vec::new();
    for (n, node) in metal.nodes.iter().enumerate() {
        for sheet in of_layer[node.layer as usize].clone() {
            charges.push(Charge {
                node: u32::try_from(n).unwrap_or(u32::MAX),
                sheet,
                cell: node.y as usize * g.nx + node.x as usize,
            });
        }
    }
    let near = Near::new(metal, &charges, &of_layer, &depths, &images, scale);

    // Copper above and below each other is solved exactly as a first guess at each step.
    let mut columns: Vec<Vec<u32>> = vec![Vec::new(); g.nx * g.ny];
    for (k, c) in charges.iter().enumerate() {
        columns[c.cell].push(u32::try_from(k).unwrap_or(u32::MAX));
    }
    columns.retain(|c| !c.is_empty());
    let own: Vec<f64> = (0..sheets * sheets)
        .map(|k| potential(k / sheets, k % sheets, 0.0, 0.0))
        .collect();
    let mut known: HashMap<Vec<(usize, u64)>, usize> = HashMap::new();
    let extra: Vec<f64> = (0..charges.len()).map(|k| near.own(k)).collect();
    let mut inverses: Vec<Vec<f64>> = Vec::new();
    let kind: Vec<usize> = columns
        .iter()
        .map(|column| {
            let of = |&k: &u32| (charges[k as usize].sheet, extra[k as usize].to_bits());
            let key: Vec<(usize, u64)> = column.iter().map(of).collect();
            *known.entry(key).or_insert_with_key(|key| {
                let n = key.len();
                let mut m = vec![0.0; n * n];
                for i in 0..n {
                    for j in 0..n {
                        m[i * n + j] = own[key[i].0 * sheets + key[j].0];
                    }
                    m[i * n + i] +=
                        f64::from_bits(key[i].1).max(0.01 * own[key[i].0 * sheets + key[i].0]);
                }
                inverses.push(inverse(m, n));
                inverses.len() - 1
            })
        })
        .collect();
    let guess = |r: &[Complex64], z: &mut [Complex64]| {
        for (column, &kind) in columns.iter().zip(&kind) {
            let m = &inverses[kind];
            for (row, &i) in m.chunks_exact(column.len()).zip(column) {
                z[i as usize] = row
                    .iter()
                    .zip(column)
                    .map(|(m, &j)| r[j as usize] * *m)
                    .sum();
            }
        }
    };
    let volts = |q: &[Complex64], grid: &mut Vec<Complex64>| -> Vec<Complex64> {
        grid.clear();
        grid.resize(g.nx * g.ny * sheets, ZERO);
        for (c, q) in charges.iter().zip(q) {
            grid[c.sheet * g.nx * g.ny + c.cell] += q;
        }
        coupling.apply(grid);
        charges
            .iter()
            .enumerate()
            .map(|(k, c)| grid[c.sheet * g.nx * g.ny + c.cell] + near.at(k, q))
            .collect()
    };

    let mut others: Vec<u32> = metal.nodes.iter().map(|n| n.net).collect();
    others.sort_unstable();
    others.dedup();
    let net_of = |c: &Charge| metal.nodes[c.node as usize].net;
    let mut picofarads = Vec::with_capacity(nets.len());
    let (mut steps, mut unsettled) = (0, 0.0_f64);
    let mut grid = Vec::new();
    // Two nets at a time, one in the real and one in the imaginary part. They don't mix.
    for pair in nets.chunks(2) {
        let is = |c: &Charge, k: usize| f64::from(u8::from(pair.get(k) == Some(&net_of(c))));
        let mut left: Vec<Complex64> = charges
            .iter()
            .map(|c| Complex64::new(is(c, 0), is(c, 1)))
            .collect();
        let wanted = left.clone();
        let dot = |a: &[Complex64], b: &[Complex64]| -> [f64; 2] {
            a.iter().zip(b).fold([0.0; 2], |s, (a, b)| {
                [s[0] + a.re * b.re, s[1] + a.im * b.im]
            })
        };
        let ratio = |a: [f64; 2], b: [f64; 2]| {
            [0, 1].map(|k| if b[k] > 1e-300 { a[k] / b[k] } else { 0.0 })
        };
        let each = |k: [f64; 2], v: &Complex64| Complex64::new(k[0] * v.re, k[1] * v.im);
        let mut q = vec![ZERO; charges.len()];
        let mut better = vec![ZERO; charges.len()];
        guess(&left, &mut better);
        let mut way = better.clone();
        let mut size = dot(&left, &better);
        let mut off = 1.0;
        for _ in 0..MOST_STEPS {
            let push = volts(&way, &mut grid);
            let k = ratio(size, dot(&way, &push));
            for (((q, r), w), p) in q.iter_mut().zip(&mut left).zip(&way).zip(&push) {
                *q += each(k, w);
                *r -= each(k, p);
            }
            guess(&left, &mut better);
            let next = dot(&left, &better);
            steps += 1;
            let shares = ratio(next, dot(&q, &wanted));
            off = shares[0].max(shares[1]);
            if off < accuracy * 0.1 {
                break;
            }
            let keep = ratio(next, size);
            size = next;
            for (w, z) in way.iter_mut().zip(&better) {
                *w = z + each(keep, w);
            }
        }
        unsettled = unsettled.max(off);
        let mut rows = [vec![0.0; others.len()], vec![0.0; others.len()]];
        for (c, q) in charges.iter().zip(&q) {
            if let Ok(at) = others.binary_search(&net_of(c)) {
                rows[0][at] += q.re;
                rows[1][at] += q.im;
            }
        }
        picofarads.extend(rows.into_iter().take(pair.len()));
    }
    Capacitance {
        nets: nets.to_vec(),
        others,
        picofarads,
        steps,
        unsettled,
    }
}

/// Of a small symmetric positive matrix, by elimination.
fn inverse(mut m: Vec<f64>, n: usize) -> Vec<f64> {
    let mut out = vec![0.0; n * n];
    for i in 0..n {
        out[i * n + i] = 1.0;
    }
    for k in 0..n {
        let pivot = 1.0 / m[k * n + k];
        for j in 0..n {
            m[k * n + j] *= pivot;
            out[k * n + j] *= pivot;
        }
        for i in (0..n).filter(|&i| i != k) {
            let f = m[i * n + k];
            for j in 0..n {
                m[i * n + j] -= f * m[k * n + j];
                out[i * n + j] -= f * out[k * n + j];
            }
        }
    }
    out
}
