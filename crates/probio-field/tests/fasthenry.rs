//! The same copper in FastHenry (Kamon, Tsuk and White, 1994), another program with another method.
//!
//! Its answers were made with filaments across the width and the thickness of every trace and with
//! planes of 0.25 to 0.33 mm. It lets the corners of traces overlap, so a percent or two is its own.

#![allow(clippy::cast_precision_loss)]

use probio_field::peec::{Field, Impedance, Port};
use probio_field::raster::{Barrel, Conductors, Grid, Layer, Outline, Shape};
use probio_field::{Point, COPPER_OHM_MM};

const PITCH: f64 = 0.25;

fn rect(net: u32, layer: usize, low: Point, high: Point) -> Shape {
    Shape {
        net,
        layer,
        outline: Outline::Polygon(vec![low, [high[0], low[1]], high, [low[0], high[1]]]),
    }
}

/// Three sides of a rectangle of 10 × 5 mm from its bottom left corner, 1 mm wide.
fn loop_at(net: u32, y: f64) -> Vec<Shape> {
    let x = -PITCH / 2.0;
    vec![
        rect(net, 0, [x, y - 0.5], [10.5, y + 0.5]),
        rect(net, 0, [9.5, y - 0.5], [10.5, y + 5.5]),
        rect(net, 0, [x, y + 4.5], [10.5, y + 5.5]),
    ]
}

fn stack(count: usize) -> Vec<Layer> {
    (0..count)
        .map(|l| Layer {
            depth: 0.235 * l as f64,
            thickness: 0.035,
            ohm_mm: COPPER_OHM_MM,
        })
        .collect()
}

/// All nodes of a net on a layer whose middles are at `x` and within half a millimetre of `y`.
fn end(c: &Conductors, net: u32, layer: usize, x: f64, y: f64) -> Vec<u32> {
    let on = |p: Point| (p[0] - x).abs() < 0.01 && (p[1] - y).abs() < 0.5;
    let found = c.nodes_near(net, layer, [x, y], 0.6, on);
    assert_eq!(found.len(), 4);
    found
}

fn agree(z: &Impedance, a: usize, b: usize, nh: f64, share: f64) {
    let got = z.inductance(a, b);
    println!(
        "{:9.0} Hz [{a}{b}] {got:.3} nH, FastHenry {nh:.3}, {} steps",
        z.hertz, z.steps
    );
    assert!((got / nh - 1.0).abs() < share, "{got} {nh}");
}

fn check(c: &Conductors, ports: &[Port], hertz: f64) -> Impedance {
    let z = Field::new(c, hertz).solve(ports, 1e-4).unwrap();
    assert!(z.unsettled < 1e-4);
    z
}

#[test]
fn a_loop_on_one_layer() {
    let grid = Grid::over([-0.125, -0.5], [10.625, 5.5], PITCH, 1 << 20);
    let c = Conductors::new(grid, stack(1), &loop_at(1, 0.0), &[]);
    let port = Port {
        plus: end(&c, 1, 0, 0.0, 0.0),
        minus: end(&c, 1, 0, 0.0, 5.0),
    };
    let slow = check(&c, std::slice::from_ref(&port), 1e3);
    println!("ohms {} FastHenry 0.0125", slow.resistance(0, 0));
    assert!((slow.resistance(0, 0) / 0.0125 - 1.0).abs() < 0.05);
    agree(&slow, 0, 0, 13.477, 0.02);
    agree(&check(&c, &[port], 1e8), 0, 0, 12.851, 0.02);
}

#[test]
fn loops_over_a_plane_that_nothing_is_joined_to() {
    let grid = Grid::over([-3.125, -3.0], [13.125, 15.0], PITCH, 1 << 20);
    let mut shapes = loop_at(1, 0.0);
    shapes.extend(loop_at(2, 7.0));
    shapes.push(rect(3, 1, [-3.0, -3.0], [13.0, 15.0]));
    let c = Conductors::new(grid, stack(2), &shapes, &[]);
    let port = |net: u32, y: f64| Port {
        plus: end(&c, net, 0, 0.0, y),
        minus: end(&c, net, 0, 0.0, y + 5.0),
    };
    let z = check(&c, &[port(1, 0.0), port(2, 7.0)], 1e8);
    agree(&z, 0, 0, 5.065, 0.03);
    agree(&z, 1, 1, 5.064, 0.03);
    agree(&z, 0, 1, 0.197, 0.05);

    // Without resistance the answer is all but the same, for less work.
    let field = Field::new(&c, 1e8);
    let fast = field
        .fast(&[port(1, 0.0), port(2, 7.0)], 1e-4, &mut |_| true)
        .unwrap();
    println!(
        "fast {:?} {:?} in {}",
        fast.nanohenries, fast.ohms, fast.steps
    );
    for (a, b) in [(0, 0), (1, 1), (0, 1)] {
        assert!((fast.nanohenries[a][b] - z.inductance(a, b)).abs() < 0.03);
    }
    assert!((fast.ohms[0][0] / z.resistance(0, 0) - 1.0).abs() < 0.05);
    assert!(field.fast(&[port(1, 0.0)], 1e-4, &mut |_| false).is_none());
}

#[test]
fn a_trace_that_returns_through_a_plane() {
    let grid = Grid::over([-3.125, -5.0], [23.125, 5.0], PITCH, 1 << 20);
    let shapes = [
        rect(1, 0, [-0.125, -0.5], [20.5, 0.5]),
        rect(1, 1, [-3.0, -5.0], [23.0, 5.0]),
    ];
    let hole = Barrel {
        net: 1,
        at: [20.0, 0.01],
        radius: 0.15,
        wall: 0.15,
        layers: (0, 1),
    };
    let c = Conductors::new(grid, stack(2), &shapes, &[hole]);
    let port = Port {
        plus: end(&c, 1, 0, 0.0, 0.0),
        minus: end(&c, 1, 1, 0.0, 0.0),
    };
    agree(
        &check(&c, std::slice::from_ref(&port), 1e3),
        0,
        0,
        7.849,
        0.03,
    );
    agree(&check(&c, &[port], 1e8), 0, 0, 3.382, 0.03);
}

#[test]
fn one_sheet_a_layer_is_enough_when_layers_are_far_apart() {
    let grid = Grid::over([-3.125, -5.0], [23.125, 5.0], PITCH, 1 << 20);
    let shapes = [
        rect(1, 0, [-0.125, -0.5], [20.5, 0.5]),
        rect(1, 1, [-3.0, -5.0], [23.0, 5.0]),
    ];
    let hole = Barrel {
        net: 1,
        at: [20.0, 0.01],
        radius: 0.15,
        wall: 0.15,
        layers: (0, 1),
    };
    let mut layers = stack(2);
    layers[1].depth = 1.55;
    let c = Conductors::new(grid, layers, &shapes, &[hole]);
    let port = [Port {
        plus: end(&c, 1, 0, 0.0, 0.0),
        minus: end(&c, 1, 1, 0.0, 0.0),
    }];
    let [one, two] = [Field::for_edges(&c, 1e8), Field::new(&c, 1e8)]
        .map(|f| f.fast(&port, 1e-3, &mut |_| true).unwrap());
    println!(
        "{:?} {:?} {:?} {:?}",
        one.nanohenries, two.nanohenries, one.ohms, two.ohms
    );
    assert!((one.nanohenries[0][0] / two.nanohenries[0][0] - 1.0).abs() < 0.02);
    assert!((one.ohms[0][0] / two.ohms[0][0] - 1.0).abs() < 0.2);
}
