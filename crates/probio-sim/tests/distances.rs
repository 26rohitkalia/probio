//! Distances over the surface and through the air, against closed forms and against what KiCad 10
//! measures on the same boards.

mod common;

use std::collections::HashSet;
use std::fmt::Write as _;

use probio_kicad::layout::{read_layout, BoardLayout};
use probio_kicad::{figure, About, Assumptions, Figure};
use probio_sim::copper::distances::{Apart, Surface};
use probio_sim::copper::insulation::{judge_while, rules, with_rules, Insulation};
use probio_sim::copper::switching::LoopVerdict;
use probio_sim::BoardCopper;

const THICK: f64 = 1.6;

/// `(net, x, y, width, height, is on the back, is round)`.
type P = (&'static str, f64, f64, f64, f64, bool, bool);

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> String {
    ring(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]])
}

fn ring(points: &[[f64; 2]]) -> String {
    let mut text = String::new();
    for (k, [x, y]) in points.iter().enumerate() {
        let [u, v] = points[(k + 1) % points.len()];
        let _ = write!(
            text,
            r#"(gr_line (start {x} {y}) (end {u} {v}) (layer "Edge.Cuts"))"#
        );
    }
    text
}

fn board(edges: &str, pads: &[P]) -> BoardLayout {
    let mut text = format!(
        r#"(kicad_pcb (general (thickness {THICK})) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) {edges}"#
    );
    for (k, (net, x, y, w, h, back, round)) in pads.iter().enumerate() {
        let layer = if *back { "B.Cu" } else { "F.Cu" };
        let shape = if *round { "oval" } else { "rect" };
        let net = if net.is_empty() {
            String::new()
        } else {
            format!(r#"(net "{net}")"#)
        };
        let _ = write!(
            text,
            r#"(footprint "p" (layer "{layer}") (at {x} {y}) (property "Reference" "P{k}") (pad "1" smd {shape} (at 0 0) (size {w} {h}) (layers "{layer}") {net}))"#
        );
    }
    read_layout(&(text + ")")).unwrap()
}

fn apart(layout: &BoardLayout, groove: f64) -> Apart {
    let net = |name: &str| HashSet::from([layout.nets.iter().position(|n| n == name).unwrap()]);
    Surface::new(layout, groove).between(&net("A"), &net("B"), 60.0)
}

fn creepage(layout: &BoardLayout) -> f64 {
    apart(layout, 0.0).creepage.unwrap().mm
}

const A: P = ("A", 10.0, 15.0, 2.0, 2.0, false, false);
const B: P = ("B", 20.0, 15.0, 2.0, 2.0, false, false);

fn outline() -> String {
    rect(0.0, 0.0, 40.0, 30.0)
}

/// What `kicad-cli pcb drc` of KiCad 10.0.6 gives for a creepage rule on the same boards.
#[test]
fn ways_around_cut_outs_are_those_of_kicad() {
    let slot = outline() + &rect(14.5, 10.0, 15.5, 20.0);
    let notch = [
        [0.0, 0.0],
        [14.0, 0.0],
        [14.0, 20.0],
        [16.0, 20.0],
        [16.0, 0.0],
        [40.0, 0.0],
        [40.0, 30.0],
        [0.0, 30.0],
    ];
    let circle = outline() + r#"(gr_circle (center 15 15) (end 18 15) (layer "Edge.Cuts"))"#;
    let bore = outline()
        + r#"(footprint "h" (layer "F.Cu") (at 15 15) (pad "" np_thru_hole circle (at 0 0) (size 6 6) (drill 6) (layers "*.Cu")))"#;
    let far = ("B", 20.0, 17.0, 3.0, 3.0, false, true);
    let near = ("A", 10.0, 15.0, 2.0, 2.0, false, true);
    let between = ("C", 15.0, 15.0, 2.0, 20.0, false, false);
    for (name, layout, kicad) in [
        ("nothing", board(&outline(), &[A, B]), 8.0),
        ("a slot", board(&slot, &[A, B]), 11.6301),
        ("a notch", board(&ring(&notch), &[A, B]), 12.0),
        ("a round cut-out", board(&circle, &[A, B]), 9.0759),
        ("a hole", board(&bore, &[A, B]), 9.0759),
        (
            "copper of a third net",
            board(&outline(), &[A, B, between]),
            8.0,
        ),
        ("round pads", board(&slot, &[near, far]), 10.6351),
    ] {
        let ours = creepage(&layout);
        println!("{name}: {ours:.4}, KiCad {kicad}");
        assert!((ours - kicad).abs() < 0.002 * kicad, "{name}: {ours}");
    }
}

#[test]
fn over_an_edge_the_side_of_the_board_counts() {
    let over = |ax: f64, ay: f64, bx: f64, by: f64| {
        let a = ("A", ax, ay, 2.0, 2.0, false, true);
        let b = ("B", bx, by, 2.0, 2.0, true, true);
        creepage(&board(&outline(), &[a, b]))
    };
    // Both setbacks and the thickness.
    let straight = over(4.0, 15.0, 5.0, 15.0);
    assert!((straight - (3.0 + THICK + 4.0)).abs() < 1e-9, "{straight}");
    // Off to the side it runs at an angle over all three.
    let angled = over(4.0, 12.0, 5.0, 18.0);
    let exact = (4.0 + THICK + 5.0_f64).hypot(6.0) - 2.0;
    assert!((angled - exact).abs() < 1e-9, "{angled} {exact}");
    // Near a corner it takes the better of both sides.
    let corner = over(3.0, 8.0, 8.0, 3.0);
    let exact = (3.0 + THICK + 8.0_f64).hypot(5.0) - 2.0;
    assert!((corner - exact).abs() < 1e-9, "{corner} {exact}");
}

/// Through a round hole the way winds down its side. Compared with every pair of places on the rim.
#[test]
fn through_a_hole_the_way_winds_down() {
    let edges = outline() + r#"(gr_circle (center 20 15) (end 23 15) (layer "Edge.Cuts"))"#;
    for (bx, by) in [(26.0, 15.0), (24.0, 20.0), (15.0, 17.0)] {
        let a = ("A", 14.0, 15.0, 1.0, 1.0, false, true);
        let b = ("B", bx, by, 1.0, 1.0, true, true);
        let way = apart(&board(&edges, &[a, b]), 0.0).creepage.unwrap();
        let rim = |k: i32| {
            let (s, c) = (f64::from(k) * std::f64::consts::TAU / 1440.0).sin_cos();
            [20.0 + 3.0 * c, 15.0 + 3.0 * s]
        };
        // None if the straight line from outside passes through the hole.
        let leg = |x: f64, y: f64, k: i32| {
            let [u, v] = rim(k);
            let outward = (x - u) * (u - 20.0) + (y - v) * (v - 15.0);
            (outward >= -1e-9).then(|| (x - u).hypot(y - v))
        };
        let from: Vec<_> = (0..1440)
            .filter_map(|k| Some((k, leg(14.0, 15.0, k)?)))
            .collect();
        let to: Vec<_> = (0..1440)
            .filter_map(|k| Some((k, leg(bx, by, k)?)))
            .collect();
        let mut best = f64::INFINITY;
        for (k, p) in &from {
            for (m, q) in &to {
                let turn = (k - m).abs().min(1440 - (k - m).abs());
                let along = 3.0 * f64::from(turn) * std::f64::consts::TAU / 1440.0;
                best = best.min(p + along.hypot(THICK) + q);
            }
        }
        println!("{:.4} {:.4}", way.mm, best - 1.0);
        assert!(
            (way.mm - (best - 1.0)).abs() < 0.002 * best,
            "{way:?} {best}"
        );
        let drawn: f64 = way
            .points
            .windows(2)
            .map(|p| {
                let flat = (p[0].at[0] - p[1].at[0]).hypot(p[0].at[1] - p[1].at[1]);
                flat.hypot(if p[0].back == p[1].back { 0.0 } else { THICK })
            })
            .sum();
        // Drawn across the hole on the way down, not around it.
        assert!(drawn <= way.mm + 1e-6 && drawn > 0.9 * way.mm, "{drawn}");
    }
}

#[test]
fn the_air_takes_the_short_way() {
    let slot = outline() + &rect(14.5, 10.0, 15.5, 20.0);
    let same = apart(&board(&slot, &[A, B]), 0.0);
    assert!((same.clearance.unwrap().mm - 8.0).abs() < 1e-9);
    // To the other side it goes through the slot, and without one over the edge.
    let below = ("B", 20.0, 15.0, 2.0, 2.0, true, false);
    let through = apart(&board(&slot, &[A, below]), 0.0);
    assert!((through.clearance.unwrap().mm - 8.0_f64.hypot(THICK)).abs() < 1e-9);
    let whole = apart(&board(&outline(), &[A, below]), 0.0);
    // To the left edge of the board, and back under the first pad.
    let over = whole.creepage.unwrap();
    assert!((over.mm - (9.0 + THICK + 19.0)).abs() < 1e-9);
    assert_eq!(whole.clearance.unwrap(), over);
}

#[test]
fn a_narrow_slot_is_bridged() {
    let slot = outline() + &rect(14.5, 10.0, 15.5, 20.0);
    let layout = board(&slot, &[A, B]);
    let mm = |groove| apart(&layout, groove).creepage.unwrap().mm;
    assert!((mm(1.2) - 8.0).abs() < 1e-9);
    assert!((mm(0.9) - 11.6301).abs() < 1e-3);
}

#[test]
fn copper_without_a_net_shortens_the_way() {
    let loose = ("", 15.0, 15.0, 3.0, 4.0, false, false);
    let mm = creepage(&board(&outline(), &[A, B, loose]));
    assert!((mm - 5.0).abs() < 1e-9, "{mm}");
}

#[test]
fn both_directions_agree_and_turning_changes_nothing() {
    let slot = outline() + &rect(14.5, 8.0, 15.5, 16.0) + &rect(12.0, 18.0, 24.0, 19.0);
    let ab = apart(&board(&slot, &[A, B]), 0.0);
    let swapped = [
        ("B", A.1, A.2, 2.0, 2.0, false, false),
        ("A", B.1, B.2, 2.0, 2.0, false, false),
    ];
    let ba = apart(&board(&slot, &swapped), 0.0);
    assert!((ab.creepage.unwrap().mm - ba.creepage.unwrap().mm).abs() < 1e-9);
}

/// Mains on the left of a transformer and an optocoupler, a low voltage on the right.
const SUPPLY: &str = "
    J1 Connector:Plug 230V 1=L 2=N
    D1 Device:D_Bridge KBP206 1=L 2=N 3=HV 4=GNDP
    C1 Device:C 22u/400V 1=HV 2=GNDP
    U1 x:SW TNY284 VIN:power_in=HV GND:power_in=GNDP FB:input=FB D:output=DRAIN
    T1 Device:Transformer_1P_1S EE16 1=HV 2=DRAIN >3=SEC >4=GND
    D2 Device:D SS34 1=SEC 2=+5V
    U2 Isolator:PC817 PC817 >1=LED >2=GND 3=GNDP 4=FB
    R1 Device:R 1k 1=+5V 2=LED
    C2 Device:C 2n2 1=GNDP 2=GND";

fn supply_board(gap: f64) -> BoardLayout {
    let x = 20.0 + gap;
    let pads: [P; 9] = [
        ("L", 5.0, 10.0, 2.0, 2.0, false, false),
        ("N", 5.0, 15.0, 2.0, 2.0, false, false),
        ("HV", 12.0, 10.0, 2.0, 2.0, false, false),
        ("GNDP", 19.0, 10.0, 2.0, 2.0, false, false),
        ("DRAIN", 12.0, 20.0, 2.0, 2.0, false, false),
        ("FB", 19.0, 20.0, 2.0, 2.0, false, false),
        ("SEC", x + 5.0, 10.0, 2.0, 2.0, false, false),
        ("GND", x + 1.0, 10.0, 2.0, 2.0, false, false),
        ("+5V", x + 5.0, 20.0, 2.0, 2.0, false, false),
    ];
    board(&outline(), &pads)
}

fn asked(figures: &[(&str, f64)]) -> Assumptions {
    let mut given = Assumptions::default();
    for net in ["L", "HV"] {
        given.set(
            About::Net(net),
            figure::PEAK_VOLTS,
            Some(Figure::Number(325.0)),
        );
    }
    for net in ["N", "GNDP"] {
        given.set(
            About::Net(net),
            figure::PEAK_VOLTS,
            Some(Figure::Number(0.0)),
        );
    }
    for (name, v) in figures {
        given.set(About::Board, name, Some(Figure::Number(*v)));
    }
    given
}

fn insulation(gap: f64, given: &Assumptions) -> Insulation {
    let copper = BoardCopper::new(supply_board(gap));
    judge_while(&common::sheet(SUPPLY), &copper, None, given, &mut || true).unwrap()
}

#[test]
fn a_barrier_is_held_against_what_is_asked_for() {
    let needs = [
        (figure::ISOLATION_CREEPAGE_MM, 6.4),
        (figure::ISOLATION_CLEARANCE_MM, 5.5),
    ];
    // Between the two: what lies across the transformer and the optocoupler is one barrier, and the
    // capacitor from one ground to the other does not join them.
    let short = insulation(6.0, &asked(&needs));
    let g = &short.gaps[0];
    assert_eq!(g.across, ["T1", "U2"]);
    assert_eq!(g.verdict, LoopVerdict::Bad);
    assert_eq!(g.volts, Some(325.0));
    assert!((g.creepage.as_ref().unwrap().mm - 6.0).abs() < 1e-9);
    assert!(
        g.headline.contains("6.00 mm creepage, 6.40 mm required"),
        "{}",
        g.headline
    );
    assert!(g.todo.contains("cut a slot"), "{}", g.todo);
    let wide = insulation(6.5, &asked(&needs));
    let g = wide.gaps.iter().find(|g| !g.across.is_empty()).unwrap();
    assert_eq!(g.verdict, LoopVerdict::Good);
}

#[test]
fn without_a_distance_there_is_no_verdict() {
    let open = insulation(6.0, &asked(&[]));
    assert!(open.gaps.iter().all(|g| g.verdict == LoopVerdict::Open));
    assert!(rules(&open).is_none());
    // Within the mains side, only nets that differ by enough are measured.
    let within: Vec<_> = open.gaps.iter().filter(|g| g.across.is_empty()).collect();
    assert!(!within.is_empty());
    assert!(within.iter().all(|g| g.volts == Some(325.0)));
    let low = insulation(6.0, &asked(&[(figure::WORKING_FROM_VOLTS, 400.0)]));
    assert!(low.gaps.iter().all(|g| !g.across.is_empty()));
}

#[test]
fn rules_replace_those_written_before() {
    let found = insulation(6.0, &asked(&[(figure::ISOLATION_CREEPAGE_MM, 6.4)]));
    let text = rules(&found).unwrap();
    assert!(text.contains("(constraint creepage (min 6.4mm))"));
    assert!(text.contains("A.NetName == 'GNDP'") && text.contains("B.NetName == 'GND'"));
    let mine = "(version 1)\n(rule \"mine\" (constraint clearance (min 1mm)))\n";
    let once = with_rules(Some(mine), &text);
    assert!(once.starts_with(mine.trim_end()));
    assert_eq!(with_rules(Some(&once), &text), once);
    assert_eq!(once.matches("probio 1").count(), 1);
}
