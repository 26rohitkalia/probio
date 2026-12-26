//! Planes against closed forms and published resonances.

use std::f64::consts::{PI, TAU};

use probio_field::planes::{Barrel, Cavities, Planes, Port, Tap};
use probio_field::raster::{Conductors, Grid, Layer, Outline, Shape};
use probio_field::waves::Laminate;
use probio_field::{Complex64, Point, COPPER_OHM_MM};

fn solve(metal: &Conductors, barrels: &[Barrel], ports: &[Port], laminate: Laminate) -> Planes {
    let (cavities, _) = Cavities::new(metal, barrels, ports, laminate).unwrap();
    cavities.planes(2.0).unwrap()
}

const POWER: u32 = 1;
const GROUND: u32 = 2;

fn rect(net: u32, layer: usize, low: Point, high: Point) -> Shape {
    Shape {
        net,
        layer,
        outline: Outline::Polygon(vec![low, [high[0], low[1]], high, [low[0], high[1]]]),
    }
}

fn metal(size: Point, pitch: f64, depths: &[f64], shapes: &[Shape]) -> Conductors {
    let layers = depths
        .iter()
        .map(|&depth| Layer {
            depth,
            thickness: 0.035,
            ohm_mm: COPPER_OHM_MM,
        })
        .collect();
    Conductors::new(
        Grid::over([0.0; 2], size, pitch, 1 << 20),
        layers,
        shapes,
        &[],
    )
}

fn laminate(permittivity: f64, loss_tangent: f64) -> Laminate {
    Laminate {
        permittivity,
        loss_tangent,
        known_at_ghz: 1.0,
    }
}

fn tap(net: u32, at: Point) -> Port {
    against(POWER, net, at)
}

fn against(other: u32, net: u32, at: Point) -> Port {
    let tap = Tap {
        net,
        against: other,
        at,
        from_top: true,
        radius: 0.15,
        nh: 0.0,
    };
    [vec![tap], Vec::new()]
}

fn axis(ghz: f64) -> Complex64 {
    Complex64::new(0.0, TAU * ghz)
}

/// K. Bharath, "Signal and power integrity co-simulation using the multi-layer finite difference
/// method", thesis, 2009, table 1: planes of 100 by 100 mm, 0.2 mm apart, in FR-4 of permittivity 4.
#[test]
fn a_square_pair_resonates_where_it_should() {
    let size = [100.0; 2];
    let shapes = [
        rect(POWER, 0, [0.0; 2], size),
        rect(GROUND, 1, [0.0; 2], size),
    ];
    let metal = metal(size, 1.0, &[0.0, 0.235], &shapes);
    let ports = [tap(GROUND, [1.0, 1.0]), tap(GROUND, [99.0, 40.0])];
    let planes = solve(&metal, &[], &ports, laminate(4.0, 0.0));
    let found = planes.resonances(1.8);
    println!("{found:?}");
    for want in [0.749_49, 1.06, 1.499, 1.675_9] {
        let near = found
            .iter()
            .map(|f| (f / want - 1.0).abs())
            .fold(1.0, f64::min);
        assert!(near < 0.005, "{want}: {near}");
    }
    assert!(found.iter().all(|f| [0.7495, 1.06, 1.499, 1.676]
        .iter()
        .any(|w| (f / w - 1.0).abs() < 0.01)));
}

/// The double sum over the modes of a rectangle, for ports of no size.
#[test]
fn transfer_between_two_places_is_the_closed_form() {
    let (a, b, d, er) = (80.0, 50.0, 0.3, 4.3);
    let size = [a, b];
    let shapes = [
        rect(POWER, 0, [0.0; 2], size),
        rect(GROUND, 1, [0.0; 2], size),
    ];
    let metal = metal(size, 0.5, &[0.0, d + 0.035], &shapes);
    // In the middle of cells.
    let at = [[20.25, 15.25], [63.75, 30.25]];
    let planes = solve(&metal, &[], &at.map(|p| tap(GROUND, p)), laminate(er, 0.02));
    for ghz in [0.05, 0.3, 0.7, 1.0, 1.45, 1.9] {
        let s = axis(ghz);
        let (mu, eps) = (0.4 * PI, 8.854_187_8e-6 * er);
        let face = (s * mu * COPPER_OHM_MM).sqrt();
        let along = s * mu * d + face * 2.0;
        let e = laminate(er, 0.02).at(s) / er;
        let across = s * eps / d * e;
        let mut want = Complex64::new(0.0, 0.0);
        for m in 0..200 {
            for n in 0..200 {
                let k = [f64::from(m) * PI / a, f64::from(n) * PI / b];
                let shape = |p: Point| (k[0] * p[0]).cos() * (k[1] * p[1]).cos();
                let twice = |i: i32| if i == 0 { 1.0 } else { 2.0 };
                let square = k[0] * k[0] + k[1] * k[1];
                want += (across + along.inv() * square).inv()
                    * (twice(m) * twice(n) / (a * b) * shape(at[0]) * shape(at[1]));
            }
        }
        let got = planes.impedance(s)[(0, 1)];
        println!("{ghz} GHz: {got:.4} for {want:.4}");
        assert!((got - want).norm() < 0.03 * want.norm() + 0.01);
    }
}

/// Three planes, the middle one with a hole: what is put into the upper cavity is seen in the lower.
#[test]
fn a_hole_in_a_plane_couples_what_is_above_and_below() {
    let size = [60.0; 2];
    let holed = |hole: f64, is_stitched: bool| {
        let mut shapes = vec![
            rect(POWER, 0, [0.0; 2], size),
            rect(POWER, 2, [0.0; 2], size),
        ];
        let (low, high) = (30.0 - hole / 2.0, 30.0 + hole / 2.0);
        shapes.extend([
            rect(GROUND, 1, [0.0, 0.0], [60.0, low]),
            rect(GROUND, 1, [0.0, high], [60.0, 60.0]),
            rect(GROUND, 1, [0.0, low], [low, high]),
            rect(GROUND, 1, [high, low], [60.0, high]),
        ]);
        let metal = metal(size, 1.0, &[0.0, 0.3, 0.6], &shapes);
        let barrels: Vec<Barrel> = [[5.5, 5.5], [55.5, 5.5], [5.5, 55.5], [55.5, 55.5]]
            .iter()
            .filter(|_| is_stitched)
            .map(|&at| Barrel {
                net: POWER,
                at,
                radius: 0.15,
                layers: (0, 2),
            })
            .collect();
        let up = tap(GROUND, [12.5, 30.5]);
        let mut down = tap(GROUND, [47.5, 30.5]);
        down[0][0].from_top = false;
        solve(&metal, &barrels, &[up, down], laminate(4.3, 0.02))
    };
    let at = |p: &Planes, ghz: f64| p.impedance(axis(ghz))[(0, 1)].norm();
    let (closed, small, large) = (holed(0.0, false), holed(6.0, false), holed(24.0, false));
    println!(
        "{} {} {}",
        at(&closed, 0.5),
        at(&small, 0.5),
        at(&large, 0.5)
    );
    assert!(at(&closed, 0.5) < 0.01 * at(&small, 0.5));
    assert!(at(&small, 0.5) > 1e-4 && at(&large, 0.5) > 5.0 * at(&small, 0.5));
    // Tied together, both cavities are one capacitor at low frequencies.
    let tied = holed(0.0, true);
    let farads = laminate(4.3, 0.02).at(axis(0.01)) * 2.0 * 8.854_187_8e-6 * 3600.0 / 0.265;
    let want = 1.0 / (TAU * 0.01 * farads.norm());
    let got = at(&tied, 0.01);
    assert!((got / want - 1.0).abs() < 0.03, "{got} {want}");
    let z = tied.impedance(axis(0.8));
    assert!((z[(0, 1)] - z[(1, 0)]).norm() < 1e-9 && z[(0, 0)].re > 0.0);
}

#[test]
fn split_planes_only_meet_through_what_joins_them() {
    let size = [60.0, 40.0];
    let shapes = [
        rect(POWER, 0, [0.0; 2], [29.0, 40.0]),
        rect(3, 0, [30.0, 0.0], size),
        rect(GROUND, 1, [0.0; 2], size),
    ];
    let metal = metal(size, 1.0, &[0.0, 0.3], &shapes);
    let ports = [
        tap(GROUND, [10.5, 20.5]),
        against(3, GROUND, [50.5, 20.5]),
        tap(9, [10.5, 20.5]),
        tap(GROUND, [-5.0, 0.0]),
    ];
    let made = Cavities::new(&metal, &[], &ports, laminate(4.3, 0.02));
    let (cavities, is_port) = made.unwrap();
    let planes = cavities.planes(2.0).unwrap();
    assert_eq!(is_port, [true, true, false, false]);
    let z = planes.impedance(axis(0.1));
    assert!(z.size() == 2 && z[(0, 1)].norm() < 1e-9 && z[(0, 0)].norm() > 0.5);
}

/// The same thesis, figures 33 to 35: 1.8 inches square, three planes 5 mil apart, and an opening of
/// 0.6 inches in the middle one, which lets the two cavities resonate together or against each other.
/// Measured: 1.345 and 1.61 GHz. The laminate is only called FR-4, so the ratio says more.
#[test]
fn an_opening_splits_a_resonance_as_measured() {
    let (a, low, high) = (45.72, 15.24, 30.48);
    let shapes = [
        rect(POWER, 0, [0.0; 2], [a, a]),
        rect(GROUND, 1, [0.0; 2], [a, low]),
        rect(GROUND, 1, [0.0, high], [a, a]),
        rect(GROUND, 1, [0.0, low], [low, high]),
        rect(GROUND, 1, [high, low], [a, high]),
        rect(3, 2, [0.0; 2], [a, a]),
    ];
    let metal = metal([a, a], 0.762, &[0.0, 0.162, 0.324], &shapes);
    let mut below = against(3, GROUND, [41.5, 22.8]);
    below[0][0].from_top = false;
    let ports = [tap(GROUND, [4.2, 22.8]), below];
    let planes = solve(&metal, &[], &ports, laminate(4.4, 0.02));
    let found = planes.resonances(1.7);
    let [first, last] = [found[0], found[found.len() - 1]];
    println!("{found:?}");
    assert!((last / first / (1.61 / 1.345) - 1.0).abs() < 0.01);
    assert!((first / 1.345 - 1.0).abs() < 0.05 && (last / 1.61 - 1.0).abs() < 0.05);
    // What gets through is largest there.
    let through = |ghz: f64| {
        let s = probio_field::ports::scattering_of_z(&planes.impedance(axis(ghz)), 50.0);
        20.0 * s.unwrap()[(0, 1)].norm().log10()
    };
    println!("{} {} {}", through(first), through(0.7), through(last));
    // Measured about -16, -50 and -16 dB.
    assert!((through(first) + 16.0).abs() < 3.0 && (through(last) + 16.0).abs() < 3.0);
    assert!(through(0.7) < -40.0);
}
