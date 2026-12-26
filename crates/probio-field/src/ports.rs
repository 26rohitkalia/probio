//! Linear networks over frequency: lines, parts and what joins them, and their answer in time.
//!
//! Everything that a signal passes becomes an admittance between nodes. Nodes that touch are the
//! same, so branches, resistors and coupled lines need no special treatment. Frequencies are
//! complex, `s = σ + jω` in 1/ns, which makes the way back to time exact for causal networks.
//! Units: V, A, ohm, siemens, ns, GHz, nH, nF (so that `s·L` is in ohm and `s·C` in siemens).

use std::f64::consts::{PI, TAU};

use rustfft::FftPlanner;

use crate::{threads, Complex64};

const ZERO: Complex64 = Complex64::new(0.0, 0.0);
const ONE: Complex64 = Complex64::new(1.0, 0.0);

/// A small square matrix.
#[derive(Debug, Clone, PartialEq)]
pub struct Matrix {
    n: usize,
    v: Values,
}

/// Up to this size a matrix has its values in itself. Millions of them are made for one waveform.
const SMALL: usize = 4;

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
enum Values {
    Small([Complex64; SMALL * SMALL], usize),
    Large(Vec<Complex64>),
}

impl std::ops::Deref for Values {
    type Target = [Complex64];
    fn deref(&self) -> &[Complex64] {
        match self {
            Self::Small(v, count) => &v[..*count],
            Self::Large(v) => v,
        }
    }
}

impl std::ops::DerefMut for Values {
    fn deref_mut(&mut self) -> &mut [Complex64] {
        match self {
            Self::Small(v, count) => &mut v[..*count],
            Self::Large(v) => v,
        }
    }
}

impl PartialEq for Values {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl std::ops::Index<(usize, usize)> for Matrix {
    type Output = Complex64;
    fn index(&self, (i, j): (usize, usize)) -> &Complex64 {
        &self.v[i * self.n + j]
    }
}

impl std::ops::IndexMut<(usize, usize)> for Matrix {
    fn index_mut(&mut self, (i, j): (usize, usize)) -> &mut Complex64 {
        &mut self.v[i * self.n + j]
    }
}

impl Matrix {
    #[must_use]
    pub fn zero(n: usize) -> Self {
        Self {
            n,
            v: if n <= SMALL {
                Values::Small([ZERO; SMALL * SMALL], n * n)
            } else {
                Values::Large(vec![ZERO; n * n])
            },
        }
    }

    #[must_use]
    pub fn identity(n: usize) -> Self {
        Self::of(n, |i, j| if i == j { ONE } else { ZERO })
    }

    pub fn of(n: usize, mut value: impl FnMut(usize, usize) -> Complex64) -> Self {
        let mut m = Self::zero(n);
        for i in 0..n {
            for j in 0..n {
                m[(i, j)] = value(i, j);
            }
        }
        m
    }

    #[must_use]
    pub const fn size(&self) -> usize {
        self.n
    }

    #[must_use]
    pub fn times(&self, other: &Self) -> Self {
        let n = self.n;
        let mut out = Self::zero(n);
        for i in 0..n {
            for k in 0..n {
                let by = self[(i, k)];
                if by == ZERO {
                    continue;
                }
                for j in 0..n {
                    out[(i, j)] += by * other[(k, j)];
                }
            }
        }
        out
    }

    #[must_use]
    pub fn plus(&self, other: &Self, by: f64) -> Self {
        Self::of(self.n, |i, j| self[(i, j)] + other[(i, j)] * by)
    }

    /// `self⁻¹ · right`, or None if there is no inverse.
    #[must_use]
    pub fn solve(&self, right: &Self) -> Option<Self> {
        let n = self.n;
        let mut m = self.clone();
        let mut x = right.clone();
        for k in 0..n {
            let best =
                (k..n).max_by(|&a, &b| m[(a, k)].norm_sqr().total_cmp(&m[(b, k)].norm_sqr()))?;
            let size = m[(best, k)].norm_sqr();
            if !size.is_finite() || size < 1e-280 {
                return None;
            }
            if best != k {
                for j in 0..n {
                    m.v.swap(k * n + j, best * n + j);
                    x.v.swap(k * n + j, best * n + j);
                }
            }
            let pivot = m[(k, k)].inv();
            for i in 0..n {
                let by = m[(i, k)] * pivot;
                if i == k || by == ZERO {
                    continue;
                }
                for j in k..n {
                    let above = m[(k, j)];
                    m[(i, j)] -= by * above;
                }
                for j in 0..n {
                    let above = x[(k, j)];
                    x[(i, j)] -= by * above;
                }
            }
        }
        for i in 0..n {
            let pivot = m[(i, i)].inv();
            for j in 0..n {
                x[(i, j)] *= pivot;
            }
        }
        Some(x)
    }

    #[must_use]
    pub fn inverse(&self) -> Option<Self> {
        self.solve(&Self::identity(self.n))
    }

    /// The largest factor by which it can lengthen a vector.
    #[must_use]
    pub fn gain(&self) -> f64 {
        let n = self.n;
        // Squares of it settle on the largest singular value.
        let mut square = Self::of(n, |i, j| {
            (0..n).map(|k| self[(k, i)].conj() * self[(k, j)]).sum()
        });
        let mut log = 0.0;
        let mut weight = 1.0;
        for _ in 0..24 {
            let size = square.v.iter().map(|v| v.norm()).fold(0.0, f64::max);
            if size.total_cmp(&0.0).is_le() {
                return 0.0;
            }
            log += weight * size.ln();
            weight /= 2.0;
            for v in square.v.iter_mut() {
                *v /= size;
            }
            square = square.times(&square);
        }
        (log / 2.0).exp()
    }
}

/// What waves in lines of `ohm` do at the ports of a network with this impedance matrix.
#[must_use]
pub fn scattering_of_z(z: &Matrix, ohm: f64) -> Option<Matrix> {
    let unit = Matrix::identity(z.size());
    // (Z + R)⁻¹ and (Z − R) commute.
    z.plus(&unit, ohm).solve(&z.plus(&unit, -ohm))
}

/// The same from an admittance matrix.
#[must_use]
pub fn scattering_of_y(y: &Matrix, ohm: f64) -> Option<Matrix> {
    let unit = Matrix::identity(y.size());
    let y = Matrix::of(y.size(), |i, j| y[(i, j)] * ohm);
    unit.plus(&y, 1.0).solve(&unit.plus(&y, -1.0))
}

/// The admittance matrix of a network that is known by its scattering in lines of `ohm`.
#[must_use]
pub fn admittance_of_s(s: &Matrix, ohm: f64) -> Option<Matrix> {
    let unit = Matrix::identity(s.size());
    let y = unit.plus(s, 1.0).solve(&unit.plus(s, -1.0))?;
    Some(Matrix::of(s.size(), |i, j| y[(i, j)] / ohm))
}

/// Admittance matrix of parallel lines of some length. `z` and `y` are for each mm of it. Ports are
/// the starts of all lines, then their ends.
#[must_use]
pub fn line(z: &Matrix, y: &Matrix, mm: f64) -> Option<Matrix> {
    let n = z.size();
    // d/dx [V, I] = −[[0, Z], [Y, 0]]·[V, I]. Its exponential: a series over a short piece, doubled.
    if n == 1 {
        // One conductor has it in closed form.
        let (z, y) = (z[(0, 0)], y[(0, 0)]);
        let rate = (z * y).sqrt();
        let turn = (rate * mm).sinh();
        if !turn.is_finite() || turn.norm_sqr() < 1e-280 {
            return None;
        }
        let own = y / rate / turn;
        let near = own * (rate * mm).cosh();
        return Some(Matrix::of(2, |i, j| if i == j { near } else { -own }));
    }
    let size = |m: &Matrix| -> f64 {
        (0..n)
            .map(|i| (0..n).map(|j| m[(i, j)].norm()).sum::<f64>())
            .fold(0.0, f64::max)
    };
    let turn = mm * (size(z) * size(y)).sqrt();
    if !turn.is_finite() || turn.total_cmp(&0.0).is_le() {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let doublings = (turn / 0.25).log2().ceil().clamp(0.0, 40.0) as i32;
    let short = mm / 2.0_f64.powi(doublings);
    // Volts and amperes of about the same size keep it accurate.
    let level = (size(z) / size(y)).sqrt();
    let step = Matrix::of(2 * n, |i, j| match (i < n, j < n) {
        (true, false) => -z[(i, j - n)] * short / level,
        (false, true) => -y[(i - n, j)] * short * level,
        _ => ZERO,
    });
    let mut chain = Matrix::identity(2 * n);
    let mut term = chain.clone();
    for k in 1..=12 {
        term = term.times(&step);
        for v in term.v.iter_mut() {
            *v /= f64::from(k);
        }
        chain = chain.plus(&term, 1.0);
    }
    for _ in 0..doublings {
        chain = chain.times(&chain);
    }
    // [V₂, I₂] = [[a, b], [c, d]]·[V₁, I₁], with I₂ out of the end.
    let part = |i0: usize, j0: usize| Matrix::of(n, |i, j| chain[(i0 + i, j0 + j)]);
    let (a, b, c, d) = (part(0, 0), part(0, n), part(n, 0), part(n, n));
    // I₁ = b⁻¹(V₂ − a·V₁), and into the end −I₂ = −c·V₁ − d·I₁.
    let from_end = b.inverse()?;
    let from_start = from_end.times(&a);
    let (ds, de) = (d.times(&from_start), d.times(&from_end));
    Some(Matrix::of(2 * n, |i, j| {
        let v = match (i < n, j < n) {
            (true, true) => -from_start[(i, j)],
            (true, false) => from_end[(i, j - n)],
            (false, true) => ds[(i - n, j)] - c[(i - n, j)],
            (false, false) => -de[(i - n, j - n)],
        };
        v / level
    }))
}

/// Admittances between nodes at one frequency. Node numbers start at 0, and None is ground.
#[derive(Debug, Clone)]
pub struct Circuit {
    y: Matrix,
}

impl Circuit {
    #[must_use]
    pub fn new(nodes: usize) -> Self {
        Self {
            y: Matrix::zero(nodes),
        }
    }

    /// A part with a port to ground at each of these nodes.
    pub fn add(&mut self, part: &Matrix, at: &[usize]) {
        for (i, &a) in at.iter().enumerate() {
            for (j, &b) in at.iter().enumerate() {
                self.y[(a, b)] += part[(i, j)];
            }
        }
    }

    /// An admittance from one node to another or to ground.
    pub fn join(&mut self, a: usize, b: Option<usize>, siemens: Complex64) {
        self.y[(a, a)] += siemens;
        if let Some(b) = b {
            self.y[(b, b)] += siemens;
            self.y[(a, b)] -= siemens;
            self.y[(b, a)] -= siemens;
        }
    }

    /// Voltages on all nodes for one ampere into each of `into` in turn.
    #[must_use]
    pub fn volts(mut self, into: &[usize]) -> Option<Vec<Vec<Complex64>>> {
        let n = self.y.n;
        let m = &mut self.y.v;
        let mut out = vec![vec![ZERO; n]; into.len()];
        for (x, &k) in out.iter_mut().zip(into) {
            x[k] = ONE;
        }
        // Passive admittances need no exchange of rows, and few of them are there at all.
        let mut used = Vec::with_capacity(n);
        for k in 0..n {
            let pivot = m[k * n + k];
            if !pivot.is_finite() || pivot.norm_sqr() < 1e-280 {
                return None;
            }
            let pivot = pivot.inv();
            used.clear();
            used.extend((k + 1..n).filter(|&j| m[k * n + j] != ZERO));
            for i in k + 1..n {
                if m[i * n + k] == ZERO {
                    continue;
                }
                let by = m[i * n + k] * pivot;
                for &j in &used {
                    let above = m[k * n + j];
                    m[i * n + j] -= by * above;
                }
                for x in &mut out {
                    let above = x[k];
                    x[i] -= by * above;
                }
            }
        }
        for x in &mut out {
            for k in (0..n).rev() {
                let known: Complex64 = (k + 1..n)
                    .filter(|&j| m[k * n + j] != ZERO)
                    .map(|j| m[k * n + j] * x[j])
                    .sum();
                x[k] = (x[k] - known) / m[k * n + k];
            }
        }
        Some(out)
    }

    /// The impedance matrix between ground and some of the nodes.
    #[must_use]
    pub fn seen_from(self, ports: &[usize]) -> Option<Matrix> {
        let volts = self.volts(ports)?;
        Some(Matrix::of(ports.len(), |i, j| volts[j][ports[i]]))
    }
}

/// An edge from 0 to 1 along half a cosine, and what is wanted of the answers to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edge {
    /// From 0 to 100 %, in ns.
    pub ramp_ns: f64,
    /// Length of the answers.
    pub until_ns: f64,
}

impl Edge {
    /// Its transform.
    fn at(&self, s: Complex64) -> Complex64 {
        let w = PI / self.ramp_ns;
        ((-s * self.ramp_ns).exp() + 1.0) * 0.5 * (s.inv() - s / (s * s + w * w))
    }

    fn value(&self, ns: f64) -> f64 {
        0.5 - 0.5 * (PI * (ns / self.ramp_ns).clamp(0.0, 1.0)).cos()
    }

    /// What comes out of a network, for each of its transfer functions: time step in ns and values.
    ///
    /// `transfer` gives them at one complex frequency. None if the network has no solution.
    pub fn through<const N: usize>(
        &self,
        transfer: impl Fn(Complex64) -> Option<[Complex64; N]> + Sync,
    ) -> Option<(f64, [Vec<f64>; N])> {
        let (dt, all) = self.through_all(|s| transfer(s).map(|v| v.to_vec()))?;
        Some((dt, all.try_into().ok()?))
    }

    /// The same for as many functions as `transfer` gives, which has to be the same number each time.
    pub fn through_all(
        &self,
        transfer: impl Fn(Complex64) -> Option<Vec<Complex64>> + Sync,
    ) -> Option<(f64, Vec<Vec<f64>>)> {
        // Twice as long as asked for, because what is left at the end comes in again at the start.
        // The real part of the frequency damps that.
        let span = 2.0 * self.until_ns;
        let damp = 4.0 / span;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let highest = (span * 5.0 / self.ramp_ns).ceil().clamp(32.0, 16_384.0) as usize;
        let n = (4 * highest).next_power_of_two();
        // Where each settles is taken out, so that the rest fades.
        let settled: Vec<f64> = transfer(Complex64::new(1e-9 / span, 0.0))?
            .iter()
            .map(|v| v.re)
            .collect();
        #[allow(clippy::cast_precision_loss)]
        let one = |k: usize| -> Option<Vec<Complex64>> {
            let s = Complex64::new(damp, TAU * k as f64 / span);
            let values = transfer(s)?;
            let input = self.at(s);
            // The highest third fades out.
            let high = (3.0 * k as f64 / highest as f64 - 2.0).clamp(0.0, 1.0);
            let fade = 0.5 + 0.5 * (PI * high).cos();
            let pairs = values.into_iter().zip(&settled);
            Some(pairs.map(|(v, end)| (v - end) * input * fade).collect())
        };
        let lanes = threads();
        let found: Vec<Option<Vec<Vec<Complex64>>>> = std::thread::scope(|scope| {
            let one = &one;
            let work: Vec<_> = (0..lanes)
                .map(|lane| scope.spawn(move || (lane..highest).step_by(lanes).map(one).collect()))
                .collect();
            work.into_iter().map(|w| w.join().ok().flatten()).collect()
        });
        let found: Option<Vec<Vec<Vec<Complex64>>>> = found.into_iter().collect();
        let found = found?;
        let back = FftPlanner::new().plan_fft_inverse(n);
        #[allow(clippy::cast_precision_loss)]
        let dt = span / n as f64;
        let one = |which: usize| {
            let mut bins = vec![ZERO; n];
            for (k, bin) in bins.iter_mut().enumerate().take(highest) {
                *bin = found[k % lanes][k / lanes][which] * if k == 0 { 0.5 } else { 1.0 };
            }
            back.process(&mut bins);
            let end = settled[which];
            #[allow(clippy::cast_precision_loss)]
            bins.iter()
                .take(n / 2 + 1)
                .enumerate()
                .map(|(i, v)| {
                    let t = i as f64 * dt;
                    2.0 / span * (damp * t).exp() * v.re + end * self.value(t)
                })
                .collect()
        };
        Some((dt, (0..settled.len()).map(one).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 50 Ω, 6 ns/m, with this resistance in ohm/mm.
    fn plain(s: Complex64, ohm: f64) -> (Matrix, Matrix) {
        let (l, c) = (0.3, 0.12e-3);
        (
            Matrix::of(1, |_, _| s * l + ohm),
            Matrix::of(1, |_, _| s * c),
        )
    }

    #[test]
    fn a_line_has_its_closed_form() {
        for (ghz, mm) in [(0.001, 1.0), (1.0, 100.0), (3.0, 700.0), (20.0, 300.0)] {
            let s = Complex64::new(0.0, TAU * ghz);
            let (z, y) = plain(s, 0.05);
            let m = line(&z, &y, mm).unwrap();
            // Two beside each other are solved another way. Without coupling they are the same line twice.
            let both = |m: &Matrix| Matrix::of(2, |i, j| if i == j { m[(0, 0)] } else { ZERO });
            let two = line(&both(&z), &both(&y), mm).unwrap();
            for (i, j) in [(0, 0), (0, 2), (2, 0), (2, 2)] {
                let off = (two[(i, j)] - m[(i / 2, j / 2)]).norm() / m[(0, 0)].norm();
                assert!(off < 1e-9, "{ghz} GHz, {mm} mm: {off}");
            }
            let gamma = (z[(0, 0)] * y[(0, 0)]).sqrt();
            let own = (y[(0, 0)] / z[(0, 0)]).sqrt();
            let start = own / (gamma * mm).tanh();
            let across = -own / (gamma * mm).sinh();
            for (at, want) in [
                ((0, 0), start),
                ((1, 1), start),
                ((0, 1), across),
                ((1, 0), across),
            ] {
                let off = (m[at] - want).norm() / start.norm();
                assert!(off < 1e-9, "{ghz} GHz, {mm} mm: {off}");
            }
        }
    }

    #[test]
    fn coupled_lines_are_reciprocal_and_passive() {
        for ghz in [0.01, 0.7, 5.0, 25.0] {
            let s = Complex64::new(0.0, TAU * ghz);
            let z = Matrix::of(2, |i, j| if i == j { s * 0.35 + 0.02 } else { s * 0.09 });
            let y = Matrix::of(2, |i, j| {
                if i == j {
                    s * 1.3e-4 + 1e-6
                } else {
                    s * -2.5e-5
                }
            });
            let m = line(&z, &y, 80.0).unwrap();
            for i in 0..4 {
                for j in 0..i {
                    assert!((m[(i, j)] - m[(j, i)]).norm() < 1e-9 * m[(i, i)].norm());
                }
            }
            let waves = scattering_of_y(&m, 50.0).unwrap();
            assert!(waves.gain() < 1.0 && waves.gain() > 0.3, "{}", waves.gain());
            let back = admittance_of_s(&waves, 50.0).unwrap();
            assert!(back.plus(&m, -1.0).gain() < 1e-8 * m.gain());
        }
    }

    #[test]
    fn pieces_make_a_whole() {
        let s = Complex64::new(0.0, TAU * 2.0);
        let (z, y) = plain(s, 0.01);
        let mut circuit = Circuit::new(4);
        for (k, mm) in [30.0, 50.0, 20.0].into_iter().enumerate() {
            circuit.add(&line(&z, &y, mm).unwrap(), &[k, k + 1]);
        }
        let pieces = circuit.seen_from(&[0, 3]).unwrap();
        let whole = line(&z, &y, 100.0).unwrap().inverse().unwrap();
        assert!(pieces.plus(&whole, -1.0).gain() < 1e-8 * whole.gain());
        let waves = scattering_of_z(&whole, 50.0).unwrap();
        assert!((waves[(0, 1)].norm() - (-0.01_f64 * 100.0 / 100.0).exp()).abs() < 1e-3);
    }

    #[test]
    fn answers_in_time_are_known_ones() {
        // A resistor and a capacitor of 1 ns, far slower than the edge.
        let edge = Edge {
            ramp_ns: 0.02,
            until_ns: 6.0,
        };
        let (dt, [v]) = edge.through(|s| Some([(s + 1.0).inv()])).unwrap();
        for ns in [0.5, 1.0, 3.0, 5.9] {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let i = (ns / dt).round() as usize;
            let want = 1.0 - (-(i as f64 * dt - 0.01)).exp();
            assert!((v[i] - want).abs() < 2e-3, "{ns} ns: {} {want}", v[i]);
        }
        // A lattice: 25 Ω into 100 mm of 50 Ω, open at its end, 0.6 ns each way.
        let edge = Edge {
            ramp_ns: 0.1,
            until_ns: 8.0,
        };
        let (dt, [end]) = edge
            .through(|s| {
                let (z, y) = plain(s, 0.0);
                let mut c = Circuit::new(2);
                c.add(&line(&z, &y, 100.0)?, &[0, 1]);
                c.join(0, None, Complex64::new(1.0 / 25.0, 0.0));
                Some([c.volts(&[0])?[0][1] / 25.0])
            })
            .unwrap();
        let mut want = 0.0;
        for bounce in 0..6_i32 {
            want += 2.0 * (2.0 / 3.0) * (-1.0_f64 / 3.0).powi(bounce);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let i = ((1.2 * (f64::from(bounce) + 1.0)) / dt) as usize;
            assert!((end[i] - want).abs() < 4e-3, "{bounce}: {} {want}", end[i]);
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let before = (0.55 / dt) as usize;
        assert!(end[..before].iter().all(|v| v.abs() < 3e-3));
    }
}
