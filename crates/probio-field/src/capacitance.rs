//! Capacitance between the nets of a board.
//!
//! Charge sits on every piece of copper so that all copper of a net has one voltage. The laminate is
//! a slab with air on both sides, which mirrors every charge at its two faces, again and again.
//! Solder mask is left out; it adds a few percent to traces on the outside.

use std::collections::HashMap;

use crate::convolution::Convolution;
use crate::kernel::{mean_inverse, mean_inverse_of_two};
use crate::raster::{Conductors, Node, FINE};
use crate::{threads, Complex64, Point};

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
    /// Whether the charges came to rest. If not, none of the figures mean anything.
    #[must_use]
    pub fn is_settled(&self) -> bool {
        self.unsettled < 0.05 && self.picofarads.iter().flatten().all(|c| c.is_finite())
    }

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

/// Copper in a cell: its middle in cells, and its sides.
type Look = (Point, Point);
/// A kind of two sheets, how many cells apart, what is in both, and the gaps of a cell with itself.
type Wanted = (usize, Point, Look, Look, u32);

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
        // Of the small squares that a cell is drawn with, copper of this net has some in its rectangle.
        // Any two of them are the same one more often than if they were anywhere: in 1024ths.
        let fine = h / FINE as f64;
        #[allow(clippy::cast_sign_loss)]
        let gaps = |n: &Node| -> u32 {
            let of = |share: f64| 1.0 / (share * (FINE * FINE) as f64);
            let even = of(n.sides[0] * n.sides[1]);
            (1024.0 * (of(n.fill) - even)).round().max(0.0) as u32
        };
        // Two sheets matter by how far the close images are from each other, not by which they are.
        // On a board of many layers most pairs are alike.
        let mut apart: Vec<Vec<(f64, f64)>> = Vec::new();
        let mut alike = HashMap::new();
        let sheets = depths.len();
        let kinds: Vec<usize> = (0..sheets * sheets)
            .map(|k| {
                let close: Vec<(f64, f64)> = images[k / sheets]
                    .iter()
                    .map(|(z, weight)| ((z - depths[k % sheets]).abs(), *weight))
                    .filter(|(z, w)| *z < 2.0 * h && w.abs() > 1e-3)
                    .collect();
                let nanometres = |v: f64| (v * 1e6).round() as i64;
                let key: Vec<[i64; 2]> = close
                    .iter()
                    .map(|&(z, w)| [nanometres(z), nanometres(w)])
                    .collect();
                *alike.entry(key).or_insert_with(|| {
                    apart.push(close);
                    apart.len() - 1
                })
            })
            .collect();
        let mut known = HashMap::new();
        let mut wanted: Vec<Wanted> = Vec::new();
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
                                let kind = kinds[c.sheet * depths.len() + sheet];
                                // Seen from the other one, it is the same again.
                                let there = (dx as i8, dy as i8, look(a), look(b));
                                let back = (-dx as i8, -dy as i8, look(b), look(a));
                                let holes = if m == c.node as usize { gaps(a) } else { 0 };
                                let key = (kind, there.min(back), holes);
                                let at = *known.entry(key).or_insert_with(|| {
                                    wanted.push((kind, [dx, dy], shape(a), shape(b), holes));
                                    u32::try_from(wanted.len() - 1).unwrap_or(u32::MAX)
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
        // On a coarse grid hardly two cells are alike, and these integrals are most of the work.
        let wrong = |(kind, [dx, dy], (ma, sa), (mb, sb), holes): &Wanted| -> f64 {
            let one = |&(z, weight): &(f64, f64)| {
                let (rx, ry) = (dx + mb[0] - ma[0], dy + mb[1] - ma[1]);
                let real = mean_inverse_of_two(rx * h, ry * h, z, *sa, *sb);
                // Copper with gaps is closer to itself than if it were spread out evenly. Without
                // this, two nets that wind around each other in one cell would be one and the same.
                let lumps = match holes {
                    0 => 0.0,
                    n => f64::from(*n) / 1024.0 * mean_inverse(0.0, 0.0, z, fine, fine),
                };
                weight * (real + lumps - mean_inverse(dx * h, dy * h, z, h, h))
            };
            scale * apart[*kind].iter().map(one).sum::<f64>()
        };
        near.values = vec![0.0; wanted.len()];
        let size = wanted.len().div_ceil(threads()).max(256);
        std::thread::scope(|s| {
            for (values, wanted) in near.values.chunks_mut(size).zip(wanted.chunks(size)) {
                let wrong = &wrong;
                s.spawn(move || {
                    for (v, w) in values.iter_mut().zip(wanted) {
                        *v = wrong(w);
                    }
                });
            }
        });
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

/// Potential of a charged square and its images, at the squares of another sheet.
///
/// Most images are so far above or below that only the distance sideways counts, and that smoothly.
/// They are added up once for places along a line, and read off between those.
struct Potential {
    pitch: f64,
    near: Vec<(f64, f64)>,
    /// Of the rest, at 0, 1, 2… steps sideways.
    far: Vec<f64>,
}

impl Potential {
    const STEPS_PER_CELL: f64 = 2.0;
    /// In cells. From here on, `mean_inverse` is the same in all directions too.
    const FAR: f64 = 8.0;

    /// `images` with their distance from the other sheet, and up to how far sideways it is asked for.
    fn new(images: &[(f64, f64)], pitch: f64, reach: f64) -> Self {
        let (far, near): (Vec<_>, Vec<_>) = images
            .iter()
            .partition(|(z, _)| z.abs() > Self::FAR * pitch);
        let step = pitch / Self::STEPS_PER_CELL;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let count = (reach / step).ceil() as usize + 4;
        let far = (0..count)
            .map(|n| Self::sum(&far, n as f64 * step, 0.0, pitch))
            .collect();
        Self { pitch, near, far }
    }

    fn sum(images: &[(f64, f64)], x: f64, y: f64, pitch: f64) -> f64 {
        images
            .iter()
            .map(|&(z, weight)| weight * mean_inverse(x, y, z, pitch, pitch))
            .sum()
    }

    fn at(&self, x: f64, y: f64) -> f64 {
        // Through the six places around it. The other side of 0 is the same again.
        let s = (x * x + y * y).sqrt() / self.pitch * Self::STEPS_PER_CELL;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let first = s as usize;
        let t = s - first as f64;
        let [a, b, c, d, e, f] = [t + 2.0, t + 1.0, t, t - 1.0, t - 2.0, t - 3.0];
        let share = [
            -b * c * d * e * f / 120.0,
            a * c * d * e * f / 24.0,
            -a * b * d * e * f / 12.0,
            a * b * c * e * f / 12.0,
            -a * b * c * d * f / 24.0,
            a * b * c * d * e / 120.0,
        ];
        let far: f64 = share
            .iter()
            .enumerate()
            .map(|(k, share)| share * self.far[(first + k).abs_diff(2)])
            .sum();
        far + Self::sum(&self.near, x, y, self.pitch)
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
    let reach = (g.nx as f64).hypot(g.ny as f64) * h;
    let potentials: Vec<Potential> = pairs
        .iter()
        .map(|&(a, b)| {
            let away: Vec<(f64, f64)> = images[a].iter().map(|i| (i.0 - depths[b], i.1)).collect();
            Potential::new(&away, h, reach)
        })
        .collect();
    let coupling = Convolution::new((g.nx, g.ny), sheets, which, pairs.len(), &|k, i, j| {
        scale * potentials[k].at(i as f64 * h, j as f64 * h)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_images_can_be_read_off_a_line() {
        let laminate = Laminate {
            top: 0.0,
            bottom: 1.6,
            permittivity: 4.4,
        };
        for pitch in [0.02, 0.1, 0.35, 1.0] {
            for (z, other) in [(0.0, 0.0), (0.0, 1.6), (0.2, 1.1), (0.8, 0.835)] {
                let images: Vec<(f64, f64)> = laminate
                    .images(z)
                    .iter()
                    .map(|i| (i.0 - other, i.1))
                    .collect();
                let (nx, ny) = (90, 40);
                let reach = pitch * f64::from(nx).hypot(f64::from(ny));
                let quick = Potential::new(&images, pitch, reach);
                for i in 0..nx {
                    for j in 0..ny {
                        let (x, y) = (f64::from(i) * pitch, f64::from(j) * pitch);
                        let want = Potential::sum(&images, x, y, pitch);
                        let got = quick.at(x, y);
                        assert!(
                            (got - want).abs() < 1e-6 * want,
                            "{pitch} {z} {other} {i} {j}: {got} {want}"
                        );
                    }
                }
            }
        }
    }
}
