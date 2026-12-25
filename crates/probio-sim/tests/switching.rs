//! Finding power stages, solving their loops, and making them smaller.

use std::fmt::Write as _;
use std::path::Path;

use probio_kicad::layout::read_layout;
use probio_kicad::{parse_kicad_sch_str, SchematicDocument};
use probio_sim::copper::switching::{
    improve, inspect, rail_volts, stages, FixKind, Given, LoopReport, LoopVerdict, Stage, StageKind,
};
use probio_sim::copper::BoardCopper;

/// Library, reference, value, and pins as name and net. Pins are numbered from 1.
type Part<'a> = (&'a str, &'a str, &'a str, &'a [(&'a str, &'a str)]);

fn schematic(parts: &[Part]) -> SchematicDocument {
    let (mut library, mut placed) = (String::new(), String::new());
    let mut known: Vec<&str> = Vec::new();
    for (k, (lib, reference, value, pins)) in parts.iter().enumerate() {
        if !known.contains(lib) {
            known.push(lib);
            let mut drawn = String::new();
            for (n, (name, _)) in pins.iter().enumerate() {
                let (at, number) = (10 * n, n + 1);
                let _ = write!(
                    drawn,
                    r#"(pin passive line (at 0 {at} 0) (length 0) (name "{name}") (number "{number}"))"#
                );
            }
            let _ = write!(library, r#"(symbol "{lib}" (symbol "s_1_1" {drawn}))"#);
        }
        let x = 100 * (k + 1);
        let _ = write!(
            placed,
            r#"(symbol (lib_id "{lib}") (at {x} 200 0) (unit 1) (uuid "{reference}") (property "Reference" "{reference}") (property "Value" "{value}"))"#
        );
        for (n, (_, net)) in pins.iter().enumerate() {
            let y = 200 - 10 * n;
            let _ = write!(
                placed,
                r#"(label "{net}" (at {x} {y} 0) (uuid "{reference}{n}"))"#
            );
        }
    }
    let text = format!("(kicad_sch (version 20231120) (lib_symbols {library}) {placed})");
    parse_kicad_sch_str(&text, Path::new("t.kicad_sch")).unwrap()
}

const FET: &str = "Device:Q_NMOS_DGS";

fn buck() -> SchematicDocument {
    schematic(&[
        (
            "Regulator_Switching:TPS54331D",
            "U1",
            "TPS54331D",
            &[("VIN", "+12V"), ("GND", "GND"), ("SW", "SW")],
        ),
        ("Device:C", "C1", "10u", &[("1", "+12V"), ("2", "GND")]),
        ("Device:L", "L1", "10u", &[("1", "SW"), ("2", "+5V")]),
        ("Device:C", "C2", "22u", &[("1", "+5V"), ("2", "GND")]),
    ])
}

#[test]
fn a_chip_with_two_switching_pins_and_small_letters_is_found() {
    let doc = schematic(&[
        (
            "antmicroDCDCConverters:SIC431AED-T1-GE3",
            "U1",
            "SIC431AED-T1-GE3",
            &[
                ("PHASE", "PHASE"),
                ("V_{IN}", "+12V"),
                ("P_{GND}", "GND"),
                ("SW", "SW"),
                ("BOOT", "BOOT"),
            ],
        ),
        ("Device:C", "C1", "100n", &[("1", "BOOT"), ("2", "PHASE")]),
        ("Device:C", "C2", "10u", &[("1", "+12V"), ("2", "GND")]),
        ("Device:L", "L1", "1u", &[("1", "SW"), ("2", "+5V")]),
    ]);
    let found = stages(&doc);
    assert_eq!(found.len(), 1);
    assert!(found[0].kind == StageKind::StepDown && found[0].capacitors == ["C2"]);
}

/// The chip with its input pins at the top, and its capacitor `far` millimetres above them.
fn board(far: f64, layers: usize, more: &str) -> BoardCopper {
    let pad = |name: &str, number: u8, x: f64, y: f64, net: &str| {
        format!(
            r#"(footprint "p" (layer "F.Cu") (at {x} {y}) (property "Reference" "{name}")
               (pad "{number}" smd rect (at 0 0) (size 0.8 0.8) (layers "F.Cu") (net "{net}")))"#
        )
    };
    let track = |a: [f64; 2], b: [f64; 2], net: &str| {
        format!(
            r#"(segment (start {} {}) (end {} {}) (width 0.8) (layer "F.Cu") (net "{net}"))"#,
            a[0], a[1], b[0], b[1]
        )
    };
    let y = 50.0 - far;
    let stack = [
        r#"(0 "F.Cu" signal) (2 "B.Cu" signal)"#,
        r#"(0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal)"#,
    ][usize::from(layers > 2)];
    let text = format!(
        r"(kicad_pcb (general (thickness 1.6)) (layers {stack}) {} {} {} {} {} {} {} {} {more})",
        pad("U1", 1, 50.0, 50.0, "+12V"),
        pad("U1", 2, 53.0, 50.0, "GND"),
        pad("U1", 3, 50.0, 55.0, "SW"),
        pad("L1", 1, 50.0, 62.0, "SW"),
        pad("C1", 1, 50.0, y, "+12V"),
        pad("C1", 2, 53.0, y, "GND"),
        track([50.0, 50.0], [50.0, y], "+12V"),
        track([53.0, 50.0], [53.0, y], "GND"),
    );
    BoardCopper::new(read_layout(&text).unwrap())
}

fn solve(doc: &SchematicDocument, board: &BoardCopper) -> (Stage, LoopReport) {
    let stage = stages(doc).remove(0);
    let given = Given {
        rail_volts: rail_volts(doc, &stage),
        ..Given::default()
    };
    let report = inspect(doc, Some(board), &stage, &given, &mut |_| true).unwrap();
    (stage, report)
}

#[test]
fn stages_are_found_and_loads_are_not() {
    let doc = buck();
    let found = stages(&doc);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, StageKind::StepDown);
    assert_eq!(
        (found[0].upper.as_str(), found[0].lower.as_str()),
        ("U1", "U1")
    );
    assert_eq!(found[0].capacitors, ["C1"]);
    assert_eq!(rail_volts(&doc, &found[0]), Some(12.0));

    // Two transistors over a resistor that measures current.
    let bridge = schematic(&[
        (
            FET,
            "Q1",
            "IRF540",
            &[("D", "+24V"), ("G", "G1"), ("S", "OUT")],
        ),
        (
            FET,
            "Q2",
            "IRF540",
            &[("D", "OUT"), ("G", "G2"), ("S", "SENSE")],
        ),
        ("Device:R", "R1", "0.01", &[("1", "SENSE"), ("2", "GND")]),
        ("Device:C", "C1", "1u", &[("1", "+24V"), ("2", "GND")]),
    ]);
    let found = stages(&bridge);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, StageKind::HalfBridge);
    assert_eq!(
        (found[0].upper.as_str(), found[0].lower.as_str()),
        ("Q1", "Q2")
    );
    assert_eq!(found[0].shunt.as_ref().unwrap().0, "R1");

    // A step-up converter of parts.
    let boost = schematic(&[
        ("Device:L", "L1", "10u", &[("1", "+5V"), ("2", "SW")]),
        (
            FET,
            "Q1",
            "IRF540",
            &[("D", "SW"), ("G", "G1"), ("S", "GND")],
        ),
        ("Device:D", "D1", "SS34", &[("K", "+12V"), ("A", "SW")]),
        ("Device:C", "C1", "10u", &[("1", "+12V"), ("2", "GND")]),
    ]);
    let found = stages(&boost);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, StageKind::StepUp);
    assert_eq!(
        (found[0].upper.as_str(), found[0].lower.as_str()),
        ("D1", "Q1")
    );

    // A coil with its diode across it, and diodes that protect a signal.
    let load = schematic(&[
        ("Device:L", "L1", "10m", &[("1", "+12V"), ("2", "DRV")]),
        ("Device:D", "D1", "1N4148", &[("K", "+12V"), ("A", "DRV")]),
        (
            FET,
            "Q1",
            "2N7002",
            &[("D", "DRV"), ("G", "G1"), ("S", "GND")],
        ),
        ("Device:D", "D2", "1N4148", &[("K", "+3V3"), ("A", "SIG")]),
        ("Device:D", "D3", "1N4148", &[("K", "SIG"), ("A", "GND")]),
        ("Device:L", "L2", "1u", &[("1", "SIG"), ("2", "IN")]),
    ]);
    assert_eq!(stages(&load), []);
}

#[test]
fn a_far_capacitor_makes_a_large_loop_and_moving_it_helps() {
    let doc = buck();
    let (_, near) = solve(&doc, &board(3.0, 2, ""));
    let far_board = board(18.0, 2, "");
    let (_, far) = solve(&doc, &far_board);
    let nh = |r: &LoopReport| r.copper.as_ref().unwrap().nanohenries;
    println!("{:.2} and {:.2} nH", nh(&near), nh(&far));
    // Two strips 3 mm apart, 0.4·ln(distance / own mean distance) nH for each millimetre more, and
    // a little less as fast current keeps to the sides that face each other.
    let known = 0.4 * (3.0_f64 / (0.2235 * 0.835)).ln();
    let slope = (nh(&far) - nh(&near)) / 15.0;
    assert!((0.9..1.0).contains(&(slope / known)), "{slope} {known}");
    assert_eq!(far.verdict, LoopVerdict::Risky, "{far:?}");
    let ring = far.ringing.unwrap();
    assert!(ring.peak_volts[0] >= 12.0 && ring.peak_volts[1] <= 24.0);
    assert!(ring.megahertz[0] < ring.megahertz[1]);
    assert!(near.ringing.unwrap().peak_volts[1] < ring.peak_volts[1]);

    let given = Given {
        rail_volts: Some(12.0),
        ..Given::default()
    };
    let fixes = improve(&doc, &far_board, &far, &given, &mut |_| true).unwrap();
    for f in &fixes {
        println!("{:?} {} {:.2} nH", f.kind, f.what, f.nanohenries);
    }
    let moved = fixes.iter().find(|f| f.kind == FixKind::MoveCapacitor);
    assert!(moved.unwrap().nanohenries < 0.4 * nh(&far));
    let plane = fixes.iter().find(|f| f.kind == FixKind::AddPlane).unwrap();
    assert!(plane.nanohenries < nh(&far) && plane.what == "B.Cu");

    // The nearer the plane, the more it does.
    let four = board(18.0, 4, "");
    let (_, before) = solve(&doc, &four);
    let fixes = improve(&doc, &four, &before, &given, &mut |_| true).unwrap();
    let closer = fixes.iter().find(|f| f.kind == FixKind::AddPlane).unwrap();
    assert!(closer.nanohenries < 0.8 * plane.nanohenries, "{closer:?}");
}

#[test]
fn pieces_add_up_to_the_loop() {
    let (_, r) = solve(&buck(), &board(10.0, 2, ""));
    let copper = r.copper.unwrap();
    let sum: f64 = copper.pieces.iter().map(|p| p.nanohenries).sum();
    assert!((sum / copper.nanohenries - 1.0).abs() < 0.02, "{copper:?}");
    let shares: f64 = copper.capacitors.iter().map(|c| c.share).sum();
    assert!((shares - 1.0).abs() < 1e-9);
    assert!(copper.map.layers.iter().any(|(layer, _)| *layer == 0));
}

#[test]
fn what_is_missing_is_said() {
    let doc = buck();
    let stage = stages(&doc).remove(0);
    let given = Given::default();
    let none = inspect(&doc, None, &stage, &given, &mut |_| true).unwrap();
    assert_eq!(none.verdict, LoopVerdict::Open);
    assert!(
        none.target_nh.is_some_and(|t| t > 0.5 && t < 20.0),
        "{none:?}"
    );
    assert!(none.headline.contains("nH"), "{}", none.headline);

    // The capacitor is at the other end of the board.
    let (_, lost) = solve(&doc, &board(80.0, 2, ""));
    assert_eq!(lost.verdict, LoopVerdict::Bad);
    assert!(lost.because.contains("80 mm away"), "{}", lost.because);

    // Ground is cut.
    let mut cut = board(5.0, 2, "").layout;
    cut.tracks.retain(|t| cut.nets[t.net] != "GND");
    let (_, open) = solve(&doc, &BoardCopper::new(cut));
    assert_eq!(open.verdict, LoopVerdict::Open);
    assert!(open.because.contains("not routed"), "{}", open.because);

    assert!(
        inspect(&doc, Some(&board(5.0, 2, "")), &stage, &given, &mut |_| {
            false
        })
        .is_none()
    );
}

#[test]
fn a_rating_decides() {
    let doc = buck();
    let layout = board(18.0, 2, "");
    let stage = stages(&doc).remove(0);
    // Known figures leave little of the range.
    let given = |edge: f64| Given {
        rail_volts: Some(12.0),
        edge_ns: Some(edge),
        node_pf: Some(100.0),
    };
    let ask = |edge| inspect(&doc, Some(&layout), &stage, &given(edge), &mut |_| true).unwrap();
    let (fast, slow) = (ask(1.0), ask(30.0));
    assert!(!fast.switches.edge_assumed && !fast.switches.node_assumed);
    assert!(fast.ringing.unwrap().peak_volts[1] > slow.ringing.unwrap().peak_volts[1]);
    assert_eq!(slow.verdict, LoopVerdict::Good);
    let snubber = fast.snubber.unwrap();
    assert!((snubber.1 - 300e-12).abs() < 1e-15 && snubber.0 > 1.0);
}
