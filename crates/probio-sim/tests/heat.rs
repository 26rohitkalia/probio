//! How warm a board gets, against formulas and published measurements and simulations.

use std::f64::consts::PI;
use std::fmt::Write as _;

use probio_kicad::layout::{read_layout, BoardLayout, Point};
use probio_sim::copper::heat::{seat, warm, Air, Heat, HeatMap, Source, Warmth};
use probio_sim::copper::warming_c;

fn board(layers: &str, items: &str) -> BoardLayout {
    read_layout(&format!(
        r#"(kicad_pcb (general (thickness 1.6)) (layers {layers}) (net 0 "") (net 1 "A") (net 2 "B") {items})"#
    ))
    .unwrap()
}

const TWO: &str = r#"(0 "F.Cu" signal) (2 "B.Cu" signal)"#;
const FOUR: &str = r#"(0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal)"#;

fn edge(w: f64, h: f64) -> String {
    format!(r#"(gr_rect (start 0 0) (end {w} {h}) (layer "Edge.Cuts"))"#)
}

fn sheet(layer: &str, low: Point, high: Point) -> String {
    let ([a, b], [c, d]) = (low, high);
    format!(
        r#"(zone (net 2) (layer "{layer}") (filled_polygon (layer "{layer}") (pts (xy {a} {b}) (xy {c} {b}) (xy {c} {d}) (xy {a} {d}))))"#
    )
}

fn track(from: Point, to: Point, width: f64, layer: &str) -> String {
    format!(
        r#"(segment (start {} {}) (end {} {}) (width {width}) (layer "{layer}") (net 1))"#,
        from[0], from[1], to[0], to[1]
    )
}

fn square(at: Point, side: f64) -> Vec<Vec<Point>> {
    let h = side / 2.0;
    let corner = |x: f64, y: f64| [at[0] + x * h, at[1] + y * h];
    vec![vec![
        corner(-1.0, -1.0),
        corner(1.0, -1.0),
        corner(1.0, 1.0),
        corner(-1.0, 1.0),
    ]]
}

fn part(watts: f64, at: Point, side: f64) -> Heat {
    Heat {
        parts: vec![Source {
            watts,
            at: square(at, side),
            layer: 0,
        }],
        ..Heat::default()
    }
}

fn hot(w: &Warmth, at: Point) -> f64 {
    w.map.near(&[at]).unwrap()
}

#[test]
fn heat_that_enters_the_board_leaves_to_the_air() {
    let all = |layer| sheet(layer, [0.0, 0.0], [100.0, 80.0]);
    let of = |copper: &str| {
        let b = board(TWO, &(edge(100.0, 80.0) + copper));
        warm(&b, &part(1.0, [50.0, 40.0], 4.0), Air::Fixed(10.0)).unwrap()
    };
    let (bare, one, both) = (of(""), of(&all("F.Cu")), of(&(all("F.Cu") + &all("B.Cu"))));
    for w in [&bare, &one, &both] {
        let side = |m: &HeatMap| -> f64 {
            let warm = m.warming_c.iter().filter(|w| w.is_finite());
            warm.map(|w| w * 1.0e-5 * m.pitch * m.pitch).sum()
        };
        let out = side(&w.layers[0]) + side(&w.layers[1]);
        assert!((out - 1.0).abs() < 1e-6, "{out} W");
    }
    let at = [50.0, 40.0];
    // A wide sheet cooled over its area gets to P / 2πkt · K₀(r √(2h / kt)): 28 °C here, and this
    // plate is not quite wide.
    assert!((27.0..35.0).contains(&hot(&one, at)), "{}", hot(&one, at));
    assert!(hot(&bare, at) > 2.0 * hot(&one, at));
    assert!(
        hot(&both, at) < 0.9 * hot(&one, at),
        "{}, {}",
        hot(&both, at),
        hot(&one, at)
    );
}

fn current(amps: f64) -> Heat {
    Heat {
        tracks: vec![(0, amps)],
        ..Heat::default()
    }
}

/// How warm a track 200 mil wide gets with 15 A.
fn brooks(extra: &str, layers: &str, length: f64, h: f64) -> f64 {
    let (y, from) = (60.0, (220.0 - length) / 2.0);
    let ends = [[from, y], [from + length, y]];
    // Each end has a pad. How large theirs were is not said.
    let pads = ends.map(|p| sheet("F.Cu", [p[0] - 4.0, p[1] - 4.0], [p[0] + 4.0, p[1] + 4.0]));
    let b = board(
        layers,
        &(edge(220.0, 120.0) + &track(ends[0], ends[1], 5.08, "F.Cu") + &pads.concat() + extra),
    );
    warm(&b, &current(15.0), Air::Fixed(h)).unwrap().tracks[0].1
}

/// Brooks and Adam, “Trace Currents and Temperatures Revisited”, 2015, Table 5-1: a thermal
/// simulation that they fitted to the measurements of IPC-2152. They do not say how well their
/// laminate conducts, so what is compared is how each change makes the same track cooler.
#[test]
fn what_cools_a_track_is_as_in_a_published_simulation() {
    let whole = |layer| sheet(layer, [0.0, 0.0], [220.0, 120.0]);
    let four = r#"(setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035)) (layer "d1" (type "core") (thickness 0.254)) (layer "In1.Cu" (type "copper") (thickness 0.035)) (layer "d2" (type "core") (thickness 0.6)) (layer "In2.Cu" (type "copper") (thickness 0.035)) (layer "d3" (type "core") (thickness 0.6)) (layer "B.Cu" (type "copper") (thickness 0.035))))"#;
    let beside = track([33.8, 65.283], [186.2, 65.283], 5.08, "F.Cu");
    let long = 152.4;
    let alone = brooks("", TWO, long, 11.0);
    for (what, got, want) in [
        ("2 inches long", brooks("", TWO, 50.8, 11.0), 81.5),
        ("more air", brooks("", TWO, long, 14.0), 78.9),
        ("much more air", brooks("", TWO, long, 17.0), 68.3),
        (
            "copper behind",
            brooks(&whole("B.Cu"), TWO, long, 11.0),
            47.9,
        ),
        (
            "copper 10 mil below",
            brooks(&(whole("In1.Cu") + four), FOUR, long, 11.0),
            33.7,
        ),
        ("copper beside", brooks(&beside, TWO, long, 11.0), 84.9),
    ] {
        let (got, want) = (got / alone, want / 94.7);
        println!("{what}: {got:.2}, {want:.2}");
        assert!(
            (got / want - 1.0).abs() < 0.1,
            "{what}: {got:.3}, not {want:.3}"
        );
    }
}

/// The formula is a fit to measurements. The solver knows nothing of it.
#[test]
fn a_track_alone_warms_as_ipc_measured() {
    for (width, amps, copper) in [
        (0.127, 1.0, 0.035),
        (0.25, 1.0, 0.035),
        (0.25, 2.0, 0.035),
        (0.5, 3.0, 0.035),
        (1.27, 5.0, 0.035),
        (2.54, 8.0, 0.035),
        (2.54, 16.0, 0.07),
        (5.08, 15.0, 0.035),
        (5.08, 20.0, 0.07),
    ] {
        let line = track([10.0, 38.0], [295.0, 38.0], width, "F.Cu");
        let mut b = board(TWO, &(edge(305.0, 76.0) + &line));
        b.layers[0].thickness_mm = copper;
        let got = warm(&b, &current(amps), Air::Still(25.0)).unwrap();
        let (got, want) = (got.tracks[0].1, warming_c(amps, width, copper));
        let off = got / want - 1.0;
        println!("{width} mm, {amps} A: {got:.0}, {want:.0}");
        assert!(off.abs() < 0.15, "{width} mm, {amps} A: {got}, not {want}");
    }
}

/// The answer must not depend on how large the board around a track is, and so how coarse the
/// squares are.
#[test]
fn a_narrow_track_is_as_warm_on_coarse_squares_as_on_fine_ones() {
    let on = |size: f64| {
        let y = size / 2.0;
        let line = track([size * 0.1, y], [size * 0.9, y], 0.3, "F.Cu");
        let b = board(TWO, &(edge(size, size) + &line));
        warm(&b, &current(2.0), Air::Fixed(10.0)).unwrap().tracks[0].1
    };
    let (small, large) = (on(120.0), on(400.0));
    assert!((large / small - 1.0).abs() < 0.08, "{small} and {large}");
}

#[test]
fn copper_that_is_too_thin_ends_at_a_limit() {
    let line = track([5.0, 25.0], [45.0, 25.0], 0.1, "F.Cu");
    let b = board(TWO, &(edge(50.0, 50.0) + &line));
    let w = warm(&b, &current(30.0), Air::Still(25.0)).unwrap();
    assert!((w.tracks[0].1 - 500.0).abs() < 1e-9);
    assert!(w.watts.is_finite());
}

/// What the vias and the laminate let through side by side, as each does alone.
#[test]
fn vias_carry_heat_through_the_board() {
    let through = |side: u8| {
        let via = |k: u8| {
            let at = |n: u8| 5.6 * (f64::from(n) + 0.5) / f64::from(side);
            format!(
                r#"(via (at {} {}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2))"#,
                at(k % side),
                at(k / side)
            )
        };
        let copper = ["F.Cu", "B.Cu"]
            .map(|l| sheet(l, [0.0, 0.0], [5.6, 5.6]))
            .concat();
        let vias: String = (0..side * side).map(via).collect();
        let b = board(TWO, &(edge(5.6, 5.6) + &copper + &vias));
        let w = warm(&b, &part(0.5, [2.8, 2.8], 5.6), Air::Fixed(500.0)).unwrap();
        let mean = |l: usize| {
            let all = &w.layers[l].warming_c;
            let m: Vec<f64> = all.iter().copied().filter(|w| w.is_finite()).collect();
            m.iter().sum::<f64>() / f64::from(u32::try_from(m.len()).unwrap())
        };
        let watts = mean(1) * 5.6 * 5.6 * 500.0e-6;
        (mean(0) - mean(1)) / watts
    };
    let length = 1.565;
    let laminate = 0.000_29 * 5.6 * 5.6 / length;
    let each = 0.393 * PI * 0.325 * 0.025 / length;
    for side in [0, 3, 5] {
        let vias = side * side;
        // In the copper of both sides, heat has to come together at each via.
        let around = 5.6 / PI.sqrt() / f64::from(side.max(1));
        let to_via = ((around / 0.175).ln() - 0.75) / (2.0 * PI * 0.393 * 0.035);
        let one = 1.0 / (1.0 / each + 2.0 * to_via);
        let want = 1.0 / (laminate + f64::from(vias) * one);
        let got = through(side);
        assert!(
            (got / want - 1.0).abs() < 0.08,
            "{vias} vias: {got}, not {want}"
        );
    }
}

#[test]
fn ten_layers_on_a_large_board_are_solved_in_time() {
    let inner = (1..9).fold(String::new(), |mut all, k| {
        let _ = write!(all, r#"({} "In{k}.Cu" signal) "#, k * 2 + 2);
        all
    });
    let layers = format!(r#"(0 "F.Cu" signal) {inner}(2 "B.Cu" signal)"#);
    let planes: String = (1..9)
        .map(|k| sheet(&format!("In{k}.Cu"), [0.0, 0.0], [300.0, 250.0]))
        .collect();
    let b = board(&layers, &(edge(300.0, 250.0) + &planes));
    assert_eq!(b.layers.len(), 10);
    let start = std::time::Instant::now();
    let w = warm(&b, &part(10.0, [150.0, 125.0], 10.0), Air::Still(25.0)).unwrap();
    println!("{:.2?}, {:.1} °C", start.elapsed(), hot(&w, [150.0, 125.0]));
    assert!(start.elapsed().as_secs() < 30);
    assert!(w
        .layers
        .iter()
        .all(|l| l.near(&[[150.0, 125.0]]).unwrap() > 1.0));
}

/// A package on the board of JESD51-7, with what its maker says it is warmer than the board next to
/// it and than the air, in °C per watt.
#[test]
fn packages_on_the_standard_board_warm_as_their_makers_say() {
    // 76.2 × 114.3 mm, 70 µm outside, two planes of 35 µm 74.2 mm square, and tracks 0.25 mm wide
    // and 25 mm long from every pin. No vias.
    const SETUP: &str = r#"(setup (stackup (layer "F.Cu" (type "copper") (thickness 0.07)) (layer "d1" (type "core") (thickness 0.25)) (layer "In1.Cu" (type "copper") (thickness 0.035)) (layer "d2" (type "core") (thickness 0.9)) (layer "In2.Cu" (type "copper") (thickness 0.035)) (layer "d3" (type "core") (thickness 0.25)) (layer "B.Cu" (type "copper") (thickness 0.07))))"#;
    type Pads<'a> = &'a [(f64, f64, f64, f64)];
    let sot23: Pads = &[
        (-1.14, -0.95, 1.33, 0.6),
        (-1.14, 0.0, 1.33, 0.6),
        (-1.14, 0.95, 1.33, 0.6),
        (1.14, -0.95, 1.33, 0.6),
        (1.14, 0.95, 1.33, 0.6),
    ];
    let soic =
        [-1.905, -0.635, 0.635, 1.905].map(|y| [(-2.475, y, 1.95, 0.6), (2.475, y, 1.95, 0.6)]);
    let soic = soic.concat();
    let sot223: Pads = &[
        (-3.15, -2.3, 2.0, 1.5),
        (-3.15, 0.0, 2.0, 1.5),
        (-3.15, 2.3, 2.0, 1.5),
        (3.15, 0.0, 2.0, 3.8),
    ];
    for (name, pads, inside, low, high) in [
        // TI LP2985 (178.6, 205.4) and TLV755P (231.1).
        ("SOT-23-5", sot23, 47.0, 178.6, 231.1),
        // TI TPS54331.
        ("SOIC-8", &soic[..], 56.5, 116.3, 116.3),
        // TI LM317, two chips.
        ("SOT-223", sot223, 16.8, 59.6, 66.8),
    ] {
        let middle = [38.1, 57.15];
        let mut items = edge(76.2, 114.3) + SETUP;
        let mut at = Vec::new();
        for &(x, y, w, h) in pads {
            let p = [middle[0] + x, middle[1] + y];
            let (low, high) = (
                [p[0] - w / 2.0, p[1] - h / 2.0],
                [p[0] + w / 2.0, p[1] + h / 2.0],
            );
            items += &sheet("F.Cu", low, high);
            items += &track(p, [p[0] + 25.0 * x.signum(), p[1] + 4.0 * y], 0.25, "F.Cu");
            let is_ground = (name, x < 0.0, y) == ("SOT-23-5", true, 0.0)
                || (name, x > 0.0, y) == ("SOIC-8", true, 0.635);
            let outline = vec![low, [high[0], low[1]], high, [low[0], high[1]]];
            at.push((outline, is_ground));
        }
        for l in ["In1.Cu", "In2.Cu"] {
            items += &sheet(l, [1.0, 20.0], [75.2, 94.2]);
        }
        let b = board(FOUR, &items);
        let watts = 0.5;
        let heat = Heat {
            parts: vec![Source {
                watts,
                at: seat(at),
                layer: 0,
            }],
            ..Heat::default()
        };
        let w = warm(&b, &heat, Air::Still(25.0)).unwrap();
        let got = w.parts[0] / watts + inside;
        println!("{name}: {got:.0} °C/W, {low} to {high}");
        assert!(got > 0.85 * low && got < 1.1 * high);
    }
}
