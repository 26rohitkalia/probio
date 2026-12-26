//! Lines against published measurements. Values were read from the figures.

use std::f64::consts::TAU;

use probio_field::lines::{Bar, CrossSection, Material};
use probio_field::ports::{scattering_of_z, Circuit};
use probio_field::waves::{Foil, Laminate, Waves};
use probio_field::Complex64;

/// L. Simonovich, "Practical method for modeling conductor surface roughness using the cannonball
/// stack principle", 2015: a stripline of 152 mm in FR408HR, table 1 and figures 10 and 11.
/// Reading error: 0.1 dB and 0.005 in permittivity.
#[test]
fn a_stripline_loses_what_was_measured_up_to_40_ghz() {
    let laminate = Material {
        // Measured on the board. The datasheet has 3.65 and 3.59.
        permittivity: 3.76,
        loss_tangent: 0.00945,
    };
    let (core, thick, prepreg) = (0.3046, 0.03173, 0.269);
    let section = CrossSection {
        has_floor: true,
        ceiling: Some(core + thick + prepreg),
        sheets: vec![(core + thick + prepreg, laminate)],
        coat: None,
        bars: vec![Bar {
            net: 1,
            left: 0.0,
            right: 0.2792,
            bottom: core,
            top: core + thick,
        }],
    };
    let foil = Foil {
        rz_mm: [4.443e-3, 3.175e-3],
    };
    let waves = Waves::new(&section, 1.0, 10.0, foil).unwrap();
    let smooth = Waves::new(&section, 1.0, 10.0, Foil::SMOOTH).unwrap();
    let mm = 152.3;
    for (ghz, db, permittivity) in [
        (5.0, 2.36, 3.788),
        (10.0, 4.45, 3.761),
        (20.0, 8.76, 3.736),
        (30.0, 13.03, 3.722),
        (40.0, 17.2, 3.713),
    ] {
        let [loss, phase] = waves.wave(ghz);
        let got = loss * mm;
        let slow = (phase * 299.792_458 / (TAU * ghz)).powi(2);
        println!(
            "{ghz} GHz: {got:.2} dB for {db}, {:.2} if smooth; permittivity {slow:.3} for {permittivity}",
            smooth.wave(ghz)[0] * mm
        );
        assert!((got / db - 1.0).abs() < 0.1);
        assert!((slow / permittivity - 1.0).abs() < 0.02);
    }
}

/// A. Djordjević, D. Tošić, "Causality of circuit and electromagnetic-field models", 2010, figure 2:
/// FR-4 measured from 10 Hz to 10 GHz. Reading error: 0.05 in permittivity. The points scatter by 0.1.
#[test]
fn fr4_known_at_1_ghz_is_known_over_five_decades() {
    let fr4 = Laminate {
        permittivity: 4.57,
        loss_tangent: 0.017,
        known_at_ghz: 1.0,
    };
    for (ghz, want) in [
        (1e-4, 5.05),
        (1e-3, 4.85),
        (1e-2, 4.75),
        (0.1, 4.6),
        (1.0, 4.57),
        (10.0, 4.4),
    ] {
        let got = fr4.at(Complex64::new(0.0, TAU * ghz)).re;
        println!("{ghz} GHz: {got:.2} for {want}");
        assert!((got / want - 1.0).abs() < 0.03);
    }
}

/// Antmicro, "Signal Integrity Test Board" and the measurements in gerber2ems (Apache-2.0): lines of
/// 0.185 mm on 0.12 mm of FR-4 with a branch that ends open. Lengths are those of the Gerber files.
/// The connectors are in the measurement and not in the model, so only the resonance is compared.
#[test]
fn a_branch_resonates_where_it_was_measured() {
    let section = CrossSection {
        has_floor: true,
        ceiling: None,
        sheets: vec![(
            0.12,
            Material {
                permittivity: 4.18,
                loss_tangent: 0.02,
            },
        )],
        coat: Some((
            0.01,
            Material {
                permittivity: 3.5,
                loss_tangent: 0.02,
            },
        )),
        bars: vec![Bar {
            net: 1,
            left: 0.0,
            right: 0.185,
            bottom: 0.12,
            top: 0.155,
        }],
    };
    let foil = Foil {
        rz_mm: [4.4e-3, 3.2e-3],
    };
    let waves = Waves::new(&section, 1.0, 1.0, foil).unwrap();
    // To the branch, behind it, and the branch with the pad at its end, in mm. Then the frequencies
    // between which 0.75 of a wave comes back, and the most that does.
    for (before, behind, branch, from, to, most) in [
        (9.5, 28.1, 8.7, 4.14, 5.75, 0.87),
        (9.2, 27.4, 21.4, 1.51, 2.30, 0.86),
    ] {
        let reflected = |ghz: f64| {
            let s = Complex64::new(0.0, TAU * ghz);
            let mut c = Circuit::new(4);
            for (mm, nodes) in [(before, [0, 1]), (behind, [1, 2]), (branch, [1, 3])] {
                c.add(&waves.piece(s, mm).unwrap(), &nodes);
            }
            c.join(2, None, Complex64::new(1.0 / 50.0, 0.0));
            scattering_of_z(&c.seen_from(&[0]).unwrap(), 50.0).unwrap()[(0, 0)].norm()
        };
        let middle = (from + to) / 2.0;
        let strong: Vec<(f64, f64)> = (0..400)
            .map(|k| middle * (0.5 + f64::from(k) / 400.0))
            .map(|f| (f, reflected(f)))
            .filter(|p| p.1 > 0.75)
            .collect();
        let got = (strong[0].0 + strong[strong.len() - 1].0) / 2.0;
        let peak = strong.iter().map(|p| p.1).fold(0.0, f64::max);
        println!("{branch} mm: {got:.2} GHz for {middle:.2}, {peak:.2} for {most}");
        assert!((got / middle - 1.0).abs() < 0.06);
        assert!((20.0 * (peak / most).log10()).abs() < 1.0);
    }
}
