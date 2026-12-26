//! A large system seen from a few places: `(A + s²·C)·x = b` with real and symmetric matrices.
//!
//! It is factored once, at one real `s`. A few solutions span what the places can see, and the modes
//! of that small system give the answer at every frequency (a Krylov subspace, as in PRIMA).

use crate::network::Network;
use crate::Complex64;

/// Vectors to look for, and how often each port is multiplied into the subspace for that.
const VECTORS: usize = 96;
const DEPTH: [usize; 2] = [5, 20];

/// A quadratic form over differences of unknowns.
#[derive(Debug, Default)]
pub(crate) struct Form {
    pub diagonal: Vec<f64>,
    pub pairs: Vec<(usize, usize, f64)>,
}

impl Form {
    pub fn new(size: usize) -> Self {
        Self {
            diagonal: vec![0.0; size],
            pairs: Vec::new(),
        }
    }

    /// `weight` times the square of a sum of unknowns with these signs.
    pub fn add(&mut self, terms: &[(Option<usize>, f64)], weight: f64) {
        for (i, &(a, sign_a)) in terms.iter().enumerate() {
            let Some(a) = a else { continue };
            self.diagonal[a] += weight;
            for &(b, sign_b) in &terms[..i] {
                match b {
                    Some(b) if a == b => self.diagonal[a] += 2.0 * weight * sign_a * sign_b,
                    Some(b) => self.pairs.push((a, b, weight * sign_a * sign_b)),
                    None => {}
                }
            }
        }
    }

    pub fn times(&self, x: &[f64]) -> Vec<f64> {
        let mut out: Vec<f64> = self.diagonal.iter().zip(x).map(|(d, x)| d * x).collect();
        for &(a, b, v) in &self.pairs {
            out[a] += v * x[b];
            out[b] += v * x[a];
        }
        out
    }
}

pub(crate) fn dot(a: &[f64], b: &[f64]) -> f64 {
    // In eight sums side by side, which a processor adds at once.
    let (long, short) = (a.chunks_exact(8), b.chunks_exact(8));
    let left: f64 = long
        .remainder()
        .iter()
        .zip(short.remainder())
        .map(|(a, b)| a * b)
        .sum();
    let mut sums = [0.0; 8];
    for (a, b) in long.zip(short) {
        for i in 0..8 {
            sums[i] += a[i] * b[i];
        }
    }
    left + sums.iter().sum::<f64>()
}

/// Solutions for currents in the ports, and for the charge that those move, and so on, made
/// perpendicular to each other.
pub(crate) fn subspace(network: &Network, charge: &Form, inputs: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let mut basis: Vec<Vec<f64>> = Vec::new();
    let mut block: Vec<Vec<f64>> = inputs.to_vec();
    let depth = VECTORS / inputs.len().max(1);
    for _ in 0..depth.clamp(DEPTH[0], DEPTH[1]) {
        let mut next = Vec::new();
        for two in block.chunks(2) {
            let last = two.len() - 1;
            let both: Vec<Complex64> = two[0]
                .iter()
                .zip(&two[last])
                .map(|(a, b)| Complex64::new(*a, *b))
                .collect();
            let x = network.solve_pair(&both);
            next.push(x.iter().map(|v| v.re).collect::<Vec<f64>>());
            if last == 1 {
                next.push(x.iter().map(|v| v.im).collect());
            }
        }
        block.clear();
        for mut v in next {
            let size = dot(&v, &v).sqrt();
            for _ in 0..2 {
                for b in &basis {
                    let by = dot(b, &v);
                    for (v, b) in v.iter_mut().zip(b) {
                        *v -= by * b;
                    }
                }
            }
            let left = dot(&v, &v).sqrt();
            // Nothing new in it.
            if left.total_cmp(&(1e-9 * size)).is_le() {
                continue;
            }
            for v in &mut v {
                *v /= left;
            }
            block.push(charge.times(&v));
            basis.push(v);
        }
    }
    basis
}

pub(crate) fn project(form: &Form, basis: &[Vec<f64>]) -> Vec<f64> {
    let n = basis.len();
    let mut out = vec![0.0; n * n];
    for (j, b) in basis.iter().enumerate() {
        let image = form.times(b);
        for i in 0..=j {
            let v = dot(&basis[i], &image);
            out[i * n + j] = v;
            out[j * n + i] = v;
        }
    }
    out
}

/// Vectors that make both forms diagonal, and the second one 1.
pub(crate) fn modes_of(stiffness: &[f64], charge: &[f64], n: usize) -> Option<Vec<Vec<f64>>> {
    // charge = L·Lᵀ
    let mut l = charge.to_vec();
    for j in 0..n {
        for k in 0..j {
            let by = l[j * n + k];
            for i in j..n {
                l[i * n + j] -= by * l[i * n + k];
            }
        }
        let pivot = l[j * n + j];
        if pivot.total_cmp(&0.0).is_le() {
            return None;
        }
        let root = pivot.sqrt();
        for i in j..n {
            l[i * n + j] /= root;
        }
    }
    // L⁻¹·stiffness·L⁻ᵀ, one side after the other.
    let forward = |m: &mut [f64]| {
        for c in 0..n {
            for i in 0..n {
                let known: f64 = (0..i).map(|k| l[i * n + k] * m[c * n + k]).sum();
                m[c * n + i] = (m[c * n + i] - known) / l[i * n + i];
            }
        }
    };
    let turned = |m: &[f64]| -> Vec<f64> { (0..n * n).map(|k| m[k % n * n + k / n]).collect() };
    let mut m = stiffness.to_vec();
    forward(&mut m);
    let mut m = turned(&m);
    forward(&mut m);
    let vectors = turn_until_diagonal(&mut m, n);
    Some(
        vectors
            .into_iter()
            .map(|mut v| {
                // L⁻ᵀ·v
                for i in (0..n).rev() {
                    let known: f64 = (i + 1..n).map(|k| l[k * n + i] * v[k]).sum();
                    v[i] = (v[i] - known) / l[i * n + i];
                }
                v
            })
            .collect(),
    )
}

/// Jacobi's method. Gives the vectors, one after the other.
fn turn_until_diagonal(m: &mut [f64], n: usize) -> Vec<Vec<f64>> {
    let mut vectors: Vec<Vec<f64>> = (0..n)
        .map(|i| (0..n).map(|j| f64::from(u8::from(i == j))).collect())
        .collect();
    for _ in 0..30 {
        let off: f64 = (0..n)
            .flat_map(|i| (0..i).map(move |j| (i, j)))
            .map(|(i, j)| m[i * n + j].powi(2))
            .sum();
        let all: f64 = m.iter().map(|v| v * v).sum();
        if off <= 1e-24 * all {
            break;
        }
        for p in 0..n {
            for q in p + 1..n {
                let (a, b, c) = (m[p * n + p], m[q * n + q], m[p * n + q]);
                if c.abs() <= 1e-15 * (a * b).abs().sqrt() {
                    continue;
                }
                let theta = (b - a) / (2.0 * c);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let cos = 1.0 / (t * t + 1.0).sqrt();
                let sin = t * cos;
                let turn = |x: &mut f64, y: &mut f64| {
                    let (a, b) = (*x, *y);
                    *x = cos * a - sin * b;
                    *y = sin * a + cos * b;
                };
                let (upper, lower) = m.split_at_mut(q * n);
                for (x, y) in upper[p * n..(p + 1) * n].iter_mut().zip(&mut lower[..n]) {
                    turn(x, y);
                }
                for row in m.chunks_exact_mut(n) {
                    let (left, right) = row.split_at_mut(q);
                    turn(&mut left[p], &mut right[0]);
                }
                let (upper, lower) = vectors.split_at_mut(q);
                for (x, y) in upper[p].iter_mut().zip(&mut lower[0]) {
                    turn(x, y);
                }
            }
        }
    }
    vectors
}
