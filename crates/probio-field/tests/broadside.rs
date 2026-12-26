//! Tracks on two layers between planes, against a solution of the same drawing on a plain grid.

use probio_field::lines::{Bar, CrossSection, Material};

const EPS0: f64 = 8.854_187_8e-3;

/// Capacitances by finite differences: planes at the floor and the ceiling, laminate of one kind.
/// Bars as cells: columns and rows from and to.
fn by_grid(wide: usize, high: usize, bars: [[usize; 4]; 2], er: f64) -> [[f64; 2]; 2] {
    let is_in =
        |b: &[usize; 4], x: usize, y: usize| x >= b[0] && x <= b[1] && y >= b[2] && y <= b[3];
    [0, 1].map(|driven| {
        let mut v = vec![0.0_f64; (wide + 1) * (high + 1)];
        let at = |x: usize, y: usize| y * (wide + 1) + x;
        let mut is_fixed = vec![false; v.len()];
        for y in 0..=high {
            for x in 0..=wide {
                if y == 0 || y == high || x == 0 || x == wide {
                    is_fixed[at(x, y)] = true;
                }
                for (k, b) in bars.iter().enumerate() {
                    if is_in(b, x, y) {
                        is_fixed[at(x, y)] = true;
                        v[at(x, y)] = if k == driven { 1.0 } else { 0.0 };
                    }
                }
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let relax = 2.0 / (1.0 + (std::f64::consts::PI / high as f64).sin());
        for _ in 0..2000 {
            let mut most = 0.0_f64;
            for y in 1..high {
                for x in 1..wide {
                    let i = at(x, y);
                    if is_fixed[i] {
                        continue;
                    }
                    let mean = (v[i - 1] + v[i + 1] + v[i - wide - 1] + v[i + wide + 1]) / 4.0;
                    let step = relax * (mean - v[i]);
                    v[i] += step;
                    most = most.max(step.abs());
                }
            }
            if most < 1e-9 {
                break;
            }
        }
        // Flux out of each bar.
        bars.map(|b| {
            let mut out = 0.0;
            for y in b[2]..=b[3] {
                for x in b[0]..=b[1] {
                    let i = at(x, y);
                    for j in [i - 1, i + 1, i - wide - 1, i + wide + 1] {
                        out += v[i] - v[j];
                    }
                }
            }
            out * er * EPS0
        })
    })
}

#[test]
fn tracks_on_two_layers_agree_with_a_plain_grid() {
    // 5 µm: planes 0.6 mm apart, tracks of 0.15 by 0.03 mm at 0.2 and 0.37 mm.
    let cell = 0.005;
    #[allow(clippy::cast_precision_loss)]
    let mm = |n: usize| n as f64 * cell;
    let lower = [285, 315, 40, 46];
    for shift in [0, 20, 60] {
        let upper = [285 + shift, 315 + shift, 74, 80];
        let grid = by_grid(660, 120, [lower, upper], 4.0);
        let bar = |net: usize, b: [usize; 4]| Bar {
            net,
            left: mm(b[0]),
            right: mm(b[1]),
            bottom: mm(b[2]),
            top: mm(b[3]),
        };
        let laminate = Material {
            permittivity: 4.0,
            loss_tangent: 0.02,
        };
        let ours = CrossSection {
            has_floor: true,
            ceiling: Some(mm(120)),
            sheets: vec![(mm(120), laminate)],
            coat: None,
            bars: vec![bar(1, lower), bar(2, upper)],
        }
        .solve()
        .unwrap();
        println!("{shift}: {:?} grid {grid:?}", ours.c);
        for i in 0..2 {
            for j in 0..2 {
                let off = ours.c[i][j] / grid[i][j] - 1.0;
                assert!(off.abs() < 0.03, "{shift} {i}{j}: {off}");
            }
        }
        // What one does to the other, the other does to it.
        assert!((ours.c[0][1] - ours.c[1][0]).abs() < 1e-3 * ours.c[0][0]);
        assert!((ours.l[0][1] - ours.l[1][0]).abs() < 1e-3 * ours.l[0][0]);
    }
}
