//! A memory bus whose delays and margins are known.

#![allow(clippy::format_push_string)]

use std::path::Path;

use probio_kicad::layout::read_layout;
use probio_kicad::{figure, parse_kicad_sch_str, About, Figure, SchematicDocument};
use probio_sim::copper::memory::{judge, judge_while, MemoryKind, MemoryQuestion, MemoryReport};
use probio_sim::copper::switching::LoopVerdict;
use probio_sim::copper::BoardCopper;

const NETS: [&str; 16] = [
    "DQ0", "DQ1", "DQ2", "DQ3", "DQ4", "DQ5", "DQ6", "DQ7", "DM0", "DQS0_P", "DQS0_N", "CK_P",
    "CK_N", "A0", "A1", "CKE",
];

/// The controller `U1` and the memory `U2` on all nets.
fn schematic() -> SchematicDocument {
    let mut pins = String::new();
    for k in 0..NETS.len() {
        pins += &format!(
            r#"(pin bidirectional line (at 0 -{} 0) (length 0) (name "P{k}") (number "{k}"))"#,
            10 * k
        );
    }
    let mut text = format!(
        r#"(kicad_sch (version 20231120) (lib_symbols (symbol "Chip:M" (symbol "s_1_1" {pins})))"#
    );
    for (part, x) in [("U1", 100), ("U2", 300)] {
        text += &format!(
            r#"(symbol (lib_id "Chip:M") (at {x} 100 0) (unit 1) (uuid "{part}") (property "Reference" "{part}") (property "Value" "X"))"#
        );
        for (k, net) in NETS.iter().enumerate() {
            text += &format!(
                r#"(label "DDR_{net}" (at {x} {} 0) (uuid "{part}{k}"))"#,
                100 + 10 * k
            );
        }
    }
    parse_kicad_sch_str(&(text + ")"), Path::new("t.kicad_sch")).unwrap()
}

/// Straight tracks of 60 Ω, 40 mm long and longer by so much, over a plane 0.2 mm below.
fn board(longer: &[(&str, f64)]) -> BoardCopper {
    let long = |net: &str| 40.0 + longer.iter().find(|l| l.0 == net).map_or(0.0, |l| l.1);
    let (mut copper, mut ends) = (String::new(), [String::new(), String::new()]);
    for (k, net) in NETS.iter().enumerate() {
        let y = 5 + 3 * k;
        copper += &format!(
            r#"(segment (start 10 {y}) (end {} {y}) (width 0.27) (layer "F.Cu") (net "DDR_{net}"))"#,
            10.0 + long(net)
        );
        for (end, x) in ends.iter_mut().zip([0.0, long(net)]) {
            *end += &format!(
                r#"(pad "{k}" smd rect (at {x} {y}) (size 0.2 0.2) (layers "F.Cu") (net "DDR_{net}"))"#
            );
        }
    }
    for (part, pads) in ["U1", "U2"].iter().zip(&ends) {
        copper += &format!(
            r#"(footprint "p" (layer "F.Cu") (at 10 0) (property "Reference" "{part}") {pads})"#
        );
    }
    let text = format!(
        r#"(kicad_pcb (general (thickness 0.27)) (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
        (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035)) (layer "dielectric 1" (type "core") (thickness 0.2) (epsilon_r 4.3) (loss_tangent 0.001)) (layer "B.Cu" (type "copper") (thickness 0.035))))
        (gr_rect (start 0 0) (end 200 80) (layer "Edge.Cuts")) {copper}
        (zone (net "GND") (net_name "GND") (layer "B.Cu") (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 200 0) (xy 200 80) (xy 0 80)))))"#
    );
    BoardCopper::new(read_layout(&text).unwrap())
}

fn question(figures: &[(&str, Figure)]) -> MemoryQuestion {
    let mut q = MemoryQuestion::default();
    for (key, value) in figures {
        q.given.set(About::Part("U2"), key, Some(value.clone()));
    }
    q
}

fn margins(r: &MemoryReport, name: &str) -> [f64; 2] {
    let mut bits = r.lanes.iter().chain(&r.address).flat_map(|l| &l.bits);
    bits.find(|b| b.name == name).unwrap().margin_ps.unwrap()
}

#[test]
fn delays_and_margins_are_those_of_the_lengths() {
    let doc = schematic();
    let r = judge(&doc, &board(&[("DQ3", 10.0), ("A1", -5.0)]), &question(&[])).unwrap();
    assert_eq!((r.controller.as_str(), r.memory.as_str()), ("U1", "U2"));
    assert_eq!(
        (r.kind, r.is_kind_guess, r.verdict),
        (MemoryKind::Ddr3, true, LoopVerdict::Open)
    );
    assert_eq!((r.lanes.len(), r.address.len()), (1, 1));
    let lane = &r.lanes[0];
    assert_eq!((lane.bits.len(), lane.strobe.len()), (9, 2));
    // Hammerstad's formula for a microstrip with this width gives 5.95 ps/mm.
    let late = lane.bits[3].late_ps.unwrap();
    assert!((late - 59.5).abs() < 1.8, "{late}");
    assert!(lane.bits[0].late_ps.unwrap().abs() < 0.5);
    assert!((lane.spread_ps.unwrap() - late).abs() < 0.5);
    // What the others lack to arrive with it.
    let add = lane.bits[0].add_mm.unwrap();
    assert!(
        (add - 10.0).abs() < 0.1 && lane.bits[3].add_mm.unwrap() < 0.01,
        "{add}"
    );
    // On a line with a matched end all edges are nearly alike, and a bit of 625 ps lacks little more than
    // what the memory asks for: 160 ps before the strobe and 145 ps after.
    let even = margins(&r, "DQ0");
    assert!(
        (0.0..15.0).contains(&(152.5 - even[0])) && (0.0..15.0).contains(&(167.5 - even[1])),
        "{even:?}"
    );
    let off = margins(&r, "DQ3");
    // Echoes come back at another time on the longer line, which moves edges by a few ps.
    assert!((even[0] - off[0] - late).abs() < 20.0, "{off:?}");
    assert!((off[1] - even[1] - late).abs() < 20.0, "{off:?}");
    // Addresses have a whole clock.
    let early = r.address[0]
        .bits
        .iter()
        .find(|b| b.name == "A1")
        .unwrap()
        .late_ps
        .unwrap();
    let a1 = margins(&r, "A1");
    assert!((a1[0] - (625.0 - early - 220.0)).abs() < 1e-6 && early < -28.0);
    // The eye is that of the worst net, and its frame that of the memory.
    let eye = r.eye.unwrap();
    assert_eq!((eye.name.as_str(), r.net.as_str()), ("DQ3", "DDR_DQ3"));
    assert!((eye.clear[0][0] + 0.160).abs() < 1e-9 && (eye.reference_v - 0.75).abs() < 1e-9);
    assert!(r.todo.contains("IBIS file of U1"));
}

#[test]
fn what_is_said_about_the_memory_counts() {
    let (doc, copper) = (schematic(), board(&[("DQ3", 10.0)]));
    let kind = |k: &str| (figure::MEMORY_KIND, Figure::Text(k.into()));
    let ask = |f: &[(&str, Figure)]| judge(&doc, &copper, &question(f)).unwrap();
    let even = ask(&[]);
    let off = ask(&[(figure::STROBE_ERROR_SECONDS, Figure::Number(50e-12))]);
    let lost = margins(&even, "DQ1")[0] - margins(&off, "DQ1")[0];
    assert!((lost - 50.0).abs() < 1e-6, "{lost}");
    // At half the rate a bit is twice as long.
    let slow = ask(&[(figure::MEMORY_RATE, Figure::Number(800.0))]);
    assert!((slow.ui_ps - 1250.0).abs() < 1e-9);
    // Every edge is over before the next, so 250 ps to either side are all that a bit lacks.
    let whole = margins(&slow, "DQ1");
    assert!(whole.iter().all(|m| (m - 375.0).abs() < 4.0), "{whole:?}");
    let late = slow.lanes[0].bits[3].late_ps.unwrap();
    let off = margins(&slow, "DQ3");
    assert!(
        late > 57.0 && (whole[0] - off[0] - late).abs() < 4.0,
        "{off:?}"
    );
    assert!((off[1] - whole[1] - late).abs() < 4.0, "{off:?}");
    // DDR4 is pulled up to its supply, so the middle of the eye is above half of it.
    let four = ask(&[kind("ddr4")]);
    assert!(!four.is_kind_guess && (four.rate - 2400.0).abs() < 1e-9);
    let middle = four.eye.as_ref().unwrap().reference_v;
    assert!((0.75..0.95).contains(&middle), "{middle}");
    // Only delays where nothing is known.
    for r in [
        ask(&[kind("other")]),
        ask(&[(figure::MEMORY_RATE, Figure::Number(2133.0))]),
    ] {
        assert!(r.eye.is_none() && r.lanes[0].bits.iter().all(|b| b.margin_ps.is_none()));
        assert!(
            r.because.contains("Only delays are compared") && r.lanes[0].bits[0].late_ps.is_some()
        );
    }
}

#[test]
fn wrong_questions_and_stops_say_so() {
    let (doc, copper) = (schematic(), board(&[]));
    let ask = |part: Option<&str>, net: Option<&str>| {
        judge(
            &doc,
            &copper,
            &MemoryQuestion {
                part: part.map(Into::into),
                net: net.map(Into::into),
                ..MemoryQuestion::default()
            },
        )
    };
    assert!(ask(None, Some("CLK"))
        .unwrap_err()
        .contains("belongs to no memory"));
    assert!(ask(Some("U1"), None).unwrap_err().contains("is no memory"));
    let r = ask(None, Some("DDR_DQ6")).unwrap();
    assert_eq!(
        (r.net.as_str(), r.eye.unwrap().name.as_str()),
        ("DDR_DQ6", "DQ6")
    );
    let mut last = 0.0;
    let stopped = judge_while(&doc, &copper, &question(&[]), &mut |share| {
        last = share;
        share < 0.8
    });
    assert!(stopped.is_err() && (0.8..0.9).contains(&last), "{last}");
}
