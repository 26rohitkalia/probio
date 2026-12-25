//! The engine against answers that can be worked out by hand, and laws that always hold.

#![allow(clippy::cast_precision_loss)]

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
