//! Design Review: that it says what the tools say, worst first, and what it left out.

#![allow(clippy::format_push_string, clippy::cast_precision_loss)]

use std::path::Path;

use probio_kicad::layout::read_layout;
use probio_kicad::{parse_kicad_sch_str, Assumptions, SchematicDocument};
use probio_sim::checks::{BoardFlows, PartHeat};
use probio_sim::copper::impedance::{self, ImpedanceQuestion};
use probio_sim::copper::review::{rank, review, Area, Reviewed, Tried};
use probio_sim::BoardCopper;

fn empty() -> (SchematicDocument, BoardCopper) {
    let doc = parse_kicad_sch_str(
        "(kicad_sch (version 20231120) (lib_symbols))",
        Path::new("t.kicad_sch"),
    )
    .unwrap();
    let board = r#"(kicad_pcb (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 ""))"#;
    (doc, BoardCopper::new(read_layout(board).unwrap()))
}

#[test]
fn an_empty_board_is_not_called_fine() {
    let (doc, copper) = empty();
    let of = Reviewed {
        tried: Tried::NOTHING,
        doc: &doc,
        copper: &copper,
        flows: None,
        plot: None,
        given: &Assumptions::default(),
    };
    for area in Area::ALL {
        let r = review(area, of, &mut || true).unwrap();
        println!("{r:?}");
        assert!(!r.left_out.is_empty() || r.judged.iter().all(|j| rank(j.verdict) == 2));
        assert!(
            review(area, of, &mut || false).is_none(),
            "it can be stopped"
        );
    }
}

/// Chips, a pair, two signals side by side, a supply with a capacitor, and a load that gets warm.
fn circuit() -> SchematicDocument {
    let nets = ["CLK", "DATA", "USB_DP", "USB_DM", "+3V3", "GND"];
    let mut symbols = String::new();
    let mut text = String::new();
    for (chip, kind, x) in [("U1", "output", 100), ("U2", "input", 200)] {
        let mut pins = String::new();
        for (k, net) in nets.iter().enumerate() {
            let kind = if k > 3 { "power_in" } else { kind };
            let y = 10 * k;
            pins += &format!(
                r#"(pin {kind} line (at 0 {y} 0) (length 0) (name "P{k}") (number "{}"))"#,
                k + 1
            );
            text += &format!(
                r#"(label "{net}" (at {x} {} 0) (uuid "{chip}{k}"))"#,
                200 - y
            );
        }
        symbols += &format!(r#"(symbol "Chip:{chip}" (symbol "s_1_1" {pins}))"#);
        text += &format!(
            r#"(symbol (lib_id "Chip:{chip}") (at {x} 200 0) (unit 1) (uuid "{chip}") (property "Reference" "{chip}") (property "Value" "X"))"#
        );
    }
    let two = |name: &str| {
        format!(
            r#"(symbol "Device:{name}" (symbol "{name}_1_1" (pin passive line (at 0 0 0) (length 0) (name "~") (number "1")) (pin passive line (at 0 5 0) (length 0) (name "~") (number "2"))))"#
        )
    };
    symbols += &two("C");
    text += r#"(symbol (lib_id "Device:C") (at 300 100 0) (unit 1) (uuid "c") (property "Reference" "C1") (property "Value" "100n") (property "Footprint" "C_0402"))
        (label "+3V3" (at 300 100 0) (uuid "ca")) (label "GND" (at 300 95 0) (uuid "cb"))"#;
    parse_kicad_sch_str(
        &format!("(kicad_sch (version 20231120) (lib_symbols {symbols}) {text})"),
        Path::new("t.kicad_sch"),
    )
    .unwrap()
}

/// The same circuit on `count` layers in 1.6 mm, its signals on layer `on` with ground on every other one.
fn board(count: usize, on: usize) -> BoardCopper {
    let name = |k: usize| match k {
        0 => "F.Cu".to_string(),
        k if k + 1 == count => "B.Cu".to_string(),
        k => format!("In{k}.Cu"),
    };
    let mut layers = String::new();
    let mut stack = String::new();
    let gap = (1.6 - 0.035 * count as f64) / (count.max(2) - 1) as f64;
    for k in 0..count {
        let id = if k > 0 && k + 1 == count { 31 } else { k };
        layers += &format!(r#"({id} "{}" signal)"#, name(k));
        stack += &format!(r#"(layer "{}" (type "copper") (thickness 0.035))"#, name(k));
        if k + 1 < count || count == 1 {
            stack += &format!(
                r#"(layer "dielectric {k}" (type "core") (thickness {gap}) (epsilon_r 4.3) (loss_tangent 0.02))"#
            );
        }
    }
    let mut text = format!(
        r#"(kicad_pcb (general (thickness 1.6)) (layers {layers}) (setup (stackup {stack})) (gr_rect (start 0 0) (end 80 50) (layer "Edge.Cuts"))"#
    );
    // Pads go through the board, so that any layer reaches them.
    let mut pad = |part: &str, pin: usize, x: f64, y: f64, net: &str| {
        text += &format!(
            r#"(footprint "p" (layer "F.Cu") (at {x} {y}) (property "Reference" "{part}") (pad "{pin}" thru_hole circle (at 0 0) (size 0.4 0.4) (drill 0.2) (layers "*.Cu") (net "{net}")))"#
        );
    };
    let rows = [
        ("CLK", 10.0),
        ("DATA", 10.5),
        ("USB_DP", 20.0),
        ("USB_DM", 20.5),
        ("+3V3", 30.0),
    ];
    for (k, (net, y)) in rows.iter().enumerate() {
        pad("U1", k + 1, 10.0, *y, net);
        pad("U2", k + 1, 60.0, *y, net);
    }
    pad("U1", 6, 10.0, 34.0, "GND");
    pad("U2", 6, 60.0, 34.0, "GND");
    pad("C1", 1, 56.0, 30.0, "+3V3");
    pad("C1", 2, 56.0, 34.0, "GND");
    for (k, (net, y)) in rows.iter().enumerate() {
        text += &format!(
            r#"(segment (start 10 {y}) (end 60 {y}) (width 0.2) (layer "{}") (net "{net}") (uuid "t{k}"))"#,
            name(on)
        );
    }
    let ground = |layer: &str, y: [f64; 2]| {
        format!(
            r#"(zone (net "GND") (net_name "GND") (layer "{layer}") (filled_polygon (layer "{layer}") (pts (xy 1 {0}) (xy 79 {0}) (xy 79 {1}) (xy 1 {1}))))"#,
            y[0], y[1]
        )
    };
    for k in (0..count).filter(|k| *k != on) {
        text += &ground(&name(k), [1.0, 49.0]);
    }
    text += &ground(&name(on), [33.0, 49.0]);
    text += ")";
    BoardCopper::new(read_layout(&text).unwrap())
}

#[test]
fn every_tool_works_on_one_to_ten_layers() {
    let doc = circuit();
    let given: Assumptions = Assumptions::default();
    let flows = BoardFlows {
        heat: vec![PartHeat {
            part: "U2".into(),
            watts: 0.5,
        }],
        ..BoardFlows::default()
    };
    let mut ohms = Vec::new();
    for count in [1, 2, 4, 6, 10] {
        for on in if count > 2 {
            vec![0, count / 2]
        } else {
            vec![0]
        } {
            let copper = board(count, on);
            assert_eq!(copper.layout.layers.len(), count);
            let of = Reviewed {
                tried: Tried::NOTHING,
                doc: &doc,
                copper: &copper,
                flows: Some(&flows),
                plot: None,
                given: &given,
            };
            let mut seen = Vec::new();
            for area in Area::ALL {
                let began = std::time::Instant::now();
                let r = review(area, of, &mut || true).unwrap();
                for j in &r.judged {
                    println!(
                        "{count} layers, on {on}: {:?} {} | {} ({:.0?})",
                        j.verdict,
                        j.headline,
                        j.because,
                        began.elapsed()
                    );
                    let said = format!("{} {} {}", j.headline, j.because, j.todo);
                    assert!(!said.contains("NaN") && !said.contains("inf "), "{said}");
                }
                if !r.judged.is_empty() {
                    seen.push(area);
                }
            }
            assert!(
                [Area::Pairs, Area::Crosstalk, Area::Supplies, Area::Heat]
                    .iter()
                    .all(|a| seen.contains(a)),
                "{count} layers, on {on}: only {seen:?}"
            );
            let ask = ImpedanceQuestion {
                net: Some("CLK".into()),
                ..ImpedanceQuestion::default()
            };
            let r = impedance::judge(&doc, &copper, &ask).unwrap();
            println!("{count} layers, on {on}: {:?}", r.ohm);
            ohms.push((count, on, r.ohm));
        }
    }
    // The closer the planes, the lower, and lower still between two of them.
    let ohm = |count: usize, inner: bool| {
        let all = ohms
            .iter()
            .find(|(c, on, _)| *c == count && (*on > 0) == inner);
        all.unwrap().2.unwrap()[0]
    };
    for (more, less) in [(2, 4), (4, 6), (6, 10)] {
        assert!(ohm(more, false) > ohm(less, false), "{more} and {less}");
    }
    for count in [4, 6, 10] {
        assert!(ohm(count, true) < ohm(count, false), "{count}");
    }
}
