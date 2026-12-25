//! What has to hold whatever the board looks like.

#![allow(clippy::cast_precision_loss)]

use std::time::Instant;

use probio_field::peec::{Field, Port};
use probio_field::raster::{Barrel, Conductors, Grid, Layer, Outline, Shape};
use probio_field::{Complex64, Point, COPPER_OHM_MM};

fn stack(count: usize) -> Vec<Layer> {
    (0..count)
        .map(|l| Layer {
            depth: 0.25 * l as f64,
            thickness: 0.035,
            ohm_mm: COPPER_OHM_MM,
        })
        .collect()
}

fn line(net: u32, layer: usize, points: &[Point], width: f64) -> Vec<Shape> {
    points
        .windows(2)
        .map(|p| Shape {
            net,
            layer,
            outline: Outline::Line {
                from: p[0],
                to: p[1],
                width,
            },
        })
        .collect()
}

fn plane(net: u32, layer: usize, low: Point, high: Point) -> Shape {
    Shape {
        net,
        layer,
        outline: Outline::Polygon(vec![low, [high[0], low[1]], high, [low[0], high[1]]]),
    }
}

fn via(net: u32, at: Point, layers: (usize, usize)) -> Barrel {
    Barrel {
        net,
        at,
        radius: 0.15,
        wall: 0.025,
        layers,
    }
}

fn port(c: &Conductors, net: u32, a: (usize, Point), b: (usize, Point)) -> Port {
    let near = |(layer, at): (usize, Point)| c.nodes_near(net, layer, at, 0.3, |_| true);
    Port {
        plus: near(a),
        minus: near(b),
    }
}

/// A trace that comes back through a plane, with a neighbour, turned and moved.
fn board(turn: f64, shift: Point, pitch: f64, pieces: usize) -> Vec<Vec<Complex64>> {
    let (sin, cos) = turn.to_radians().sin_cos();
    let put = |p: Point| {
        [
            p[0] * cos - p[1] * sin + shift[0],
            p[0] * sin + p[1] * cos + shift[1],
        ]
    };
    let cut = |a: Point, b: Point| -> Vec<Point> {
        (0..=pieces)
            .map(|k| k as f64 / pieces as f64)
            .map(|k| put([a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k]))
            .collect()
    };
    let mut shapes = line(1, 0, &cut([0.0, 0.0], [12.0, 0.0]), 0.8);
    shapes.extend(line(2, 0, &cut([0.0, 2.0], [12.0, 2.0]), 0.8));
    let corners = [[-3.0, -4.0], [15.0, -4.0], [15.0, 6.0], [-3.0, 6.0]].map(put);
    shapes.push(Shape {
        net: 1,
        layer: 1,
        outline: Outline::Polygon(corners.to_vec()),
    });
    let holes = [via(1, put([12.0, 0.0]), (0, 1))];
    let (low, high) =
        corners
            .iter()
            .fold(([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]), |(l, h), p| {
                (
                    [l[0].min(p[0]), l[1].min(p[1])],
                    [h[0].max(p[0]), h[1].max(p[1])],
                )
            });
    let c = Conductors::new(
        Grid::over(low, high, pitch, 1 << 20),
        stack(2),
        &shapes,
        &holes,
    );
    let start = put([0.0, 0.0]);
    let ports = [
        port(&c, 1, (0, start), (1, start)),
        port(&c, 2, (0, put([0.0, 2.0])), (0, put([12.0, 2.0]))),
    ];
    Field::new(&c, 1e8).solve(&ports, 1e-4).unwrap().ohms
}

fn same(a: &[Vec<Complex64>], b: &[Vec<Complex64>], share: f64) {
    let size = (a[0][0].im * a[1][1].im).sqrt();
    println!(
        "{:.4} {:.4} | {:.4} {:.4} | {:.4} {:.4}",
        a[0][0], b[0][0], a[0][1], b[0][1], a[1][1], b[1][1]
    );
    for i in 0..2 {
        for j in 0..2 {
            assert!((a[i][j].im - b[i][j].im).abs() < share * size);
        }
    }
}

#[test]
fn where_the_grid_starts_does_not_matter() {
    // The ends are in whole cells, so half of one more or less at each is as good as it gets.
    let home = board(0.0, [0.0, 0.0], 0.2, 1);
    for shift in [[0.05, 0.07], [0.13, 0.11], [37.09, -12.03]] {
        same(&home, &board(0.0, shift, 0.2, 1), 0.03);
    }
}

#[test]
fn how_the_board_is_turned_does_not_matter() {
    let home = board(0.0, [0.0, 0.0], 0.2, 1);
    same(&home, &board(90.0, [0.0, 0.0], 0.2, 1), 1e-3);
    for turn in [30.0, 45.0, 201.0] {
        same(&home, &board(turn, [0.0, 0.0], 0.2, 1), 0.03);
    }
}

#[test]
fn how_a_track_is_cut_up_does_not_matter() {
    same(
        &board(30.0, [0.0, 0.0], 0.2, 1),
        &board(30.0, [0.0, 0.0], 0.2, 37),
        1e-6,
    );
}

#[test]
fn no_currents_make_energy() {
    for z in [
        board(0.0, [0.0; 2], 0.25, 1),
        board(45.0, [0.0; 2], 0.25, 1),
    ] {
        for part in [|c: Complex64| c.re, |c: Complex64| c.im] {
            let m = |i: usize, j: usize| part(z[i][j]);
            assert!(m(0, 0) > 0.0 && m(1, 1) > 0.0);
            assert!(m(0, 0) * m(1, 1) > m(0, 1) * m(0, 1));
        }
    }
}

#[test]
fn a_slot_in_the_plane_costs_inductance() {
    let grid = Grid::over([-3.0, -6.0], [23.0, 6.0], 0.25, 1 << 20);
    let run = |cut: bool| {
        let mut shapes = line(1, 0, &[[0.0, 0.0], [20.0, 0.0]], 0.5);
        if cut {
            shapes.push(plane(1, 1, [-3.0, -6.0], [9.5, 6.0]));
            shapes.push(plane(1, 1, [9.5, -6.0], [10.5, -5.0]));
            shapes.push(plane(1, 1, [10.5, -6.0], [23.0, 6.0]));
        } else {
            shapes.push(plane(1, 1, [-3.0, -6.0], [23.0, 6.0]));
        }
        let c = Conductors::new(grid, stack(2), &shapes, &[via(1, [20.0, 0.0], (0, 1))]);
        let p = port(&c, 1, (0, [0.0, 0.0]), (1, [0.0, 0.0]));
        Field::new(&c, 1e8)
            .solve(&[p], 1e-4)
            .unwrap()
            .inductance(0, 0)
    };
    let (whole, cut) = (run(false), run(true));
    println!("whole {whole:.2} nH, cut {cut:.2} nH");
    assert!(cut > whole * 1.5);
}

#[test]
fn nothing_between_the_ends_is_said_so() {
    let grid = Grid::over([0.0, 0.0], [10.0, 4.0], 0.25, 1 << 20);
    let mut shapes = line(1, 0, &[[1.0, 1.0], [4.0, 1.0]], 0.5);
    shapes.extend(line(1, 0, &[[6.0, 1.0], [9.0, 1.0]], 0.5));
    let c = Conductors::new(grid, stack(1), &shapes, &[]);
    let field = Field::new(&c, 1e6);
    assert!(field
        .solve(&[port(&c, 1, (0, [1.0, 1.0]), (0, [9.0, 1.0]))], 1e-3)
        .is_none());
    assert!(field.solve(&[Port::default()], 1e-3).is_none());
    let empty = Conductors::new(grid, stack(1), &[], &[]);
    assert!(Field::new(&empty, 1e6)
        .solve(&[Port::default()], 1e-3)
        .is_none());
}

/// Ten layers of planes, a via field and a power loop on top. In debug builds, a smaller one.
#[test]
fn ten_layers_in_seconds() {
    let size = if cfg!(debug_assertions) { 12.0 } else { 40.0 };
    let grid = Grid::over([0.0, 0.0], [size, size], 0.25, 1 << 20);
    let mut shapes: Vec<Shape> = (1..10)
        .map(|l| {
            let net = if l % 2 == 1 { 1 } else { 2 };
            plane(net, l, [0.0, 0.0], [size, size])
        })
        .collect();
    shapes.extend(line(1, 0, &[[2.0, 5.0], [size - 2.0, 5.0]], 1.0));
    let holes: Vec<Barrel> = (0..60)
        .map(|k| {
            via(
                1,
                [
                    size - 2.0 - f64::from(k % 6) * 0.6,
                    5.0 + f64::from(k / 6) * 0.6,
                ],
                (0, 9),
            )
        })
        .collect();
    // Planes of the other net keep clear of the vias in reality. Here the vias simply come first.
    let c = Conductors::new(grid, stack(10), &shapes, &holes);
    let p = port(&c, 1, (0, [2.0, 5.0]), (1, [2.0, 5.0]));
    let start = Instant::now();
    let field = Field::new(&c, 1e8);
    let made = start.elapsed();
    let z = field.solve(&[p], 1e-3).unwrap();
    println!(
        "{} nodes, {} steps, {:.3} nH, made in {made:?}, all in {:?}",
        c.nodes.len(),
        z.steps,
        z.inductance(0, 0),
        start.elapsed()
    );
    let begun = Instant::now();
    let p = port(&c, 1, (0, [2.0, 5.0]), (1, [2.0, 5.0]));
    let fast = field.fast(&[p.clone(), p], 1e-3, &mut |_| true).unwrap();
    println!(
        "two fast ports: {} steps, {:.3} nH in {:?}",
        fast.steps,
        fast.nanohenries[0][0],
        begun.elapsed()
    );
    assert!(z.unsettled < 1e-3);
    assert!(start.elapsed().as_secs() < 60);
}
