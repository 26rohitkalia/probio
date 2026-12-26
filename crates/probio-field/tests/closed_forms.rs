//! The engine against answers that can be worked out by hand, and laws that always hold.

#![allow(clippy::cast_precision_loss)]

use probio_field::capacitance::{self, Laminate};
use probio_field::peec::{Field, Impedance, Port};
use probio_field::raster::{Barrel, Conductors, Grid, Layer, Outline, Shape};
use probio_field::{Point, COPPER_OHM_MM};

fn layers(depths: &[f64], thickness: f64) -> Vec<Layer> {
    let ohm_mm = COPPER_OHM_MM;
    depths
        .iter()
        .map(|&depth| Layer {
            depth,
            thickness,
            ohm_mm,
        })
        .collect()
}

fn bar(net: u32, layer: usize, low: Point, high: Point) -> Shape {
    Shape {
        net,
        layer,
        outline: Outline::Polygon(vec![low, [high[0], low[1]], high, [low[0], high[1]]]),
    }
}

/// Nodes of a net on a layer in columns `x`.
fn column(c: &Conductors, layer: u32, x: u32) -> Vec<u32> {
    (0..c.nodes.len())
        .filter(|&n| c.nodes[n].layer == layer && c.nodes[n].x == x)
        .map(|n| u32::try_from(n).unwrap())
        .collect()
}

fn solve(c: &Conductors, hertz: f64, ports: &[Port]) -> Impedance {
    let found = Field::new(c, hertz).solve(ports, 1e-4).unwrap();
    assert!(found.unsettled < 1e-4, "{}", found.unsettled);
    found
}

/// Two strips over each other, joined at the far end. Impedance seen at the near end.
fn strips(long: f64, wide: f64, gap: f64, foil: f64, pitch: f64, hertz: f64) -> Impedance {
    let grid = Grid::over([0.0, 0.0], [long, wide], pitch, 1 << 20);
    let shapes = [0, 1].map(|l| bar(1, l, [0.0, 0.0], [long, wide]));
    let far = grid.nx as f64 * pitch - pitch / 2.0;
    let posts: Vec<Barrel> = (0..grid.ny)
        .map(|y| Barrel {
            net: 1,
            at: [far, grid.middle(0, y)[1]],
            radius: pitch / 2.0,
            wall: pitch / 2.0,
            layers: (0, 1),
        })
        .collect();
    let c = Conductors::new(grid, layers(&[0.0, gap + foil], foil), &shapes, &posts);
    let port = Port {
        plus: column(&c, 0, 0),
        minus: column(&c, 1, 0),
    };
    solve(&c, hertz, &[port])
}

#[test]
fn a_straight_bar() {
    let (long, wide, foil) = (40.0, 2.0, 0.035);
    for pitch in [0.5, 0.25] {
        let grid = Grid::over([0.0, 0.0], [long, wide], pitch, 1 << 20);
        let shapes = [bar(1, 0, [0.0, 0.0], [long, wide])];
        let c = Conductors::new(grid, layers(&[0.0], foil), &shapes, &[]);
        let last = u32::try_from(grid.nx - 1).unwrap();
        let port = Port {
            plus: column(&c, 0, 0),
            minus: column(&c, 0, last),
        };
        // Slow enough for current to fill the bar. From middle to middle of the end cells.
        let z = solve(&c, 1e3, &[port]);
        let l = long - pitch;
        let ohms = COPPER_OHM_MM * l / (wide * foil);
        assert!((z.resistance(0, 0) / ohms - 1.0).abs() < 1e-4);
        // Grover's bar.
        let s = wide + foil;
        let nh = 0.2 * l * ((2.0 * l / s).ln() + 0.5 + 0.2235 * s / l);
        let got = z.inductance(0, 0);
        assert!((got / nh - 1.0).abs() < 0.005, "{pitch}: {got} {nh}");
    }
}

#[test]
fn wide_strips_close_together() {
    // µ₀·l·h/w plus fringes, which are small here. The gap and part of the foil hold field.
    let (long, wide, gap, foil) = (30.0, 20.0, 0.2, 0.035);
    let slow = strips(long, wide, gap, foil, 0.5, 1e3).inductance(0, 0);
    let fast = strips(long, wide, gap, foil, 0.5, 1e9).inductance(0, 0);
    let per_height = 1.256_637 * (long - 0.5) / wide;
    println!("slow {slow} fast {fast} gap alone {}", per_height * gap);
    assert!((fast / (per_height * gap) - 1.0).abs() < 0.06, "{fast}");
    // Even through the foil: a third of each foil counts as gap.
    let want = per_height * (gap + 2.0 / 3.0 * foil);
    assert!((slow / want - 1.0).abs() < 0.06, "{slow} {want}");
}

#[test]
fn the_size_of_the_grid_hardly_matters() {
    let l: Vec<f64> = [1.0, 0.5, 0.25]
        .iter()
        .map(|&p| strips(20.0, 3.0, 0.2, 0.035, p, 1e8).inductance(0, 0) / (20.0 - p))
        .collect();
    println!("{l:?}");
    assert!(l.iter().all(|v| (v / l[2] - 1.0).abs() < 0.01));
}

/// Current that spreads between two planes from one place to another. The planes as a cavity (Xu, Wang
/// and Hubing, IEEE Trans. Advanced Packaging 26 (1), 2003), far below its first resonance.
#[test]
fn planes_spread_current_like_a_cavity() {
    let (a, b, h, side) = (40.0, 30.0, 0.2, 2.0);
    let (from, to) = ([8.0, 9.0], [29.0, 20.0]);
    let (pitch, pi) = (0.5, std::f64::consts::PI);
    let sinc = |x: f64| if x.abs() < 1e-12 { 1.0 } else { x.sin() / x };
    let mut known = 0.0;
    for m in 0..200 {
        for n in 0..200 {
            if m + n == 0 {
                continue;
            }
            let (kx, ky) = (f64::from(m) * pi / a, f64::from(n) * pi / b);
            let shape = |p: [f64; 2]| {
                (kx * p[0]).cos()
                    * (ky * p[1]).cos()
                    * sinc(kx * side / 2.0)
                    * sinc(ky * side / 2.0)
            };
            let twice = |k: i32| if k == 0 { 1.0 } else { 2.0 };
            known += twice(m) * twice(n) * (shape(from) - shape(to)).powi(2) / (kx * kx + ky * ky);
        }
    }
    known *= 0.4 * pi * h / (a * b);

    let grid = Grid::over([0.0, 0.0], [a, b], pitch, 1 << 20);
    let planes = [bar(1, 0, [0.0, 0.0], [a, b]), bar(2, 1, [0.0, 0.0], [a, b])];
    let metal = Conductors::new(grid, layers(&[0.0, h], 0.001), &planes, &[]);
    let field = Field::for_edges(&metal, 1e9);
    let near = |net, layer, p: [f64; 2]| {
        metal.nodes_near(net, layer, p, side, |q| {
            (0..2).all(|k| (q[k] - p[k]).abs() < side / 2.0)
        })
    };
    let there = || Port {
        plus: near(1, 0, from),
        minus: near(1, 0, to),
    };
    let back = || Port {
        plus: near(2, 1, to),
        minus: near(2, 1, from),
    };
    let loop_of = || vec![there(), back()];
    let fast = field.fast_loops(&[loop_of()], 0.01, &mut |_| true).unwrap();
    let ours = fast.nanohenries[0][0];
    println!("planes: {ours:.4} nH, cavity {known:.4} nH");
    // One port alone, or one of two: the same answer, after few steps.
    let two = field
        .fast_loops(&[loop_of(), loop_of()], 0.01, &mut |_| true)
        .unwrap();
    assert!((two.nanohenries[0][0] / ours - 1.0).abs() < 1e-6);
    assert!(fast.steps < 40 && fast.steps == two.steps, "{}", fast.steps);
    assert!((ours / known - 1.0).abs() < 0.04, "{ours} {known}");
}

#[test]
fn two_nets_that_share_a_cell_stay_two() {
    // A chequerboard of two nets close over a plane. On the coarse grid both have the same middle and
    // the same spread in every cell, which once made them one and the capacitance endless.
    let size = 12;
    let mut shapes = vec![bar(3, 1, [0.0, 0.0], [f64::from(size) / 2.0; 2])];
    for x in 0..size {
        for y in 0..size {
            let low = [f64::from(x) / 2.0, f64::from(y) / 2.0];
            let net = if (x + y) % 2 == 0 { 1 } else { 2 };
            shapes.push(bar(net, 0, low, low.map(|v| v + 0.5)));
        }
    }
    let laminate = Laminate {
        top: 0.0,
        bottom: 1.5,
        permittivity: 4.4,
    };
    let found = [1.0, 0.125].map(|pitch| {
        let grid = Grid::over([0.0, 0.0], [f64::from(size) / 2.0; 2], pitch, 1 << 20);
        let c = Conductors::new(grid, layers(&[0.0, 0.1], 0.018), &shapes, &[]);
        let found = capacitance::solve(&c, laminate, &[1, 2], 0.01);
        assert!(found.is_settled() && found.steps < 100, "{}", found.steps);
        found.between(1, 3).unwrap()
    });
    // Half of the plate: 0.008854 · 4.4 · 18 / 0.091 is 7.7 pF, and some more at the edges.
    assert!((7.7..11.0).contains(&found[1]), "{found:?}");
    assert!((found[0] / found[1] - 1.0).abs() < 0.25, "{found:?}");
}
