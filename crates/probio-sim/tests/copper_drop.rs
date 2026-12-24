//! Resistance of copper shapes against formulas and against each other.

use probio_kicad::layout::{read_layout, BoardLayout};
use probio_sim::copper::NetCopper;

/// Resistance of one square of 35 µm copper.
const SQUARE: f64 = 1.75e-5 / 0.035;

fn board(items: &str) -> BoardLayout {
    read_layout(&format!(
        r#"(kicad_pcb (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 "") (net 1 "A") {items})"#
    ))
    .unwrap()
}

fn pad(name: &str, x: f64, y: f64, w: f64, h: f64, shape: &str) -> String {
    format!(
        r#"(footprint "p" (layer "F.Cu") (at {x} {y}) (property "Reference" "{name}")
           (pad "1" smd {shape} (at 0 0) (size {w} {h}) (layers "F.Cu") (net 1)))"#
    )
}

fn track(x1: f64, y1: f64, x2: f64, y2: f64, width: f64, layer: &str) -> String {
    format!(
        r#"(segment (start {x1} {y1}) (end {x2} {y2}) (width {width}) (layer "{layer}") (net 1))"#
    )
}

fn fill(points: &[(f64, f64)]) -> String {
    let points: Vec<String> = points
        .iter()
        .map(|(x, y)| format!("(xy {x} {y})"))
        .collect();
    let points = points.concat();
    format!(r#"(zone (net 1) (layer "F.Cu") (filled_polygon (layer "F.Cu") (pts {points})))"#)
}

/// Ohms between the first pad and the second.
fn ohms(items: &str) -> Option<f64> {
    let copper = NetCopper::build(&board(items), 0).unwrap();
    copper.solve(&[(1, 1.0)], 0).unwrap().pads[1].1
}

fn close(got: Option<f64>, want: f64, percent: f64) {
    let got = got.expect("joined");
    assert!(
        (got / want - 1.0).abs() * 100.0 < percent,
        "{got:.6} is not within {percent}% of {want:.6}"
    );
}

#[test]
fn a_track_is_its_length_over_its_width() {
    let ends = pad("A", 0.0, 0.0, 0.2, 0.2, "rect") + &pad("B", 100.0, 0.0, 0.2, 0.2, "rect");
    let straight = ends.clone() + &track(0.0, 0.0, 100.0, 0.0, 1.0, "F.Cu");
    close(ohms(&straight), 100.0 * SQUARE, 0.5);
    // Broken in the middle; joined by a crossing track; joined end to end.
    let left = ends.clone() + &track(0.0, 0.0, 40.0, 0.0, 1.0, "F.Cu");
    let right = track(60.0, 0.0, 100.0, 0.0, 1.0, "F.Cu");
    assert_eq!(ohms(&(left.clone() + &right)), None);
    let mended = left.clone() + &right + &track(40.0, 0.0, 60.0, 0.0, 0.5, "F.Cu");
    close(ohms(&mended), 120.0 * SQUARE, 0.5);
    // On the other side of the board it does not touch.
    let below = left + &right + &track(40.0, 0.0, 60.0, 0.0, 0.5, "B.Cu");
    assert_eq!(ohms(&below), None);
}

#[test]
fn bends_made_of_short_pieces_are_not_bypassed() {
    let ends = pad("A", 0.0, 0.0, 0.1, 0.1, "rect") + &pad("B", 20.0, 0.0, 0.1, 0.1, "rect");
    let pieces: Vec<String> = (0..100)
        .map(|k| {
            let x = f64::from(k) * 0.2;
            track(x, 0.0, x + 0.2, 0.0, 1.0, "F.Cu")
        })
        .collect();
    let pieces = pieces.concat();
    close(ohms(&(ends + &pieces)), 20.0 * SQUARE, 1.0);
}

#[test]
fn a_via_adds_the_wall_of_its_hole() {
    let items = pad("A", 0.0, 0.0, 0.2, 0.2, "rect")
        + r#"(footprint "p" (layer "B.Cu") (at 20 0) (property "Reference" "B") (pad "1" smd rect (at 0 0) (size 0.2 0.2) (layers "B.Cu") (net 1)))"#
        + &track(0.0, 0.0, 10.0, 0.0, 1.0, "F.Cu")
        + &track(10.0, 0.0, 20.0, 0.0, 1.0, "B.Cu")
        + r#"(via (at 10 0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#;
    let wall = std::f64::consts::PI * 0.325 * 0.025;
    close(ohms(&items), 20.0 * SQUARE + 1.75e-5 * 1.6 / wall, 0.5);
}

#[test]
fn a_zone_between_bars_is_counted_in_squares() {
    let bars = pad("A", 0.5, 5.0, 1.0, 10.0, "rect") + &pad("B", 20.5, 5.0, 1.0, 10.0, "rect");
    let whole = fill(&[(0.0, 0.0), (21.0, 0.0), (21.0, 10.0), (0.0, 10.0)]);
    // Large and small squares of the mesh meet off centre, which costs a percent or two. Copper
    // is made to 10% or so.
    close(ohms(&(bars.clone() + &whole)), 1.9 * SQUARE, 2.5);
    // Two islands that do not meet.
    let split = fill(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)])
        + &fill(&[(10.5, 0.0), (21.0, 0.0), (21.0, 10.0), (10.5, 10.0)]);
    assert_eq!(ohms(&(bars.clone() + &split)), None);
    // A track across the gap carries it all.
    let bridged = bars + &split + &track(8.0, 5.0, 12.5, 5.0, 0.25, "F.Cu");
    assert!(ohms(&bridged).unwrap() > 2.0 * SQUARE);
}

#[test]
fn round_contacts_in_a_wide_sheet_follow_the_logarithm() {
    // Two discs of radius r, d apart, in an endless sheet: Rs/π · acosh(d/2r).
    let items = pad("A", 45.0, 50.0, 1.0, 1.0, "circle")
        + &pad("B", 55.0, 50.0, 1.0, 1.0, "circle")
        + &fill(&[(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (0.0, 100.0)]);
    let want = SQUARE / std::f64::consts::PI * 10.0_f64.acosh();
    close(ohms(&items), want, 4.0);
}

#[test]
fn a_slanted_strip_costs_the_same_as_a_straight_one() {
    // 30 mm long and 2 mm wide, turned by 30°, between tracks along its middle.
    let (s, c) = 30.0_f64.to_radians().sin_cos();
    let at = |x: f64, y: f64| (10.0 + x * c - y * s, 10.0 + x * s + y * c);
    let strip = fill(&[at(0.0, -1.0), at(30.0, -1.0), at(30.0, 1.0), at(0.0, 1.0)]);
    let (a, b) = (at(5.0, 0.0), at(25.0, 0.0));
    let slanted =
        pad("A", a.0, a.1, 1.0, 1.0, "circle") + &pad("B", b.0, b.1, 1.0, 1.0, "circle") + &strip;
    let flat = pad("A", 5.0, 1.0, 1.0, 1.0, "circle")
        + &pad("B", 25.0, 1.0, 1.0, 1.0, "circle")
        + &fill(&[(0.0, 0.0), (30.0, 0.0), (30.0, 2.0), (0.0, 2.0)]);
    close(ohms(&slanted), ohms(&flat).unwrap(), 4.0);
}

#[test]
fn current_splits_between_parallel_tracks() {
    let items = pad("A", 0.0, 0.0, 1.0, 6.0, "rect")
        + &pad("B", 30.0, 0.0, 1.0, 6.0, "rect")
        + &track(0.0, -2.0, 30.0, -2.0, 1.0, "F.Cu")
        + &track(0.0, 2.0, 30.0, 2.0, 3.0, "F.Cu");
    let layout = board(&items);
    let drop = NetCopper::build(&layout, 0)
        .unwrap()
        .solve(&[(1, -4.0)], 0)
        .unwrap();
    let amps: Vec<f64> = drop.tracks.iter().map(|t| t.amps.abs()).collect();
    assert!(
        (amps[0] - 1.0).abs() < 0.01 && (amps[1] - 3.0).abs() < 0.03,
        "{amps:?}"
    );
    assert!(
        drop.pads[1].1.unwrap() < 0.0,
        "current leaves there, so it is lower"
    );
}

#[test]
fn a_track_joins_fills_that_almost_meet() {
    // As between two teardrops: each end of the track is in one, and nothing else joins them.
    let items = pad("A", 0.5, 0.5, 0.5, 0.5, "rect")
        + &pad("B", 3.55, 0.5, 0.5, 0.5, "rect")
        + &fill(&[(0.0, 0.0), (2.0, 0.0), (2.0, 1.0), (0.0, 1.0)])
        + &fill(&[(2.11, 0.0), (4.0, 0.0), (4.0, 1.0), (2.11, 1.0)])
        + &track(0.5, 0.5, 3.55, 0.5, 0.3, "F.Cu");
    assert!(ohms(&items).is_some());
}

fn edge(w: f64, h: f64) -> String {
    format!(r#"(gr_rect (start 0 0) (end {w} {h}) (layer "Edge.Cuts"))"#)
}

#[test]
fn a_zone_is_drawn_with_its_voltage_and_current() {
    // 2 A along a strip 10 mm wide, 50 mm long.
    let layout = board(
        &(pad("A", 0.5, 5.0, 1.0, 10.0, "rect")
            + &pad("B", 49.5, 5.0, 1.0, 10.0, "rect")
            + &fill(&[(0.0, 0.0), (50.0, 0.0), (50.0, 10.0), (0.0, 10.0)])),
    );
    let copper = NetCopper::build(&layout, 0).unwrap();
    let drop = copper.solve(&[(1, -2.0)], 0).unwrap();
    let view = copper.view(&layout, &drop, 0.5);
    let zone = &view.zones[0];
    assert_eq!((zone.columns, zone.rows, zone.layer), (100, 20, 0));
    let middle = 10 * zone.columns + 50;
    assert!(
        (zone.density[middle] - 0.2).abs() < 0.01,
        "{}",
        zone.density[middle]
    );
    let end = drop.pads[1].1.unwrap();
    assert!((zone.volts[middle] / end - 0.5).abs() < 0.03 && end < 0.0);
}

#[test]
fn heat_that_enters_the_board_leaves_to_the_air() {
    use probio_sim::copper::heat::{heat_map, Source};
    let plate = |copper: &str| {
        let layout = board(&(edge(100.0, 80.0) + copper));
        heat_map(
            &layout,
            &[Source {
                watts: 2.0,
                at: vec![[48.0, 38.0], [52.0, 42.0]],
            }],
        )
        .unwrap()
    };
    let bare = plate("");
    let covered = plate(&fill(&[
        (0.0, 0.0),
        (100.0, 0.0),
        (100.0, 80.0),
        (0.0, 80.0),
    ]));
    for map in [&bare, &covered] {
        let out: f64 = map
            .warming_c
            .iter()
            .filter(|w| w.is_finite())
            .map(|w| w * 2.0e-5 * map.pitch * map.pitch)
            .sum();
        assert!((out - 2.0).abs() < 1e-6, "{out} W");
    }
    let hot = |m: &probio_sim::copper::heat::HeatMap| m.near(&[[50.0, 40.0]]).unwrap();
    // A wide sheet cooled over its area gets to P / 2πkt · K₀(r √(2h / kt)): 58 °C here, and this
    // plate is not quite wide.
    assert!((58.0..70.0).contains(&hot(&covered)), "{}", hot(&covered));
    assert!(hot(&bare) > 2.0 * hot(&covered), "{}", hot(&bare));
}

#[test]
fn a_width_is_found_that_fits_and_stays_cool() {
    use probio_sim::copper::room::{room_for, stretch, width_for};
    use probio_sim::copper::warming_c;
    for outside in [true, false] {
        let w = width_for(3.0, 10.0, 0.035, outside);
        assert!(warming_c(3.0, w * 0.035, outside) <= 10.0);
        assert!(warming_c(3.0, (w - 0.05) * 0.035, outside) > 10.0);
    }
    let layout = board(
        &(track(0.0, 0.0, 10.0, 0.0, 0.3, "F.Cu")
            + &track(10.0, 0.0, 20.0, 0.0, 0.3, "F.Cu")
            + &track(20.0, 0.0, 30.0, 0.0, 0.5, "F.Cu")
            + r#"(segment (start 5 1) (end 6 1) (width 0.2) (layer "F.Cu") (net "B"))"#
            + r#"(segment (start 5 0) (end 6 0) (width 0.2) (layer "B.Cu") (net "B"))"#),
    );
    assert_eq!(stretch(&layout, 0), [0, 1]);
    // 1 mm to the other track's middle, less its half width and the clearance, on both sides.
    let room = room_for(&layout, &[0, 1], 0.2).unwrap();
    assert!((room.width - 1.4).abs() < 1e-9, "{room:?}");
    assert!(room.beside.contains('B'));
}
