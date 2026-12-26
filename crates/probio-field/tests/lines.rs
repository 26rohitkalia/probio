//! Tracks as transmission lines, against exact answers and published formulas.

use std::f64::consts::PI;

use probio_field::lines::{Bar, CrossSection, Material, AIR};
use probio_field::waves::{Foil, Waves};

const FR4: Material = Material {
    permittivity: 4.3,
    loss_tangent: 0.02,
};

fn bar(net: usize, middle: f64, width: f64, bottom: f64, thick: f64) -> Bar {
    Bar {
        net,
        left: middle - width / 2.0,
        right: middle + width / 2.0,
        bottom,
        top: bottom + thick,
    }
}

fn microstrip(m: Material, high: f64, bars: Vec<Bar>) -> CrossSection {
    CrossSection {
        has_floor: true,
        ceiling: None,
        sheets: vec![(high, m)],
        coat: None,
        bars,
    }
}

fn stripline(m: Material, between: f64, bars: Vec<Bar>) -> CrossSection {
    CrossSection {
        ceiling: Some(between),
        ..microstrip(m, between, bars)
    }
}

/// Complete elliptic integral of the first kind.
fn k(m: f64) -> f64 {
    let (mut a, mut b) = (1.0, (1.0 - m * m).sqrt());
    for _ in 0..40 {
        (a, b) = ((a + b) / 2.0, (a * b).sqrt());
    }
    PI / (2.0 * a)
}

/// Of a line whose modulus is `m`, between planes.
fn exact(m: f64, er: f64) -> f64 {
    30.0 * PI / er.sqrt() * k((1.0 - m * m).sqrt()) / k(m)
}

/// Hammerstad and Jensen, 1980, for an endlessly thin strip: within 0.2 %.
fn hammerstad(u: f64, er: f64) -> (f64, f64) {
    let f = 6.0 + (2.0 * PI - 6.0) * (-(30.666 / u).powf(0.7528)).exp();
    let z = 376.73 / (2.0 * PI) * (f / u + (1.0 + 4.0 / (u * u)).sqrt()).ln();
    let a = 1.0
        + ((u.powi(4) + (u / 52.0).powi(2)) / (u.powi(4) + 0.432)).ln() / 49.0
        + (1.0 + (u / 18.1).powi(3)).ln() / 18.7;
    let b = 0.564 * ((er - 0.9) / (er + 3.0)).powf(0.053);
    let e = (er + 1.0 + (er - 1.0) * (1.0 + 10.0 / u).powf(-a * b)) / 2.0;
    (z / e.sqrt(), e)
}

#[test]
fn a_track_between_planes_is_exact() {
    for w in [0.1, 0.3, 1.0, 3.0] {
        let z = |t: f64| {
            let s = stripline(FR4, 1.0, vec![bar(1, 0.0, w, 0.5 - t / 2.0, t)]);
            s.solve().unwrap().single(0)
        };
        let want = exact((PI * w / 2.0).tanh(), 4.3);
        // Thinner and thinner, on to nothing.
        let (a, b) = (z(0.004)[0], z(0.002)[0]);
        let got = 2.0 * b - a;
        println!("w {w}: {got:.2} for {want:.2}");
        assert!((got / want - 1.0).abs() < 0.006, "{w}: {got} {want}");
        assert!((z(0.004)[1] - 299.792 / 4.3_f64.sqrt()).abs() < 0.2);
    }
}

#[test]
fn a_pair_between_planes_is_exact() {
    for (w, s) in [(0.3, 0.1), (0.3, 0.5), (1.0, 0.2)] {
        let solved = |t: f64| {
            let x = (w + s) / 2.0;
            let y = 0.5 - t / 2.0;
            let lines = stripline(FR4, 1.0, vec![bar(1, -x, w, y, t), bar(2, x, w, y, t)])
                .solve()
                .unwrap();
            [lines.differential(0, 1)[0] / 2.0, lines.common(0, 1) * 2.0]
        };
        let (a, b) = (solved(0.004), solved(0.002));
        let both = (PI * w / 2.0).tanh();
        let far = PI * (w + s) / 2.0;
        for (i, m) in [(0, both / far.tanh()), (1, both * far.tanh())] {
            let (got, want) = (2.0 * b[i] - a[i], exact(m, 4.3));
            println!("{w} {s} {i}: {got:.2} for {want:.2}");
            assert!((got / want - 1.0).abs() < 0.01, "{got} {want}");
        }
    }
}

#[test]
fn a_track_over_a_plane_agrees_with_hammerstad() {
    for er in [1.0, 2.2, 4.3, 10.0] {
        for u in [0.2, 0.5, 1.0, 2.0, 5.0] {
            let z = |t: f64| {
                let m = Material {
                    permittivity: er,
                    loss_tangent: 0.0,
                };
                microstrip(m, 1.0, vec![bar(1, 0.0, u, 1.0, t)])
                    .solve()
                    .unwrap()
                    .single(0)[0]
            };
            let got = 2.0 * z(0.002) - z(0.004);
            let want = hammerstad(u, er).0;
            println!("er {er} w/h {u}: {got:.2} for {want:.2}");
            assert!((got / want - 1.0).abs() < 0.01, "{er} {u}: {got} {want}");
        }
    }
}

#[test]
fn more_pieces_change_little() {
    let coated = CrossSection {
        coat: Some((
            0.02,
            Material {
                permittivity: 3.5,
                loss_tangent: 0.02,
            },
        )),
        ..microstrip(
            FR4,
            0.2,
            vec![
                bar(1, -0.15, 0.2, 0.2, 0.035),
                bar(2, 0.15, 0.2, 0.2, 0.035),
                bar(0, 1.0, 1.0, 0.2, 0.035),
                bar(0, -1.0, 1.0, 0.2, 0.035),
            ],
        )
    };
    let two = CrossSection {
        ceiling: Some(1.0),
        sheets: vec![(0.3, FR4), (1.0, AIR)],
        ..microstrip(FR4, 0.3, vec![bar(1, 0.0, 0.3, 0.3, 0.035)])
    };
    for (s, d) in [(coated, true), (two, false)] {
        let z = |f: f64| {
            let l = s.solve_with(f).unwrap();
            if d {
                l.differential(0, 1)[0]
            } else {
                l.single(0)[0]
            }
        };
        let (coarse, fine) = (z(1.0), z(2.5));
        println!("{coarse:.3} {fine:.3}");
        assert!((coarse / fine - 1.0).abs() < 0.005, "{coarse} {fine}");
    }
}

#[test]
fn laws_hold() {
    let bars = |shift: f64| {
        vec![
            bar(1, shift - 0.4, 0.2, 0.2, 0.035),
            bar(2, shift, 0.3, 0.2, 0.035),
        ]
    };
    let here = microstrip(FR4, 0.2, bars(0.0)).solve().unwrap();
    let there = microstrip(FR4, 0.2, bars(33.0)).solve().unwrap();
    for i in 0..2 {
        assert!((here.single(i)[0] - there.single(i)[0]).abs() < 1e-6);
        // Nothing is faster than light or slower than in solid laminate.
        let v = here.single(i)[1];
        assert!(v < 299.8 && v > 299.8 / 4.3_f64.sqrt(), "{v}");
        assert!(here.c[i][1 - i] < 0.0 && here.l[i][1 - i] > 0.0);
    }
    // Turned upside down between planes, it is the same.
    let at = |y: f64| {
        stripline(FR4, 1.0, vec![bar(1, 0.0, 0.2, y, 0.035)])
            .solve()
            .unwrap()
            .single(0)[0]
    };
    assert!((at(0.2) / at(1.0 - 0.235) - 1.0).abs() < 1e-3);
    // Mask, ground beside and a nearer plane all bring the impedance down.
    let plain = microstrip(FR4, 0.2, vec![bar(1, 0.0, 0.3, 0.2, 0.035)]);
    let z = |s: &CrossSection| s.solve().unwrap().single(0)[0];
    let coated = CrossSection {
        coat: Some((0.02, FR4)),
        ..plain.clone()
    };
    let mut beside = plain.clone();
    beside.bars.push(bar(0, 0.8, 1.0, 0.2, 0.035));
    let nearer = microstrip(FR4, 0.15, vec![bar(1, 0.0, 0.3, 0.15, 0.035)]);
    println!("{} {} {}", z(&plain), z(&coated), z(&beside));
    assert!(z(&coated) < z(&plain) - 1.0 && z(&coated) > z(&plain) - 5.0);
    assert!(z(&beside) < z(&plain) && z(&nearer) < z(&plain));
    // A far neighbour in the same homogeneous stuff has no far-end crosstalk.
    let pair = stripline(
        FR4,
        1.0,
        vec![bar(1, 0.0, 0.2, 0.4, 0.035), bar(2, 0.4, 0.2, 0.4, 0.035)],
    )
    .solve()
    .unwrap();
    let [near, far] = pair.crosstalk(0, 1);
    assert!(
        near > 0.01 && far.abs() * 100.0 < 0.01 * near,
        "{near} {far}"
    );
}

/// Two thin strips beside each other in air, with nothing under them.
#[test]
fn without_a_plane_the_copper_beside_it_returns_the_current() {
    let (w, s) = (1.0, 0.5);
    let z = |t: f64| {
        CrossSection {
            has_floor: false,
            ceiling: None,
            sheets: Vec::new(),
            coat: None,
            bars: vec![bar(1, 0.0, w, 0.0, t), bar(0, w + s, w, 0.0, t)],
        }
        .solve()
        .unwrap()
        .single(0)[0]
    };
    // Exact for strips without thickness: 120π K(k)/K(k'), k = s/(s+2w).
    let m: f64 = s / (s + 2.0 * w);
    let want = 120.0 * PI * k(m) / k((1.0 - m * m).sqrt());
    let got = 2.0 * z(0.002) - z(0.004);
    println!("{got:.2} for {want:.2}");
    assert!((got / want - 1.0).abs() < 0.01, "{got} {want}");
}

fn loss(s: &CrossSection, ghz: f64) -> [f64; 2] {
    Waves::new(s, 1.0, 1.0, Foil::SMOOTH).unwrap().loss(ghz)
}

#[test]
fn loss_agrees_with_wide_plates_and_solid_laminate() {
    // A wide strip close to its plane is two plates: Rs·2/(w) against Z, and tan δ of all its field.
    let (w, h, f) = (40.0, 0.5, 1.0);
    let s = microstrip(FR4, h, vec![bar(1, 0.0, w, h, 0.035)]);
    let [copper, laminate] = loss(&s, f);
    let z = s.solve().unwrap().single(0)[0];
    let rs = 1.75e-5 / 2.1e-3;
    let plates = 8.686 * (2.0 * rs / w) / (2.0 * z);
    println!("copper {copper:.3e} for {plates:.3e}");
    assert!((copper / plates - 1.0).abs() < 0.15);
    let t = stripline(FR4, 1.0, vec![bar(1, 0.0, 0.3, 0.48, 0.035)]);
    let solid = 8.686 * PI * f * 4.3_f64.sqrt() / 299.792 * 0.02;
    let got = loss(&t, f)[1];
    println!("laminate {got:.4e} for {solid:.4e}, {laminate:.3e}");
    assert!((got / solid - 1.0).abs() < 0.01 && laminate < solid);
    // Four times the frequency: twice in copper, four times in laminate.
    let faster = loss(&t, 4.0 * f);
    let slower = loss(&t, f);
    assert!((faster[0] / slower[0] - 2.0).abs() < 0.02);
    assert!((faster[1] / slower[1] - 4.0).abs() < 0.1);
}

#[test]
fn nonsense_is_refused() {
    let none = microstrip(FR4, 0.2, vec![]);
    let below = microstrip(FR4, 0.2, vec![bar(1, 0.0, 0.2, -0.1, 0.05)]);
    let alone = CrossSection {
        has_floor: false,
        ..microstrip(FR4, 0.2, vec![bar(1, 0.0, 0.2, 0.2, 0.035)])
    };
    let outside = stripline(FR4, 0.3, vec![bar(1, 0.0, 0.2, 0.29, 0.035)]);
    for s in [none, below, alone, outside] {
        assert!(s.solve().is_none(), "{s:?}");
    }
}

/// Picotest's demo board, cut open and measured by reflectometry: Signal Integrity Journal 2378.
#[test]
fn a_measured_board_agrees() {
    let ro4003 = Material {
        permittivity: 3.803,
        loss_tangent: 0.0027,
    };
    // 14.9 mil on 0.203 mm. 76.2 mm there and back in 883.066 ps, and 51.54 Ω.
    let [z, v] = microstrip(ro4003, 0.203, vec![bar(1, 0.0, 0.3785, 0.203, 0.045)])
        .solve()
        .unwrap()
        .single(0);
    let slowed = (299.792_458 / v).powi(2);
    let measured = (299.792_458_f64 / (2.0 * 76.2 / 0.883_066)).powi(2);
    println!("{z:.2} for 51.54 ohm, {slowed:.3} for 2.826, 2.869 and {measured:.3}");
    // By the calculators of two makers, and the speed that was measured.
    assert!((z / 51.54 - 1.0).abs() < 0.02, "{z}");
    assert!((slowed / 2.8255 - 1.0).abs() < 0.01 && (slowed / 2.869 - 1.0).abs() < 0.02);
    assert!((slowed / measured).sqrt() > 0.96);
}

/// Without any plane, the laminate has a lower face too.
#[test]
fn a_thin_board_between_strips_slows_less_than_a_thick_one() {
    let e = |high: f64| {
        let v = CrossSection {
            has_floor: false,
            ..microstrip(
                FR4,
                high,
                vec![bar(1, 0.0, 0.5, high, 0.035), bar(0, 0.7, 0.5, high, 0.035)],
            )
        }
        .solve()
        .unwrap()
        .single(0)[1];
        (299.792_458 / v).powi(2)
    };
    let (thin, thick) = (e(0.05), e(20.0));
    println!("{thin:.3} {thick:.3}");
    // On endless laminate, half of the field is in it. Copper of some thickness keeps a little out.
    assert!(
        (thick / 2.65 - 1.0).abs() < 0.06 && thin < 2.0,
        "{thin} {thick}"
    );
}
