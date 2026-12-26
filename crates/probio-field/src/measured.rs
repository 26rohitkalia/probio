//! Networks known by measurement: checked for what no passive part can do, and brought from the
//! frequencies of a file to every complex one that the time domain needs.
//!
//! The way there goes through the answer in time, since `S(σ + jω)` is the transform of `h(t)·exp(−σt)`.

use std::f64::consts::{PI, TAU};

use rustfft::FftPlanner;

use crate::ports::Matrix;
use crate::touchstone::Touchstone;
use crate::Complex64;

/// Noise of an analyser makes a good part gain this much.
const GAIN: f64 = 1.05;
/// Share of the energy that may arrive before its cause.
const EARLY: f64 = 0.05;
/// Share of the energy that is left off at the tail.
const LEFT: f64 = 1e-6;
/// In series with each port, so that a through without loss has an admittance.
const PORT_OHM: f64 = 1e-3;
/// Longest answer in time, in samples.
const LONGEST: usize = 1 << 15;
/// Samples before zero that belong to an answer at once, which the end of the data smears.
const SMEAR: usize = 12;
const ZERO: Complex64 = Complex64::new(0.0, 0.0);

#[derive(Debug, Clone)]
pub struct Measured {
    ports: usize,
    ohm: f64,
    /// First and last frequency of the data.
    pub ghz: [f64; 2],
    /// Largest difference between both ways through, 0 for what passes signals alike.
    pub one_way: f64,
    /// ns
    dt: f64,
    /// By entry of the matrix, row after row: the answer to an impulse, from [`SMEAR`] samples before it.
    answers: Vec<Vec<f64>>,
}

impl Measured {
    /// An error is for the user to read.
    ///
    /// # Errors
    /// If the data gain energy, answer before they are asked, or leave too much out.
    pub fn new(data: &Touchstone) -> Result<Self, String> {
        let n = data.ports;
        let (Some(&low), Some(&high)) = (data.ghz.first(), data.ghz.last()) else {
            return Err("There is no data".into());
        };
        if let Some((ghz, gain)) = data
            .ghz
            .iter()
            .zip(&data.s)
            .map(|(ghz, s)| (ghz, s.gain()))
            .find(|(_, gain)| *gain > GAIN)
        {
            return Err(format!(
                "At {ghz:.4} GHz it returns {:.0} % more power than it gets. A connector or cable cannot. Calibrate and measure again, or ask its maker",
                (gain * gain - 1.0) * 100.0
            ));
        }
        let one_way = data
            .s
            .iter()
            .flat_map(|s| {
                (0..n).flat_map(move |i| (0..i).map(move |j| (s[(i, j)] - s[(j, i)]).norm()))
            })
            .fold(0.0, f64::max);
        // Even steps from zero, no wider than those of the file.
        let mut steps: Vec<f64> = data.ghz.windows(2).map(|w| w[1] - w[0]).collect();
        steps.sort_by(f64::total_cmp);
        let step = steps[steps.len() / 2].min(high / 64.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let points = ((high / step).ceil() as usize).min(LONGEST);
        #[allow(clippy::cast_precision_loss)]
        let step = high / points as f64;
        // The last quarter fades out.
        let fade = |k: usize| {
            #[allow(clippy::cast_precision_loss)]
            let at = (4.0 * k as f64 / points as f64 - 3.0).clamp(0.0, 1.0);
            0.5 + 0.5 * (PI * at).cos()
        };
        let size = 2 * points;
        let back = FftPlanner::new().plan_fft_inverse(size);
        let mut all: Vec<Vec<f64>> = Vec::with_capacity(n * n);
        for i in 0..n {
            for j in 0..n {
                let entry: Vec<Complex64> = data.s.iter().map(|s| s[(i, j)]).collect();
                let even = even(&data.ghz, &entry, step, points)?;
                let mut bins = vec![ZERO; size];
                for (k, v) in even.iter().enumerate() {
                    let v = v * fade(k);
                    bins[k] = v;
                    if k > 0 && k < points {
                        bins[size - k] = v.conj();
                    }
                }
                back.process(&mut bins);
                #[allow(clippy::cast_precision_loss)]
                all.push(bins.iter().map(|v| v.re / size as f64).collect());
            }
        }
        let energy = |range: std::ops::Range<usize>| -> f64 {
            all.iter()
                .map(|h| h[range.clone()].iter().map(|v| v * v).sum::<f64>())
                .sum()
        };
        let total = energy(0..size).max(1e-30);
        // The last eighth of the span is time before zero.
        let early = energy(size - size / 8..size - SMEAR.min(size / 8));
        if early > EARLY * total {
            return Err(format!(
                "{:.0} % of its answer comes before the signal. Its phase is wrong, or its frequencies are too far apart",
                early / total * 100.0
            ));
        }
        let mut long = size - size / 8;
        let mut rest = 0.0;
        while long > 1 {
            rest += energy(long - 1..long);
            if rest > LEFT * total {
                break;
            }
            long -= 1;
        }
        let answers = all
            .iter()
            .map(|h| {
                h[size - SMEAR..]
                    .iter()
                    .chain(&h[..long])
                    .copied()
                    .collect()
            })
            .collect();
        Ok(Self {
            ports: n,
            ohm: data.ohm,
            ghz: [low, high],
            one_way,
            dt: 1.0 / (2.0 * high),
            answers,
        })
    }

    /// How long an answer lasts, in ns.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn lasts_ns(&self) -> f64 {
        self.answers.first().map_or(0, Vec::len) as f64 * self.dt
    }

    #[must_use]
    pub const fn ports(&self) -> usize {
        self.ports
    }

    /// Scattering at a complex frequency in 1/ns, in lines of [`Self::ohm`]. Nothing gets through
    /// above the last frequency of the data.
    #[must_use]
    pub fn scattering(&self, s: Complex64) -> Matrix {
        let n = self.ports;
        if s.im.abs() > TAU * self.ghz[1] {
            return Matrix::zero(n);
        }
        let turn = (-s * self.dt).exp();
        #[allow(clippy::cast_precision_loss)]
        let first = (s * self.dt * SMEAR as f64).exp();
        let mut out = Matrix::of(n, |i, j| {
            // Backwards, each step a multiplication.
            let sum = self.answers[i * n + j]
                .iter()
                .rev()
                .fold(ZERO, |sum, h| sum * turn + h);
            sum * first
        });
        let gain = out.gain();
        if gain > 1.0 {
            out = Matrix::of(n, |i, j| out[(i, j)] / gain);
        }
        out
    }

    /// The same as admittances to ground, for a [`crate::ports::Circuit`].
    #[must_use]
    pub fn admittance(&self, s: Complex64) -> Option<Matrix> {
        let s = self.scattering(s);
        let unit = Matrix::identity(self.ports);
        let less = unit.plus(&s, -1.0);
        let volts = unit.plus(&s, 1.0);
        Matrix::of(self.ports, |i, j| {
            volts[(i, j)] * self.ohm + less[(i, j)] * PORT_OHM
        })
        .solve(&less)
    }

    /// Of four ports, the two that a pair enters and the two it leaves at, in this order. Makers
    /// number them either way, so what gets through at the lowest frequency decides.
    #[must_use]
    pub fn sides(&self) -> Option<[usize; 4]> {
        if self.ports != 4 {
            return None;
        }
        let s = self.scattering(Complex64::new(0.0, TAU * self.ghz[0]));
        let to = |i: usize| {
            (0..4)
                .filter(|&j| j != i)
                .max_by(|&a, &b| s[(a, i)].norm().total_cmp(&s[(b, i)].norm()))
        };
        let a = to(0)?;
        let rest: Vec<usize> = (1..4).filter(|&k| k != a).collect();
        let is_pair =
            to(a) == Some(0) && to(rest[0]) == Some(rest[1]) && to(rest[1]) == Some(rest[0]);
        (is_pair && s[(a, 0)].norm() > 0.5).then_some([0, rest[0], a, rest[1]])
    }
}

/// One entry at even steps from zero up, where the file begins later. Size and phase are followed
/// apart, since a delay turns the phase.
fn even(
    ghz: &[f64],
    values: &[Complex64],
    step: f64,
    points: usize,
) -> Result<Vec<Complex64>, String> {
    let mut phase = Vec::with_capacity(values.len());
    let mut turned = 0.0;
    for (k, v) in values.iter().enumerate() {
        if k > 0 {
            let turn = (v * values[k - 1].conj()).arg();
            if turn.abs() > 2.6 && v.norm().min(values[k - 1].norm()) > 0.3 {
                return Err(format!(
                    "Its frequencies are too far apart to follow the phase, at {:.3} GHz",
                    ghz[k]
                ));
            }
            turned += turn;
        } else {
            turned = v.arg();
        }
        phase.push(turned);
    }
    // At rest it is real, so the phase there is a whole number of half turns.
    let few = values.len().min(8) - 1;
    let slope = (phase[few] - phase[0]) / (ghz[few] - ghz[0]);
    let rest = ((phase[0] - slope * ghz[0]) / PI).round() * PI;
    let mut k = 0;
    Ok((0..=points)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let f = i as f64 * step;
            if f < ghz[0] {
                let share = f / ghz[0];
                return Complex64::from_polar(values[0].norm(), rest + (phase[0] - rest) * share);
            }
            while k + 2 < ghz.len() && ghz[k + 1] < f {
                k += 1;
            }
            let share = ((f - ghz[k]) / (ghz[k + 1] - ghz[k])).clamp(0.0, 1.0);
            let (a, b) = (values[k].norm(), values[k + 1].norm());
            Complex64::from_polar(
                a + (b - a) * share,
                phase[k] + (phase[k + 1] - phase[k]) * share,
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 50 Ω of 0.4 ns each way between ports 1 and 3, 2 and 4, with 10 % lost.
    fn cable(ghz: &[f64], delay: f64, by: f64, to: fn(usize) -> usize) -> Touchstone {
        let s = ghz
            .iter()
            .map(|f| {
                let v = Complex64::from_polar(by, -TAU * f * delay);
                Matrix::of(4, |i, j| if to(i) == j { v } else { ZERO })
            })
            .collect();
        Touchstone {
            ports: 4,
            ohm: 50.0,
            ghz: ghz.to_vec(),
            s,
        }
    }

    fn steps(first: f64, step: f64, n: u32) -> Vec<f64> {
        (0..n).map(|k| first + step * f64::from(k)).collect()
    }

    #[test]
    fn a_delay_comes_back_at_every_complex_frequency() {
        let data = cable(&steps(0.1, 0.05, 400), 0.4, 0.9, |i| (i + 2) % 4);
        let m = Measured::new(&data).unwrap();
        for s in [(0.05, 3.0), (0.2, 40.0), (1e-9, 0.0), (0.1, 70.0)] {
            let s = Complex64::new(s.0, s.1);
            let found = m.scattering(s);
            let right = (-s * 0.4).exp() * 0.9;
            assert!(
                (found[(2, 0)] - right).norm() < 0.01,
                "{s}: {} {right}",
                found[(2, 0)]
            );
            assert!(found[(1, 0)].norm() < 1e-3);
        }
        assert_eq!(m.sides(), Some([0, 1, 2, 3]));
        assert!(m.admittance(Complex64::new(1e-9, 0.0)).is_some());
        // The other way to number them.
        let data = cable(&steps(0.1, 0.05, 400), 0.4, 0.9, |i| i ^ 1);
        assert_eq!(Measured::new(&data).unwrap().sides(), Some([0, 2, 1, 3]));
    }

    #[test]
    fn what_no_cable_can_do_is_refused() {
        let ghz = steps(0.1, 0.05, 400);
        let across = |i: usize| (i + 2) % 4;
        let gains = Measured::new(&cable(&ghz, 0.4, 1.1, across)).unwrap_err();
        assert!(
            gains.contains("0.1000 GHz") && gains.contains("21 % more"),
            "{gains}"
        );
        let early = Measured::new(&cable(&ghz, -0.4, 0.9, across)).unwrap_err();
        assert!(early.contains("before the signal"), "{early}");
        let coarse = Measured::new(&cable(&steps(0.1, 1.2, 30), 0.4, 0.9, across)).unwrap_err();
        assert!(coarse.contains("too far apart"), "{coarse}");
    }
}
