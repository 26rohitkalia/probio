//! Lines over frequency: copper with skin effect and roughness, laminate with a causal permittivity.
//!
//! Everything here is an analytic function of the complex frequency `s` in 1/ns, so nothing arrives
//! before it was sent.

use crate::lines::CrossSection;
use crate::ports::{line, Matrix};
use crate::{Complex64, COPPER_OHM_MM};

use std::f64::consts::{LN_10, PI, TAU};

/// Permeability of empty space in nH/mm.
const MU0: f64 = 0.4 * PI;

/// A laminate that is known at one frequency (Djordjević and others, 2001).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Laminate {
    pub permittivity: f64,
    pub loss_tangent: f64,
    /// At which both were measured, in GHz.
    pub known_at_ghz: f64,
}

/// Loss is even over the frequencies between these, as decades of rad/s.
const DECADES: [f64; 2] = [4.0, 13.0];

impl Laminate {
    /// The logarithm that everything follows, at a frequency in 1/ns.
    fn swing(s: Complex64) -> Complex64 {
        let [low, high] = DECADES.map(|m| 10.0_f64.powf(m - 9.0));
        ((s + high) / (s + low)).ln() / LN_10 / (DECADES[1] - DECADES[0])
    }

    /// Permittivity, with its loss as a negative imaginary part on the axis of real frequencies.
    #[must_use]
    pub fn at(&self, s: Complex64) -> Complex64 {
        let known = Self::swing(Complex64::new(0.0, TAU * self.known_at_ghz));
        let step = -self.permittivity * self.loss_tangent / known.im;
        Self::swing(s) * step + self.permittivity - step * known.re
    }
}

/// How rough copper foil is: `Rz` of the side with teeth and of the other, in mm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Foil {
    pub rz_mm: [f64; 2],
}

impl Foil {
    pub const SMOOTH: Self = Self { rz_mm: [0.0; 2] };

    /// What a rough face has for a smooth one, at a skin depth of 1 for `root` = √(sμσ) in 1/mm.
    ///
    /// Balls of copper in a stack (Simonovich, 2015). Their loss is 1 + C / (1 + δ/r + δ²/2r²),
    /// which is the real part of 1 + C / (1 + 1/(r√(sμσ))) for the impedance of a face, so the
    /// inductance that belongs to it comes along.
    fn factor(self, root: Complex64) -> Complex64 {
        const BALLS: f64 = 84.0 * PI / 36.0;
        let of = |rz: f64| {
            let r = rz / (2.0 * 3.0_f64.sqrt()) / (2.0 * (1.0 + 2.0_f64.sqrt()));
            let q = root * r;
            q / (q + 1.0) * BALLS + 1.0
        };
        (of(self.rz_mm[0]) + of(self.rz_mm[1])) / 2.0
    }

    /// Impedance of a face of thick copper in ohm, at a frequency in 1/ns.
    #[must_use]
    pub fn face_ohm(self, s: Complex64) -> Complex64 {
        let root = (s * MU0 / COPPER_OHM_MM).sqrt();
        root * COPPER_OHM_MM * self.factor(root)
    }

    /// Loss of rough against smooth copper at a frequency.
    #[must_use]
    pub fn loss_factor(self, ghz: f64) -> f64 {
        let s = Complex64::new(0.0, TAU * ghz);
        let root = (s * MU0 / COPPER_OHM_MM).sqrt();
        // Of an impedance of (1 + j), the real part.
        (self.factor(root) * Complex64::new(1.0, 1.0)).re
    }
}

/// Lines over frequency, for each mm.
#[derive(Debug, Clone, PartialEq)]
pub struct Waves {
    /// pF/mm and nH/mm.
    pub c: Vec<Vec<f64>>,
    pub l: Vec<Vec<f64>>,
    /// How much capacitance grows if permittivity grows by its own size, in pF/mm.
    pub grown: Vec<Vec<f64>>,
    /// ∮ of the squared current over all copper, for one ampere, in 1/mm.
    pub crowding: Vec<Vec<f64>>,
    /// Resistance of each line to steady current in ohm/mm.
    pub steady_ohm: Vec<f64>,
    pub laminate: Laminate,
    pub foil: Foil,
}

impl Waves {
    /// None if the copper makes no line.
    #[must_use]
    pub fn new(
        section: &CrossSection,
        fineness: f64,
        known_at_ghz: f64,
        foil: Foil,
    ) -> Option<Self> {
        let lines = section.solve_with(fineness)?;
        let (permittivity, loss_tangent) = section.mean_laminate();
        let mut steady_ohm = vec![0.0; lines.c.len()];
        for b in section.bars.iter().filter(|b| b.net > 0) {
            // Several bars of one net share its current.
            let siemens = (b.right - b.left) * (b.top - b.bottom) / COPPER_OHM_MM;
            steady_ohm[b.net - 1] += siemens;
        }
        for ohm in &mut steady_ohm {
            *ohm = 1.0 / *ohm;
        }
        Some(Self {
            grown: section.growth(&lines, fineness)?,
            crowding: section.crowding(fineness)?,
            c: lines.c,
            l: lines.l,
            steady_ohm,
            laminate: Laminate {
                permittivity,
                loss_tangent,
                known_at_ghz,
            },
            foil,
        })
    }

    /// Series impedance in ohm/mm and admittance in S/mm, at a frequency in 1/ns.
    #[must_use]
    pub fn at(&self, s: Complex64) -> (Matrix, Matrix) {
        let root = (s * MU0 / COPPER_OHM_MM).sqrt();
        let face = root * COPPER_OHM_MM * self.foil.factor(root);
        let more = self.laminate.at(s) / self.laminate.permittivity - 1.0;
        let n = self.c.len();
        let z = Matrix::of(n, |i, j| {
            let deep = face * self.crowding[i][j];
            // At low frequencies the current fills all of the copper.
            let copper = if i == j {
                (deep * deep + self.steady_ohm[i] * self.steady_ohm[i]).sqrt()
            } else {
                // Currents push each other aside only as far as there is a skin.
                let own = face * (self.crowding[i][i] * self.crowding[j][j]).sqrt();
                let steady = self.steady_ohm[i] * self.steady_ohm[j];
                deep * own / (own * own + steady).sqrt()
            };
            s * self.l[i][j] + copper
        });
        let y = Matrix::of(n, |i, j| {
            s * (more * self.grown[i][j] + self.c[i][j]) * 1e-3
        });
        (z, y)
    }

    /// Admittance matrix of a piece of these lines, see [`line`].
    #[must_use]
    pub fn piece(&self, s: Complex64, mm: f64) -> Option<Matrix> {
        let (z, y) = self.at(s);
        line(&z, &y, mm)
    }

    /// Loss in dB/mm at a frequency, of copper and of laminate.
    #[must_use]
    pub fn loss(&self, ghz: f64) -> [f64; 2] {
        let without = Self {
            laminate: Laminate {
                loss_tangent: 0.0,
                ..self.laminate
            },
            ..self.clone()
        };
        let copper = without.wave(ghz)[0];
        [copper, self.wave(ghz)[0] - copper]
    }

    /// Loss in dB/mm and phase in rad/mm of a wave at a frequency, on a line of its own or between
    /// the two halves of a pair.
    #[must_use]
    pub fn wave(&self, ghz: f64) -> [f64; 2] {
        let (z, y) = self.at(Complex64::new(0.0, TAU * ghz));
        let (z, y) = if z.size() == 2 {
            (
                z[(0, 0)] + z[(1, 1)] - z[(0, 1)] - z[(1, 0)],
                (y[(0, 0)] + y[(1, 1)] - y[(0, 1)] - y[(1, 0)]) / 4.0,
            )
        } else {
            (z[(0, 0)], y[(0, 0)])
        };
        let gamma = (z * y).sqrt();
        [gamma.re * 20.0 / LN_10, gamma.im]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roughness_is_the_published_factor() {
        for (rz, ghz) in [(3.2e-3, 2.5), (4.4e-3, 5.0), (1.5e-3, 28.0), (9e-3, 0.3)] {
            let r: f64 = rz / (2.0 * 3.0_f64.sqrt()) / (2.0 * (1.0 + 2.0_f64.sqrt()));
            let depth = (COPPER_OHM_MM / (PI * ghz * MU0)).sqrt();
            let x = depth / r;
            let want = 1.0 + 84.0 * PI / 36.0 / (1.0 + x + x * x / 2.0);
            let foil = Foil { rz_mm: [rz, rz] };
            assert!((foil.loss_factor(ghz) / want - 1.0).abs() < 1e-12);
        }
        assert!((Foil::SMOOTH.loss_factor(10.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn laminate_keeps_to_what_is_known() {
        let l = Laminate {
            permittivity: 4.4,
            loss_tangent: 0.02,
            known_at_ghz: 1.0,
        };
        let at = |ghz: f64| l.at(Complex64::new(0.0, TAU * ghz));
        assert!((at(1.0).re - 4.4).abs() < 1e-12);
        assert!((-at(1.0).im / at(1.0).re - 0.02).abs() < 1e-12);
        // Loss stays about even, and permittivity falls by the same step in each decade.
        let step = at(0.1).re - at(1.0).re;
        assert!((step / 4.4 - 0.0293).abs() < 2e-3, "{step}");
        assert!(((at(1.0).re - at(10.0).re) / step - 1.0).abs() < 0.02);
        assert!((at(10.0).im / at(0.1).im - 1.0).abs() < 0.03);
    }
}
