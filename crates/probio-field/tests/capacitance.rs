//! Capacitances that are known from elsewhere.

use probio_field::capacitance::{solve, Laminate};
use probio_field::raster::{Conductors, Grid, Layer, Outline, Shape};
use probio_field::{Point, COPPER_OHM_MM};

const EPS0: f64 = 8.854_188e-3; // pF/mm
const LIGHT: f64 = 0.299_792_458; // mm/ps

fn rect(net: u32, layer: usize, low: Point, high: Point) -> Shape {
    Shape {
        net,
        layer,
        outline: Outline::Polygon(vec![low, [high[0], low[1]], high, [low[0], high[1]]]),
    }
}

fn foils(depths: &[f64]) -> Vec<Layer> {
    depths
        .iter()
        .map(|&depth| Layer {
            depth,
            thickness: 0.0,
            ohm_mm: COPPER_OHM_MM,
        })
        .collect()
}

fn slab(thick: f64, permittivity: f64) -> Laminate {
    Laminate {
        top: 0.0,
        bottom: thick,
        permittivity,
    }
}

#[test]
fn a_square_plate_alone_in_air() {
    let grid = Grid::over([0.0; 2], [10.0; 2], 0.2, 1 << 20);
    let c = Conductors::new(grid, foils(&[0.0]), &[rect(1, 0, [0.0; 2], [10.0; 2])], &[]);
    let got = solve(&c, slab(1.0, 1.0), &[1], 1e-4);
    // 0.36679 · 4πε₀ · side (Read 1997; Hwang and Mascagni 2004).
    let want = 0.366_79 * 4.0 * std::f64::consts::PI * EPS0 * 10.0;
    println!("{:?} {want} in {} steps", got.picofarads, got.steps);
    assert!((got.between(1, 1).unwrap() / want - 1.0).abs() < 0.01);
}

#[test]
fn wide_plates_close_together() {
    let grid = Grid::over([0.0; 2], [30.0; 2], 0.25, 1 << 20);
    let shapes = [0, 1].map(|l| rect(u32::try_from(l).unwrap(), l, [0.0; 2], [30.0; 2]));
    let c = Conductors::new(grid, foils(&[0.0, 0.2]), &shapes, &[]);
    let got = solve(&c, slab(0.2, 4.4), &[0, 1], 1e-4);
    let want = EPS0 * 4.4 * 900.0 / 0.2;
    println!("{:?} {want} in {} steps", got.picofarads, got.steps);
    let between = got.between(0, 1).unwrap();
    assert!(between > want && between < want * 1.03, "{between} {want}");
    // The same both ways.
    assert!((got.between(1, 0).unwrap() / between - 1.0).abs() < 1e-3);
}

/// Hammerstad and Jensen (1980), good to 0.2 %, for a thin trace over a plane.
fn microstrip(w_over_h: f64, er: f64) -> f64 {
    let u = w_over_h;
    let a = 1.0
        + ((u.powi(4) + (u / 52.0).powi(2)) / (u.powi(4) + 0.432)).ln() / 49.0
        + (1.0 + (u / 18.1).powi(3)).ln() / 18.7;
    let b = 0.564 * ((er - 0.9) / (er + 3.0)).powf(0.053);
    let ee = (er + 1.0) / 2.0 + (er - 1.0) / 2.0 * (1.0 + 10.0 / u).powf(-a * b);
    let tau = std::f64::consts::TAU;
    let f = 6.0 + (tau - 6.0) * (-(30.666 / u).powf(0.7528)).exp();
    let z = 376.73 / tau * (f / u + (1.0 + (2.0 / u).powi(2)).sqrt()).ln();
    // Per millimetre, in picofarads.
    ee / (LIGHT * z)
}

#[test]
fn a_trace_over_a_plane() {
    for (wide, height, er) in [
        (1.0_f64, 0.5, 4.4),
        (0.3, 0.2, 4.4),
        (0.2, 0.2, 3.6),
        (2.0, 0.2, 10.0),
    ] {
        // Two lengths, so that what the ends add drops out.
        let run = |long: f64| {
            // Three cells across. With two, the charge at the edges is missed and 5 % with it.
            let grid = Grid::over([-2.0, -4.0], [32.0, 4.0], (wide / 3.0).min(0.1), 1 << 20);
            let half = wide / 2.0;
            let shapes = [
                rect(1, 0, [15.0 - long / 2.0, -half], [15.0 + long / 2.0, half]),
                rect(2, 1, [-2.0, -4.0], [32.0, 4.0]),
            ];
            let c = Conductors::new(grid, foils(&[0.0, height]), &shapes, &[]);
            let got = solve(&c, slab(height, er), &[1], 1e-4);
            assert!(
                got.unsettled < 1e-4,
                "{} after {}",
                got.unsettled,
                got.steps
            );
            got.between(1, 1).unwrap()
        };
        let per_mm = (run(24.0) - run(8.0)) / 16.0;
        let want = microstrip(wide / height, er);
        println!("w {wide} h {height} er {er}: {per_mm:.5} pF/mm, Hammerstad {want:.5}");
        assert!((per_mm / want - 1.0).abs() < 0.03, "{per_mm} {want}");
    }
}
