//! A via through the planes of a board, over frequency.
//!
//! Around its axis everything is taken for round: the barrel, its pads, the openings in the planes, and
//! the ring of ground vias that the return current comes back by. What is left are waves in radius
//! and depth, which are solved on a grid without further assumptions. So a stub, a pad that is not
//! needed, a tight opening or a thick core count for what they are.
//!
//! The unknown is the current through the disc inside of each cell (the circulation of the magnetic
//! field). Units are ns, GHz, nH, nF and mm.

use std::f64::consts::PI;

use crate::modes::{dot, modes_of, project, subspace, Form};
use crate::network::Network;
use crate::ports::Matrix;
use crate::waves::Laminate;
use crate::{Complex64, Point};

/// Of the barrel, at each port. It decides only at rest.
const PORT_OHM: f64 = 5e-4;
const MU0: f64 = 0.4 * PI;
const EPS0: f64 = 8.854_187_8e-6;
/// Air above and below the board, in mm.
const AIR_MM: f64 = 1.5;
/// Cells across the smallest and the largest distances.
const FINEST_MM: f64 = 0.02;
const COARSEST_MM: f64 = 0.12;

/// A layer of copper at the via.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sheet {
    /// Of its middle.
    pub depth: f64,
    pub thickness: f64,
    /// Radius of the opening, if there is a plane.
    pub opening: Option<f64>,
    /// Radius of the pad, if the via has one here.
    pub pad: Option<f64>,
}

/// A via with what is around it.
#[derive(Debug, Clone, PartialEq)]
pub struct ViaShape {
    /// Of the barrel.
    pub radius: f64,
    /// From the first to the last sheet.
    pub sheets: Vec<Sheet>,
    /// How deep the barrel begins and ends.
    pub barrel: [f64; 2],
    /// Distance at which the return current changes between planes, see [`ring_of`].
    pub ring: f64,
    /// Sheets that a track comes to the via on.
    pub ports: Vec<usize>,
    pub laminate: Laminate,
}

/// Radius of a closed wall that is worth as much to the via as so many ground vias at a distance.
#[must_use]
pub fn ring_of(count: usize, away: f64, radius: f64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let n = count.max(1) as f64;
    away * (away / (n * radius)).max(1.0).powf(1.0 / n)
}

/// A via, ready for any frequency.
#[derive(Debug, Clone)]
pub struct Via {
    modes: Vec<Mode>,
    /// What charge on the barrel does to its voltage, in 1/nF.
    elastance: f64,
    laminate: Laminate,
}

#[derive(Debug, Clone)]
struct Mode {
    ports: [Vec<f64>; 2],
    stiffness: [f64; 2],
}

/// Lines from `low` to `high` through all of `marks`, closer together near them.
fn lines(low: f64, high: f64, marks: &[f64], finest: f64, coarsest: f64) -> Vec<f64> {
    let mut all: Vec<f64> = marks
        .iter()
        .copied()
        .filter(|m| *m > low + 1e-6 && *m < high - 1e-6)
        .chain([low, high])
        .collect();
    all.sort_by(f64::total_cmp);
    all.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    let mut out = vec![low];
    for w in all.windows(2) {
        // From both ends each cell is wider than the last.
        let half = (w[1] - w[0]) / 2.0;
        let mut steps = Vec::new();
        let (mut at, mut step) = (0.0, finest.min(half));
        while at < half - 1e-9 {
            at += step;
            steps.push(at);
            step = (step * 1.35).min(coarsest);
        }
        let stretch = half / at.max(1e-12);
        out.extend(steps.iter().map(|s| w[0] + s * stretch));
        out.extend(steps.iter().rev().skip(1).map(|s| w[1] - s * stretch));
        out.push(w[1]);
    }
    out
}

impl Via {
    /// None if a port has no plane next to it, or if the shape is no via.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn new(shape: &ViaShape, up_to_ghz: f64) -> Option<Self> {
        let (first, last) = (shape.sheets.first()?, shape.sheets.last()?);
        let board = [
            first.depth - first.thickness / 2.0,
            last.depth + last.thickness / 2.0,
        ];
        let widest = shape
            .sheets
            .iter()
            .flat_map(|s| [s.opening, s.pad])
            .flatten()
            .fold(shape.radius, f64::max);
        let ring = shape.ring.max(1.3 * widest);
        let mut marks: Vec<f64> = shape
            .sheets
            .iter()
            .flat_map(|s| {
                [
                    s.depth - s.thickness / 2.0,
                    s.depth,
                    s.depth + s.thickness / 2.0,
                ]
            })
            .collect();
        marks.extend(shape.barrel);
        marks.extend(board);
        let zs = lines(
            board[0] - AIR_MM,
            board[1] + AIR_MM,
            &marks,
            FINEST_MM,
            COARSEST_MM,
        );
        let mut marks: Vec<f64> = shape
            .sheets
            .iter()
            .flat_map(|s| [s.opening, s.pad])
            .flatten()
            .collect();
        marks.push(shape.radius);
        let rs = lines(0.0, ring, &marks, FINEST_MM, COARSEST_MM);
        let (columns, rows) = (rs.len() - 1, zs.len() - 1);
        let middle = |v: &[f64], i: usize| (v[i] + v[i + 1]) / 2.0;
        let is_metal = |r: f64, z: f64| {
            (r < shape.radius && z > shape.barrel[0] && z < shape.barrel[1])
                || shape.sheets.iter().any(|s| {
                    (z - s.depth).abs() < s.thickness / 2.0
                        && (s.opening.is_some_and(|o| r > o)
                            || s.pad.is_some_and(|p| {
                                r < p
                                    && s.depth > shape.barrel[0] - 1e-6
                                    && s.depth < shape.barrel[1] + 1e-6
                            }))
                })
        };
        let mut node = vec![None; columns * rows];
        let mut at: Vec<Point> = Vec::new();
        for k in 0..rows {
            for i in 0..columns {
                let p = [middle(&rs, i), middle(&zs, k)];
                if !is_metal(p[0], p[1]) {
                    node[k * columns + i] = Some(at.len());
                    at.push(p);
                }
            }
        }
        let node = |i: usize, k: usize| node[k * columns + i];
        let in_air = |z: f64| usize::from(z < board[0] || z > board[1]);
        let er = shape.laminate.permittivity;
        let mut stiff = [Form::new(at.len()), Form::new(at.len())];
        // 1/nF along an edge, from laminate and from air. An edge between both counts as either.
        let upright = |i: usize, k: usize| -> (usize, f64) {
            let air = in_air(middle(&zs, k));
            let inner = if i == 0 { 0.0 } else { middle(&rs, i - 1) };
            let area = PI * (middle(&rs, i).powi(2) - inner.powi(2));
            let e = if air == 1 { EPS0 } else { EPS0 * er };
            (air, (zs[k + 1] - zs[k]) / (e * area))
        };
        let level = |i: usize, k: usize| -> (usize, f64) {
            let (above, below) = (zs[k] - zs[k - 1], zs[k + 1] - zs[k]);
            let e = |air: usize| if air == 1 { EPS0 } else { EPS0 * er };
            let airs = [in_air(middle(&zs, k - 1)), in_air(middle(&zs, k))];
            let sum = (e(airs[0]) * above + e(airs[1]) * below) / 2.0;
            let r = middle(&rs, i);
            (
                airs[0].min(airs[1]),
                (rs[i + 1] - rs[i]) / (sum * 2.0 * PI * r),
            )
        };
        let mut flux = Form::new(at.len());
        for k in 0..rows {
            for i in 0..columns {
                let Some(n) = node(i, k) else { continue };
                let area = (rs[i + 1] - rs[i]) * (zs[k + 1] - zs[k]);
                flux.diagonal[n] = MU0 * area / (2.0 * PI * middle(&rs, i));
                let (air, w) = upright(i, k);
                if i == 0 {
                    // On the axis no current is inside.
                    stiff[air].add(&[(Some(n), 1.0)], w);
                } else if let Some(m) = node(i - 1, k) {
                    stiff[air].add(&[(Some(n), 1.0), (Some(m), -1.0)], w);
                }
                if k > 0 {
                    if let Some(m) = node(i, k - 1) {
                        let (air, w) = level(i, k);
                        stiff[air].add(&[(Some(n), 1.0), (Some(m), -1.0)], w);
                    }
                }
            }
        }

        // The way of a track from its plane to the barrel, as edges with the share of the current.
        let place = |v: &[f64], x: f64| {
            (0..v.len())
                .min_by(|&a, &b| (v[a] - x).abs().total_cmp(&(v[b] - x).abs()))
                .unwrap_or(0)
        };
        let count = shape.ports.len();
        let mut inputs = vec![[vec![0.0; at.len()], vec![0.0; at.len()]]; count];
        let mut own = std::collections::BTreeMap::new();
        let mut known: Vec<Vec<(bool, usize, usize, f64)>> = Vec::new();
        for &p in &shape.ports {
            let sheet = shape.sheets.get(p)?;
            let start = sheet.pad.unwrap_or(shape.radius).max(shape.radius);
            let plane = |q: usize| Some((shape.sheets[q], shape.sheets[q].opening?));
            let found = [
                (0..p).rev().find_map(plane),
                (p + 1..shape.sheets.len()).find_map(plane),
            ];
            let nearness = |f: Option<(Sheet, f64)>| {
                f.map_or(0.0, |(s, _)| 1.0 / (s.depth - sheet.depth).abs().max(0.01))
            };
            let total: f64 = found.iter().copied().map(nearness).sum();
            if total <= 0.0 {
                return None;
            }
            let row = place(&zs, sheet.depth);
            let mut edges = Vec::new();
            for f in found {
                let Some((plane, opening)) = f else { continue };
                let share = nearness(f) / total;
                let out = place(&rs, opening.max(start));
                for i in place(&rs, start)..out {
                    edges.push((false, i, row, share));
                }
                let to = plane.depth + (sheet.depth - plane.depth).signum() * plane.thickness / 2.0;
                let (a, b) = (row.min(place(&zs, to)), row.max(place(&zs, to)));
                // Down to the plane, or up to it.
                let sign = if plane.depth > sheet.depth { 1.0 } else { -1.0 };
                for k in a..b {
                    edges.push((true, out, k, sign * share));
                }
            }
            known.push(edges);
        }
        for (p, edges) in known.iter().enumerate() {
            for &(is_upright, i, k, share) in edges {
                if is_upright && (i == 0 || i >= columns) {
                    continue;
                }
                let ((air, w), pair) = if is_upright {
                    (upright(i, k), [node(i, k), node(i - 1, k)])
                } else {
                    (level(i, k), [node(i, k), node(i, k - 1)])
                };
                // Along metal there is no voltage.
                let [Some(a), Some(b)] = pair else { continue };
                // Around the axis, upright edges and level ones turn against each other.
                let turn = if is_upright { -share } else { share };
                inputs[p][air][a] += w * turn;
                inputs[p][air][b] -= w * turn;
                for (q, others) in known.iter().enumerate() {
                    let same: f64 = others
                        .iter()
                        .filter(|o| o.0 == is_upright && o.1 == i && o.2 == k)
                        .map(|o| o.3)
                        .sum();
                    *own.entry((p, q)).or_insert(0.0) += w * share * same;
                }
            }
        }

        let shift = 2.0 * PI * up_to_ghz;
        let mut whole = Form::new(at.len());
        for (form, by) in [(&stiff[0], 1.0), (&stiff[1], 1.0), (&flux, shift * shift)] {
            for (sum, d) in whole.diagonal.iter_mut().zip(&form.diagonal) {
                *sum += by * d;
            }
            whole
                .pairs
                .extend(form.pairs.iter().map(|&(a, b, v)| (a, b, by * v)));
        }
        let network = Network::grounded(&at, &whole.diagonal, &whole.pairs);
        let both: Vec<Vec<f64>> = inputs
            .iter()
            .map(|[a, b]| a.iter().zip(b).map(|(a, b)| a + b).collect())
            .collect();
        let basis = subspace(&network, &flux, &both);
        let n = basis.len();
        let small = stiff.each_ref().map(|f| project(f, &basis));
        let sum: Vec<f64> = small[0].iter().zip(&small[1]).map(|(a, b)| a + b).collect();
        let vectors = modes_of(&sum, &project(&flux, &basis), n)?;
        let seen: Vec<[Vec<f64>; 2]> = inputs
            .iter()
            .map(|p| {
                p.each_ref()
                    .map(|input| basis.iter().map(|b| dot(b, input)).collect())
            })
            .collect();
        let modes: Vec<Mode> = vectors
            .iter()
            .map(|v| Mode {
                ports: [0, 1].map(|air| seen.iter().map(|p| dot(&p[air], v)).collect()),
                stiffness: [0, 1].map(|air| {
                    (0..n)
                        .map(|i| v[i] * dot(&small[air][i * n..(i + 1) * n], v))
                        .sum()
                }),
            })
            // Currents in circles, which no port sees.
            .filter(|m: &Mode| m.stiffness[0] + m.stiffness[1] > 1.0)
            .collect();
        // At rest the barrel has one voltage, so all ports see the same. The mean takes out what
        // rounding makes of it, which would hide the small inductance between them.
        #[allow(clippy::cast_precision_loss)]
        let elastance = (0..count * count)
            .map(|k| {
                let (i, j) = (k / count, k % count);
                let bent: f64 = modes
                    .iter()
                    .map(|m| {
                        let port = |p: usize| m.ports[0][p] + m.ports[1][p];
                        port(i) * port(j) / (m.stiffness[0] + m.stiffness[1])
                    })
                    .sum();
                own.get(&(i, j)).copied().unwrap_or(0.0) - bent
            })
            .sum::<f64>()
            / (count * count) as f64;
        Some(Self {
            modes,
            elastance,
            laminate: shape.laminate,
        })
    }

    /// The impedance matrix of the ports at a frequency, `s` in 1/ns, in ohm.
    /// The same with its ports in the other order.
    #[must_use]
    pub fn turned(&self) -> Self {
        let mut out = self.clone();
        for ports in out.modes.iter_mut().flat_map(|m| &mut m.ports) {
            ports.reverse();
        }
        out
    }

    #[must_use]
    pub fn impedance(&self, s: Complex64) -> Matrix {
        let still = self.weights(s)[0] * self.elastance / s;
        let along = self.along(s);
        Matrix::of(along.size(), |i, j| along[(i, j)] + still)
    }

    /// The inverse of [`Self::impedance`], also close to rest, where all ports have nearly the same
    /// voltage and rounding would hide what is between them.
    #[must_use]
    pub fn admittance(&self, s: Complex64) -> Option<Matrix> {
        let along = self.along(s);
        let n = along.size();
        let between = along.plus(&Matrix::identity(n), PORT_OHM).inverse()?;
        let to: Vec<Complex64> = (0..n)
            .map(|i| (0..n).map(|j| between[(i, j)]).sum())
            .collect();
        let all: Complex64 = to.iter().sum();
        let charge = s / (self.weights(s)[0] * self.elastance);
        Some(Matrix::of(n, |i, j| {
            between[(i, j)] - to[i] * to[j] / (charge + all)
        }))
    }

    /// Permittivity makes the laminate stiffer or softer than it was taken for. Air stays as it is.
    fn weights(&self, s: Complex64) -> [Complex64; 2] {
        let soft = (self.laminate.at(s) / self.laminate.permittivity).inv();
        [soft, Complex64::new(1.0, 0.0)]
    }

    /// What currents along the barrel add to the voltage that it has at rest.
    fn along(&self, s: Complex64) -> Matrix {
        let by = self.weights(s);
        let n = self.modes.first().map_or(0, |m| m.ports[0].len());
        let mut out = Matrix::zero(n);
        for m in &self.modes {
            let stiffness = by[0] * m.stiffness[0] + by[1] * m.stiffness[1];
            // `1/(k + s²)` less what it is at rest.
            let answer = s / (stiffness * (stiffness + s * s));
            let seen: Vec<Complex64> = (0..n)
                .map(|p| by[0] * m.ports[0][p] + by[1] * m.ports[1][p])
                .collect();
            for i in 0..n {
                for j in 0..n {
                    out[(i, j)] += seen[i] * seen[j] * answer;
                }
            }
        }
        out
    }
}
