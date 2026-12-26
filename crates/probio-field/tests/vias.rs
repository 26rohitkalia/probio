//! Vias against a coaxial line and against measured stubs.

use std::f64::consts::TAU;

use probio_field::vias::{ring_of, Sheet, Via, ViaShape};
use probio_field::waves::Laminate;
use probio_field::Complex64;

fn laminate(permittivity: f64, loss_tangent: f64) -> Laminate {
    Laminate {
        permittivity,
        loss_tangent,
        known_at_ghz: 1.0,
    }
}

fn axis(ghz: f64) -> Complex64 {
    Complex64::new(0.0, TAU * ghz)
}

/// Between two planes and with a ring close by, a via is a short piece of coaxial line.
#[test]
fn a_barrel_in_a_ring_is_a_coaxial_line() {
    let sheet = |depth: f64, opening: Option<f64>| Sheet {
        depth,
        thickness: 0.03,
        opening,
        pad: None,
    };
    let shape = ViaShape {
        radius: 0.15,
        sheets: vec![
            sheet(0.0, None),
            sheet(0.1, Some(0.5)),
            sheet(3.1, Some(0.5)),
            sheet(3.2, None),
        ],
        barrel: [0.0, 3.2],
        ring: 0.65,
        ports: vec![0, 3],
        laminate: laminate(4.0, 0.0),
    };
    let via = Via::new(&shape, 20.0).unwrap();
    let s = axis(1.0);
    let z = via.impedance(s);
    // What goes in at one end and comes out at the other meets the inductance.
    let nh = ((z[(0, 0)] + z[(1, 1)] - z[(0, 1)] - z[(1, 0)]) / s).re;
    let want = 0.2 * 3.0 * (0.65_f64 / 0.15).ln();
    let pf = (1.0 / (z[(0, 1)] * s)).re * 1e3;
    let coax = TAU * 8.854e-3 * 4.0 * 3.0 / (0.65_f64 / 0.15).ln();
    println!("{nh:.3} nH for {want:.3}, {pf:.3} pF for {coax:.3} and its ends");
    assert!((nh / want - 1.0).abs() < 0.12);
    assert!(pf > coax && pf < 1.25 * coax);
}

/// A. Ippich, "Influence of via stub length and antipad size on the insertion loss profile", IPC APEX
/// EXPO: stackup from figure 4, resonance from figure 17, stub lengths as sectioned from figure 29,
/// barrel, pads and distance of the ground vias from the pictures in figure 6.
#[test]
fn stubs_resonate_as_measured() {
    let copper = [
        (0.0, 0.055),
        (0.282_5, 0.03),
        (0.515_5, 0.03),
        (0.763_5, 0.03),
        (2.241_5, 0.03),
        (2.489_5, 0.03),
        (2.722_5, 0.03),
        (3.005, 0.055),
    ];
    let notch = |stub: f64, antipad_mil: f64| {
        let sheets: Vec<Sheet> = copper
            .iter()
            .enumerate()
            .map(|(k, &(depth, thickness))| Sheet {
                depth,
                thickness,
                opening: [1, 3, 4, 6].contains(&k).then_some(antipad_mil * 0.0127),
                pad: [0, 2, 7].contains(&k).then_some(0.35),
            })
            .collect();
        let through = 3.032_5;
        let end = if stub > 2.4 { through } else { 0.530_5 + stub };
        let shape = ViaShape {
            radius: 0.185,
            sheets,
            barrel: [-0.027_5, end],
            ring: ring_of(4, 1.24, 0.15),
            ports: vec![0, 2],
            laminate: laminate(3.75, 0.012),
        };
        let via = Via::new(&shape, 40.0).unwrap();
        // Nothing gets through where the stub shorts the track.
        let through = |ghz: f64| {
            let s = probio_field::ports::scattering_of_z(&via.impedance(axis(ghz)), 48.0);
            s.unwrap()[(0, 1)].norm()
        };
        (50..500)
            .map(|k| f64::from(k) / 10.0)
            .min_by(|a, b| through(*a).total_cmp(&through(*b)))
            .unwrap()
    };
    let measured = [
        (0.45, 38.0),
        (0.70, 34.3),
        (0.966, 28.3),
        (1.22, 23.2),
        (1.85, 16.1),
        (2.41, 10.9),
    ];
    for (stub, ghz) in measured {
        let all = [50.0, 60.0, 80.0, 90.0].map(|a| notch(stub, a));
        let mean = all.iter().sum::<f64>() / 4.0;
        println!("{stub} mm: {all:.1?}, mean {mean:.1} for {ghz} GHz");
        // The longest one is not drilled and ends in a pad on the last layer of unknown size.
        let near = if stub > 2.4 { 0.2 } else { 0.05 };
        assert!((mean / ghz - 1.0).abs() < near, "{stub}: {mean} {ghz}");
        // Larger openings raise it.
        assert!(all[3] > all[0]);
        // Without pads and planes it would be a quarter of a wave long, which is far off.
        assert!(75.0 / stub / 3.75_f64.sqrt() > 1.2 * ghz);
    }
}
