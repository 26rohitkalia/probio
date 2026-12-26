//! Fields with known answers.

use std::f64::consts::PI;

use probio_field::waves::{Foil, Laminate};
use probio_field::{Complex64, Point};
use probio_wave::{Body, Port, Shape, Window};

const C_MM_NS: f64 = 299.792_458;

fn axis(ghz: f64) -> Complex64 {
    Complex64::new(0.0, 2.0 * PI * ghz)
}

fn laminate(er: f64, loss: f64) -> Laminate {
    Laminate {
        permittivity: er,
        loss_tangent: loss,
        known_at_ghz: 5.0,
    }
}

fn even(to: f64, count: u32) -> Vec<f64> {
    (0..=count)
        .map(|k| to * f64::from(k) / f64::from(count))
        .collect()
}

fn circle(at: Point, r: f64, n: u32) -> Vec<Point> {
    // As much area as the circle.
    let turn = 2.0 * PI / f64::from(n);
    let r = r * (turn / turn.sin()).sqrt();
    (0..n)
        .map(|k| (f64::from(k) * turn).sin_cos())
        .map(|(y, x)| [at[0] + r * x, at[1] + r * y])
        .collect()
}

#[test]
fn a_box_of_metal_rings_where_it_should() {
    // 20 × 13 × 3 mm of er 4: f = c/2√er · √((m/a)² + (n/b)²) for the lowest modes.
    let shape = Shape {
        low: [0.0, 0.0],
        high: [20.0, 13.0],
        levels: even(3.0, 3),
        between: vec![Some(0); 3],
        laminates: vec![laminate(4.0, 0.0)],
        foil: Foil::SMOOTH,
        bodies: Vec::new(),
        ports: vec![Port {
            from: [4.0, 3.0],
            to: [5.0, 3.0],
            levels: vec![(0, 3)],
        }],
        is_open: false,
    };
    let w = Window::new(&shape, &|_| 0.8).unwrap();
    println!("{:?}", w.cost());
    let r = w.reduce(2.0 * PI * 5.0, 14).unwrap();
    let z = |ghz: f64| r.impedance(axis(ghz)).unwrap()[(0, 0)].norm();
    let found: Vec<f64> = (1100..9999)
        .map(|k| f64::from(k) * 1e-3)
        .filter(|f| z(*f) > z(f - 1e-3) && z(*f) > z(f + 1e-3))
        .collect();
    let known = [(1, 1), (2, 1)]
        .map(|(m, n): (i32, i32)| C_MM_NS / 4.0 * (f64::from(m) / 20.0).hypot(f64::from(n) / 13.0));
    println!("found {found:.3?}, known {known:.3?}");
    assert_eq!(found.len(), known.len());
    for (f, k) in found.iter().zip(known) {
        assert!((f / k - 1.0).abs() < 0.007, "{f} {k}");
    }
}

/// Along z, with metal all around. Shorted at its end, or open there.
fn coax(l: f64, is_shorted: bool, er: f64, loss: f64) -> impl Fn(f64) -> Complex64 {
    let (a, b) = (0.5, 1.15);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = (l / 0.25).round() as u32;
    let box_of = |s: f64| vec![[-s, -s], [s, -s], [s, s], [-s, s]];
    let end = if is_shorted { n } else { n - 4 };
    let shape = Shape {
        low: [-1.4, -1.4],
        high: [1.4, 1.4],
        levels: even(l, n),
        between: vec![Some(0); n as usize],
        laminates: vec![laminate(er, loss)],
        foil: Foil::SMOOTH,
        bodies: vec![
            Body {
                outline: circle([0.0, 0.0], a, 32),
                holes: vec![],
                levels: (1, end as usize),
            },
            Body {
                outline: box_of(1.4),
                holes: vec![circle([0.0, 0.0], b, 32)],
                levels: (0, n as usize),
            },
        ],
        ports: vec![Port {
            from: [-0.3, 0.0],
            to: [0.3, 0.0],
            levels: vec![(0, 1)],
        }],
        is_open: false,
    };
    let w = Window::new(&shape, &|_| 0.12).unwrap();
    let r = w.reduce(2.0 * PI * 3.0, 8).unwrap();
    move |ghz| r.impedance(axis(ghz)).unwrap()[(0, 0)]
}

#[test]
fn a_coaxial_line_has_its_inductance_capacitance_and_loss() {
    let ratio = (1.15_f64 / 0.5).ln();
    let ghz = 0.5;
    let w = 2.0 * PI * ghz;
    // What 4 mm more add, so that neither the port nor the end counts.
    let (short, long) = (coax(3.0, true, 1.0, 0.0), coax(7.0, true, 1.0, 0.0));
    let more = (long(ghz) - short(ghz)) / 4.0;
    let l = 0.2 * ratio;
    println!("{:.4} nH/mm, by hand {l:.4}", more.im / w);
    assert!((more.im / w / l - 1.0).abs() < 0.02);
    // Loss: the resistance of both faces.
    let face = Foil::SMOOTH.face_ohm(axis(ghz)).re;
    let r = face / (2.0 * PI) * (1.0 / 0.5 + 1.0 / 1.15);
    println!("{:.5} ohm/mm, by hand {r:.5}", more.re);
    // The field at a wall is taken as even over the first triangle.
    assert!((more.re / r - 1.0).abs() < 0.08);
    let (short, long) = (coax(3.0, false, 4.0, 0.02), coax(7.0, false, 4.0, 0.02));
    let more = (long(ghz).inv() - short(ghz).inv()) / 4.0;
    let c = Complex64::new(0.0, w) * laminate(4.0, 0.02).at(axis(ghz)) * 8.854_187_8e-6 * 2.0 * PI
        / ratio;
    println!("{more:.3e} S/mm, by hand {c:.3e}");
    assert!((more.im / c.im - 1.0).abs() < 0.02);
    assert!((more.re / c.re - 1.0).abs() < 0.05);
}

/// A. Ippich, "Influence of via stub length and antipad size on the insertion loss profile", IPC APEX
/// EXPO 2013: stackup from figure 4, resonance from figure 17, stub lengths as sectioned from figure
/// 29, barrel, pads and distance of the ground vias from the pictures in figure 6.
fn stub_window(stub: f64, antipad_mil: f64, fineness: f64) -> Window {
    const COPPER: [(f64, f64); 8] = [
        (0.0, 0.055),
        (0.282_5, 0.03),
        (0.515_5, 0.03),
        (0.763_5, 0.03),
        (2.241_5, 0.03),
        (2.489_5, 0.03),
        (2.722_5, 0.03),
        (3.005, 0.055),
    ];
    let half = 2.4;
    let end = if stub > 2.4 { 3.032_5 } else { 0.530_5 + stub };
    let mut marks = vec![-1.2, -0.5, end, 3.6, 4.3];
    marks.extend(
        COPPER
            .iter()
            .flat_map(|c| [c.0 - c.1 / 2.0, c.0 + c.1 / 2.0]),
    );
    marks.sort_by(f64::total_cmp);
    marks.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    let mut levels = vec![marks[0]];
    for w in marks.windows(2) {
        let is_air = w[1] < 0.0 || w[0] > 3.03;
        let step = if is_air { 1.0 } else { 0.25 * fineness };
        let count = ((w[1] - w[0]) / step).ceil();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        levels.extend((1..=count as u32).map(|k| w[0] + (w[1] - w[0]) * f64::from(k) / count));
    }
    let at = |d: f64| levels.iter().position(|l| (l - d).abs() < 1e-3).unwrap();
    let sheet = |k: usize| {
        let (d, t) = COPPER[k];
        (at(d - t / 2.0), at(d + t / 2.0))
    };
    let h = half;
    let box_of =
        |x: [f64; 2], y: [f64; 2]| vec![[x[0], y[0]], [x[1], y[0]], [x[1], y[1]], [x[0], y[1]]];
    let body = |outline: Vec<Point>, levels| Body {
        outline,
        holes: vec![],
        levels,
    };
    let mut bodies = vec![body(circle([0.0; 2], 0.185, 16), (sheet(0).0, at(end)))];
    for k in [1, 3, 4, 6] {
        bodies.push(Body {
            holes: vec![circle([0.0; 2], antipad_mil * 0.0127, 16)],
            ..body(box_of([-h, h], [-h, h]), sheet(k))
        });
    }
    for k in [0, 2, 7] {
        if COPPER[k].0 < end {
            bodies.push(body(circle([0.0; 2], 0.35, 16), sheet(k)));
        }
    }
    let away = 1.24 / 2.0_f64.sqrt();
    let grounds = [[away, away], [away, -away], [-away, away], [-away, -away]];
    for g in grounds {
        bodies.push(body(circle(g, 0.15, 12), (sheet(1).0, sheet(6).1)));
    }
    let (top, inner, port) = (0.28, 0.12, h - 0.35);
    bodies.push(body(box_of([-top, top], [-port, 0.0]), sheet(0)));
    bodies.push(body(box_of([-inner, inner], [0.0, port]), sheet(2)));
    let ports = vec![
        Port {
            from: [-top, -port],
            to: [top, -port],
            levels: vec![(sheet(1).0, sheet(0).1)],
        },
        Port {
            from: [-inner, port],
            to: [inner, port],
            levels: vec![(sheet(3).0, sheet(2).1), (sheet(1).1, sheet(2).0)],
        },
    ];
    let between = levels
        .windows(2)
        .map(|w| (w[0] > -0.03 && w[1] < 3.04).then_some(0))
        .collect();
    let shape = Shape {
        low: [-h, -h],
        high: [h, h],
        between,
        laminates: vec![laminate(3.75, 0.012)],
        foil: Foil::SMOOTH,
        bodies,
        ports,
        is_open: true,
        levels,
    };
    let size = move |p: Point| {
        let mut far = (p[0].hypot(p[1]) - 0.7).max(0.0);
        for g in grounds {
            far = far.min(((p[0] - g[0]).hypot(p[1] - g[1]) - 0.15).max(0.0) + 0.1);
        }
        (0.15 + 0.25 * far).min(0.5) * fineness
    };
    Window::new(&shape, &size).unwrap()
}

fn notch(w: &Window) -> f64 {
    let r = w.reduce(2.0 * PI * 20.0, 10).unwrap();
    let through = |ghz: f64| {
        let z = r.impedance(axis(ghz)).unwrap();
        probio_field::ports::scattering_of_z(&z, 48.0).unwrap()[(0, 1)].norm()
    };
    (50..500)
        .map(|k| f64::from(k) / 10.0)
        .find(|f| through(*f) < 0.4 && through(f + 0.1) > through(*f))
        .unwrap_or(0.0)
}

#[test]
fn stubs_resonate_as_measured() {
    // Antipads from 1.27 to 2.29 mm were measured as one group. The longest stub, 2.41 mm at 10.9 GHz, ends in
    // a pad whose size was not published, and is found 22 % higher.
    for (stub, ghz, off) in [(0.70, 34.3, 0.05), (0.966, 28.3, 0.06), (1.85, 16.1, 0.12)] {
        let mean = [50.0, 80.0]
            .map(|a| notch(&stub_window(stub, a, 1.0)))
            .iter()
            .sum::<f64>()
            / 2.0;
        println!("{stub} mm: {mean:.1} GHz, measured {ghz}");
        assert!((mean / ghz - 1.0).abs() < off);
    }
}

/// Inductance and capacitance per mm of a track over a plane.
fn track(width: f64, height: f64, mesh: f64, split: u32) -> [f64; 2] {
    let one = |long: f64, is_shorted: bool| {
        let t = 0.035;
        let n = split as usize;
        let mut levels = vec![0.0, 0.6, 1.0 - height, 1.0 - height / 3.0, 1.0, 1.0 + t];
        levels.extend((1..=split).map(|k| 1.0 + t + height * f64::from(k) / f64::from(split)));
        let end = 0.8 + long;
        let mut between = vec![None; 5];
        between.extend(vec![Some(0); n]);
        let (a, b) = (-width / 2.0, width / 2.0);
        let mut bodies = vec![Body {
            outline: vec![[0.8, a], [end, a], [end, b], [0.8, b]],
            holes: vec![],
            levels: (4, 5),
        }];
        if is_shorted {
            bodies.push(Body {
                outline: vec![[end - 0.1, a], [end, a], [end, b], [end - 0.1, b]],
                holes: vec![],
                levels: (5, 5 + n),
            });
        }
        // The plane is as large as the window.
        bodies.push(Body {
            outline: vec![[-1.0, -9.0], [20.0, -9.0], [20.0, 9.0], [-1.0, 9.0]],
            holes: vec![],
            levels: (5 + n, 5 + n),
        });
        let shape = Shape {
            low: [0.0, -1.5],
            high: [end + 0.8, 1.5],
            levels,
            between,
            laminates: vec![laminate(4.0, 0.0)],
            foil: Foil::SMOOTH,
            bodies,
            ports: vec![Port {
                from: [0.8, a],
                to: [0.8, b],
                levels: vec![(5 + n, 5)],
            }],
            is_open: true,
        };
        let size = |p: Point| {
            let across = (p[1].abs() - width / 2.0).max(0.0);
            let along = (0.8 - p[0]).max(p[0] - end).max(0.0);
            (mesh + 0.3 * across.hypot(along)).min(0.5)
        };
        let w = Window::new(&shape, &size).unwrap();
        w.reduce(2.0 * PI * 10.0, 10)
            .unwrap()
            .impedance(axis(1.0))
            .unwrap()[(0, 0)]
    };
    let w = 2.0 * PI;
    [
        (one(4.0, true).im - one(2.0, true).im) / 2.0 / w,
        (one(4.0, false).inv().im - one(2.0, false).inv().im) / 2.0 / w,
    ]
}

#[test]
fn a_track_over_a_plane_has_its_impedance() {
    use probio_field::lines::{Bar, CrossSection, Material};
    for (width, height) in [(0.2, 0.11), (0.12, 0.2)] {
        let known = CrossSection {
            has_floor: true,
            ceiling: None,
            sheets: vec![(
                height,
                Material {
                    permittivity: 4.0,
                    loss_tangent: 0.0,
                },
            )],
            coat: None,
            bars: vec![Bar {
                net: 1,
                left: -width / 2.0,
                right: width / 2.0,
                bottom: height,
                top: height + 0.035,
            }],
        };
        let known = known.solve().unwrap().single(0);
        let [l, c] = track(width, height, 0.6 * width.min(height), 2);
        let found = [(l / c).sqrt(), 1.0 / (l * c).sqrt()];
        println!("{width} over {height} mm: {found:.1?}, as a line {known:.1?} ohm and mm/ns");
        assert!((found[0] / known[0] - 1.0).abs() < 0.06);
        assert!((found[1] / known[1] - 1.0).abs() < 0.05);
    }
}
