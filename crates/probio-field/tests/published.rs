//! Copper that others built and measured.
//!
//! Shi, Sha, Drewniak, Van Doren and Hubing, "An experimental procedure for characterizing
//! interconnects to the DC power bus on a multilayer printed circuit board", IEEE Transactions on
//! Electromagnetic Compatibility 39 (4), 1997: a ten-layer board with ground and power planes, and
//! the inductance from a pair of pads through their vias to the planes. Every one was measured with
//! an impedance analyser and with a network analyser, which differ by up to 8 % themselves.

use probio_field::peec::{Field, Port};
use probio_field::raster::{Barrel, Conductors, Grid, Layer, Outline, Shape};
use probio_field::{Point, COPPER_OHM_MM};

const GROUND: u32 = 1;
const POWER: u32 = 2;
const PITCH: f64 = 0.2;
/// Half of the piece of the planes that is taken along.
const HALF: Point = [22.0, 12.0];

/// One side of a pattern, with x counted from the middle between the pads.
struct Pattern {
    /// Half of the gap between the pads, and how wide a pad is across and along it.
    gap: f64,
    pad: Point,
    /// Length and width of the trace from the pad to the square around the via.
    trace: Option<Point>,
    vias: Vec<Point>,
}

fn rect(net: u32, layer: usize, a: Point, b: Point) -> Shape {
    let (low, high) = ([a[0].min(b[0]), a[1]], [a[0].max(b[0]), b[1]]);
    Shape {
        net,
        layer,
        outline: Outline::Polygon(vec![low, [high[0], low[1]], high, [low[0], high[1]]]),
    }
}

/// In nanohenries, with the pads joined by a strip as wide as they are.
fn solve(p: &Pattern) -> f64 {
    // Ten layers 10 mil apart: pads, signals, ground, power, two of signals, power, ground, ...
    let layers = [0.0, 2.0, 3.0, 6.0, 7.0].map(|l| Layer {
        depth: l * 0.254,
        thickness: 0.035,
        ohm_mm: COPPER_OHM_MM,
    });
    let planes = |net| if net == GROUND { [1, 4] } else { [2, 3] };
    let (mut shapes, mut holes) = (Vec::new(), Vec::new());
    for (net, side) in [(GROUND, -1.0), (POWER, 1.0)] {
        let outer = p.gap + p.pad[0];
        shapes.push(rect(
            net,
            0,
            [0.0, -p.pad[1] / 2.0],
            [side * outer, p.pad[1] / 2.0],
        ));
        if let Some([length, width]) = p.trace {
            let end = outer + length;
            shapes.push(rect(
                net,
                0,
                [side * outer, -width / 2.0],
                [side * end, width / 2.0],
            ));
            shapes.push(rect(
                net,
                0,
                [side * end, -0.595],
                [side * (end + 1.19), 0.595],
            ));
        }
        for layer in planes(net) {
            shapes.push(rect(net, layer, [-HALF[0], -HALF[1]], HALF));
        }
        holes.extend(p.vias.iter().map(|v| Barrel {
            net,
            at: [side * v[0], v[1]],
            radius: 0.35,
            wall: 0.025,
            layers: (0, 4),
        }));
    }
    let grid = Grid::over([-HALF[0], -HALF[1]], HALF, PITCH, 1 << 20);
    let c = Conductors::new(grid, layers.to_vec(), &shapes, &holes);
    // Up from the edges of one kind of plane to the middle of the strip, and down to the other.
    let port = |net: u32| Port {
        plus: c.nodes_near(net, 0, [0.0, 0.0], 5.0, |at| at[0].abs() < 0.6 * PITCH),
        minus: planes(net)
            .iter()
            .flat_map(|&l| {
                c.nodes_near(net, l, [0.0, 0.0], 30.0, |at| {
                    HALF[0] - at[0].abs() < PITCH || HALF[1] - at[1].abs() < PITCH
                })
            })
            .collect(),
    };
    let both = [port(GROUND), port(POWER)];
    let z = Field::for_edges(&c, 5e7)
        .fast(&both, 1e-3, &mut |_| true)
        .unwrap();
    let l = &z.nanohenries;
    l[0][0] + l[1][1] - 2.0 * l[0][1]
}

#[test]
fn pads_and_vias_of_a_ten_layer_board() {
    let small = [3.18, 2.78];
    let reach = 0.795 + 3.18;
    let near = [-1.59, 1.59].map(|y| [0.595 + 0.8, y]);
    let far = [-1.59, 0.0, 1.59].map(|y| [0.595 + 3.54 - 0.8, y]);
    let one = |length: f64, width: f64| Pattern {
        gap: 0.795,
        pad: small,
        trace: Some([length, width]),
        vias: vec![[reach + length + 0.595, 0.0]],
    };
    // How far off the mean of the two measurements it may be, in nanohenries. The paper gives every
    // dimension of the first three. The widths of the traces are read from its drawing. That of the
    // last can't be right: with it, its own resistance and inductance don't fit those of the others.
    let cases = [
        (
            "P2: five vias in each pad",
            [0.64, 0.61],
            Some(0.2),
            Pattern {
                gap: 0.595,
                pad: [3.54, 4.64],
                trace: None,
                vias: near.into_iter().chain(far).collect(),
            },
        ),
        (
            "P3: two vias in each pad",
            [1.44, 1.33],
            Some(0.1),
            Pattern {
                gap: 0.795,
                pad: small,
                trace: None,
                vias: vec![[reach - 0.62, -0.795], [reach - 0.62, 0.795]],
            },
        ),
        (
            "P4: a via beside each pad",
            [2.15, 2.05],
            Some(0.1),
            one(0.0, 1.19),
        ),
        (
            "P5: 4.45 mm of trace",
            [7.13, 6.79],
            Some(0.7),
            one(4.45, 0.2),
        ),
        (
            "P6: 12.2 mm of trace",
            [15.6, 14.5],
            Some(1.8),
            one(12.2, 0.2),
        ),
        (
            "P7: 12.2 mm of wider trace",
            [10.4, 10.1],
            None,
            one(12.2, 0.4),
        ),
    ];
    for (name, [first, second], most, pattern) in cases {
        let nh = solve(&pattern);
        println!("{name}: {nh:.2} nH, measured {first} and {second}");
        let off = (nh - (first + second) / 2.0).abs();
        assert!(most.map_or(true, |most| off < most), "{name}: {nh}");
    }
}
