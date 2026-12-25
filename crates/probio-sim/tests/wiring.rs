//! A circuit with the copper of its board in it, run in ngspice.

use std::path::Path;
use std::sync::Arc;

use probio_kicad::layout::read_layout;
use probio_kicad::{parse_kicad_sch_str, SchematicDocument};
use probio_sim::copper::wiring::{Effort, Wiring};
use probio_sim::copper::BoardCopper;
use probio_sim::{
    build_spice_deck, discover_environment, AcSweepKind, AnalysisConfig, DeckOptions,
    WarmWorkerClient,
};

/// 10 V into a loop of 1 mm track, 10 × 5 mm, closed by a 1 Ω resistor.
fn schematic(source: &str) -> SchematicDocument {
    schematic_with(source, "R", "1")
}

fn schematic_with(source: &str, load: &str, value: &str) -> SchematicDocument {
    let part = |lib: &str, reference: &str, value: &str, x: u32, nets: [&str; 2]| {
        format!(
            r#"(symbol (lib_id "{lib}") (at {x} 100 0) (unit 1) (uuid "{reference}") (property "Reference" "{reference}") (property "Value" "{value}"))
               (label "{}" (at {x} 100 0) (uuid "{reference}a")) (label "{}" (at {x} 90 0) (uuid "{reference}b"))"#,
            nets[0], nets[1]
        )
    };
    let library = |name: &str| {
        format!(
            r#"(symbol "{name}" (symbol "s_1_1"
                (pin passive line (at 0 0 0) (length 0) (name "+") (number "1"))
                (pin passive line (at 0 10 0) (length 0) (name "-") (number "2"))))"#
        )
    };
    let text = format!(
        "(kicad_sch (version 20231120) (lib_symbols {} {}) {} {})",
        library("Simulation_SPICE:VDC"),
        library(&format!("Device:{load}")),
        part("Simulation_SPICE:VDC", "V1", source, 100, ["IN", "GND"]),
        part(
            &format!("Device:{load}"),
            &format!("{load}1"),
            value,
            200,
            ["IN", "GND"]
        ),
    );
    parse_kicad_sch_str(&text, Path::new("t.kicad_sch")).unwrap()
}

fn copper(tracks: &str) -> BoardCopper {
    copper_to("R1", tracks)
}

fn copper_to(load: &str, tracks: &str) -> BoardCopper {
    let pad = |name: &str, x: f64, y: f64, number: u8, net: &str| {
        format!(
            r#"(footprint "p" (layer "F.Cu") (at {x} {y}) (property "Reference" "{name}")
               (pad "{number}" smd rect (at 0 0) (size 0.5 1) (layers "F.Cu") (net "{net}")))"#
        )
    };
    let text = format!(
        r#"(kicad_pcb (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
           {} {} {} {} {tracks})"#,
        pad("V1", 0.0, 0.0, 1, "IN"),
        pad("V1", 0.0, 5.0, 2, "GND"),
        pad(load, 10.0, 0.5, 1, "IN"),
        pad(load, 10.0, 4.5, 2, "GND"),
    );
    BoardCopper::new(read_layout(&text).unwrap())
}

const LOOP: &str = r#"
    (segment (start 0 0) (end 10 0) (width 1) (layer "F.Cu") (net "IN"))
    (segment (start 0 5) (end 10 5) (width 1) (layer "F.Cu") (net "GND"))"#;

fn deck(doc: &SchematicDocument, wiring: Option<Wiring>, analysis: &AnalysisConfig) -> String {
    let opts = DeckOptions {
        wiring: wiring.map(Arc::new),
        inject_ammeters: true,
        ..DeckOptions::default()
    };
    build_spice_deck(doc, analysis, &opts).unwrap().spice_deck
}

#[test]
fn every_part_gets_its_place_on_the_copper() {
    let doc = schematic("dc 10 ac 1");
    let wiring = Wiring::of(&doc, &copper(LOOP), Effort::default(), &mut |_| true).unwrap();
    assert_eq!(wiring.nets.len(), 2);
    assert!(wiring.unrouted.is_empty());
    // 10 mm of 1 mm wide 35 µm copper, less the ends.
    for net in &wiring.nets {
        assert!(
            (net.ohms[0][0] / 0.005 - 1.0).abs() < 0.08,
            "{:?}",
            net.ohms
        );
    }
    assert!(Wiring::of(&doc, &copper(LOOP), Effort::default(), &mut |_| false).is_none());
}

#[test]
fn a_net_without_copper_stays_ideal_and_is_named() {
    let doc = schematic("dc 10");
    let half = LOOP.lines().take(2).collect::<String>();
    let wiring = Wiring::of(&doc, &copper(&half), Effort::default(), &mut |_| true).unwrap();
    assert_eq!(wiring.nets.len(), 1);
    assert_eq!(
        wiring.unrouted,
        [("GND".to_string(), vec!["R1".to_string()])]
    );
    deck(&doc, Some(wiring), &AnalysisConfig::OperatingPoint);
}

#[test]
fn ngspice_sees_the_inductance_of_the_loop() {
    let env = discover_environment();
    let (Some(bin), Some(lib)) = (env.worker_bin_path, env.libngspice_path) else {
        eprintln!("skipped: ngspice or the worker binary is not available");
        return;
    };
    let mut worker = WarmWorkerClient::spawn(bin, Some(lib)).unwrap();
    let doc = schematic("dc 10 ac 1");
    let wiring = Wiring::of(&doc, &copper(LOOP), Effort::default(), &mut |_| true).unwrap();
    let hertz = 5e7;
    let ac = AnalysisConfig::AcSmallSignal {
        sweep: AcSweepKind::Decade,
        points: 1,
        f_start_hz: hertz,
        f_stop_hz: hertz,
    };
    let text = deck(&doc, Some(wiring), &ac);
    println!("{text}");
    let plots = worker.run_deck(&text, "wiring").unwrap().0.plots;
    let amps = plots[0].find_trace("v1#branch").unwrap();
    let probio_core::signal::TraceValues::Complex(v) = &amps.values else {
        panic!("not complex");
    };
    let amps = v[0].0.hypot(v[0].1);
    // Two sides of the loop. The third is the resistor, which has no inductance here.
    let nh = (1.0 / amps / amps - 1.01_f64.powi(2)).sqrt() / (std::f64::consts::TAU * hertz) * 1e9;
    println!("{nh:.2} nH");
    // Two parallel bars, 10 mm long and 5 mm apart: 2·(own − mutual) after Grover.
    let long = 9.5_f64;
    let own = 0.2 * long * ((2.0 * long / 1.035).ln() + 0.5 + 0.2235 * 1.035 / long);
    let r = 5.0 / long;
    let mutual = 0.2 * long * ((1.0 / r).asinh() - (1.0 + r * r).sqrt() + r);
    let want = 2.0 * (own - mutual);
    assert!((nh / want - 1.0).abs() < 0.06, "{nh} {want}");
}

#[test]
fn a_capacitor_is_never_ideal_next_to_real_copper() {
    let text = |doc: &SchematicDocument, on: bool| {
        let wiring = on.then(|| {
            Wiring::of(doc, &copper_to("C1", LOOP), Effort::default(), &mut |_| {
                true
            })
        });
        deck(
            doc,
            wiring.map(Option::unwrap),
            &AnalysisConfig::OperatingPoint,
        )
    };
    let doc = schematic_with("dc 10", "C", "1m");
    assert!(
        text(&doc, true).contains("R_SER_C1"),
        "{}",
        text(&doc, true)
    );
    assert!(!text(&doc, false).contains("R_SER_C1"));
}

/// Boards as people really have them. None may panic, hang, or give a value that is not a number.
#[test]
#[allow(clippy::cast_precision_loss)]
fn odd_boards_are_survived() {
    let doc = schematic("dc 10");
    let row = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<String>();
    let zone = |rest: &str| {
        format!(r#"(zone (net "GND") (net_name "GND") (layer "F.Cu") (hatch edge 0.5) {rest})"#)
    };
    let cases: Vec<(&str, String)> = vec![
        ("nothing routed", String::new()),
        (
            "a track of no length",
            r#"(segment (start 0 0) (end 0 0) (width 1) (layer "F.Cu") (net "IN"))"#.into(),
        ),
        (
            "a track of no width",
            format!(
                r#"{LOOP} (segment (start 0 0) (end 5 0) (width 0) (layer "F.Cu") (net "IN"))"#
            ),
        ),
        ("the same track many times", LOOP.repeat(40)),
        ("a hair", LOOP.replace("(width 1)", "(width 0.01)")),
        ("nets that touch", LOOP.replace("(width 1)", "(width 6)")),
        (
            "a zone never filled",
            format!(
                "{LOOP}{}",
                zone("(polygon (pts (xy 0 0) (xy 9 0) (xy 9 9)))")
            ),
        ),
        (
            "a fill of two points",
            format!(
                "{LOOP}{}",
                zone(r#"(filled_polygon (layer "F.Cu") (pts (xy 0 0) (xy 9 0)))"#)
            ),
        ),
        (
            "a via to a layer that is not there",
            format!(
                r#"{LOOP} (via blind (at 5 0) (size 0.6) (drill 0.3) (layers "F.Cu" "In7.Cu") (net "IN"))"#
            ),
        ),
        (
            "a via without copper around its hole",
            format!(
                r#"{LOOP} (via (at 5 0) (size 0.3) (drill 0.6) (layers "F.Cu" "B.Cu") (net "IN"))"#
            ),
        ),
        (
            "a thousand vias",
            format!(
                "{LOOP}{}",
                row(1000, &|i| format!(
                    r#"(via (at {} {}) (size 0.4) (drill 0.2) (layers "F.Cu" "B.Cu") (net "GND"))"#,
                    0.5 + (i % 50) as f64 * 0.19,
                    6.0 + (i / 50) as f64 * 0.5
                ))
            ),
        ),
        (
            "a stray track a metre away",
            format!(
                r#"{LOOP} (segment (start 1000 1000) (end 1001 1000) (width 1) (layer "F.Cu") (net "IN"))"#
            ),
        ),
        (
            "far from the origin",
            LOOP.replace("(start 0 ", "(start -0.2 "),
        ),
    ];
    for (name, tracks) in cases {
        let begun = std::time::Instant::now();
        let board = copper(&tracks);
        if let Some(w) = Wiring::of(&doc, &board, Effort::default(), &mut |_| true) {
            let text = deck(&doc, Some(w), &AnalysisConfig::OperatingPoint);
            let bad = text.to_lowercase();
            assert!(
                !bad.contains("nan") && !bad.contains(" inf"),
                "{name}: {text}"
            );
        } else {
            println!("{name}: no wiring");
        }
        println!("{name}: {:.1} s", begun.elapsed().as_secs_f64());
    }
}

/// The same track and its return on a stack of one to ten layers.
#[test]
fn boards_of_one_to_ten_layers_work() {
    let doc = schematic("dc 10");
    let mut last = f64::INFINITY;
    for layers in [1_usize, 2, 4, 6, 8, 10] {
        let inner =
            (1..layers.saturating_sub(1)).map(|i| format!(r#"({} "In{i}.Cu" signal)"#, 2 + 2 * i));
        let names = format!(
            r#"(0 "F.Cu" signal) {} {}"#,
            inner.collect::<String>(),
            if layers > 1 {
                r#"(2 "B.Cu" signal)"#
            } else {
                ""
            },
        );
        let under = if layers > 2 { "In1.Cu" } else { "B.Cu" };
        let back = if layers == 1 {
            r#"(segment (start 0 5) (end 10 5) (width 1) (layer "F.Cu") (net "GND"))"#.to_string()
        } else {
            format!(
                r#"(via (at 0 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "GND"))
                   (via (at 10 5) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "GND"))
                   (zone (net "GND") (net_name "GND") (layer "{under}") (filled_polygon (layer "{under}")
                     (pts (xy -2 -2) (xy 12 -2) (xy 12 7) (xy -2 7))))"#
            )
        };
        let pad = |name: &str, x: f64, y: f64, number: u8, net: &str| {
            format!(
                r#"(footprint "p" (layer "F.Cu") (at {x} {y}) (property "Reference" "{name}")
                   (pad "{number}" smd rect (at 0 0) (size 0.5 1) (layers "F.Cu") (net "{net}")))"#
            )
        };
        let text = format!(
            r#"(kicad_pcb (general (thickness 1.6)) (layers {names}) {} {} {} {}
               (segment (start 0 0) (end 10 0) (width 1) (layer "F.Cu") (net "IN")) {back})"#,
            pad("V1", 0.0, 0.0, 1, "IN"),
            pad("V1", 0.0, 5.0, 2, "GND"),
            pad("R1", 10.0, 0.5, 1, "IN"),
            pad("R1", 10.0, 4.5, 2, "GND"),
        );
        let board = BoardCopper::new(read_layout(&text).unwrap());
        let wiring = Wiring::of(&doc, &board, Effort::default(), &mut |_| true).unwrap();
        assert!(
            wiring.unrouted.is_empty(),
            "{layers}: {:?}",
            wiring.unrouted
        );
        assert_eq!(wiring.coils.len(), 2);
        let nh = wiring.around(&[(0, 1.0), (1, -1.0)]);
        println!("{layers} layers: {nh:.2} nH");
        // The return under the track comes closer with every pair of layers.
        assert!(
            nh > 0.2 && nh < 0.95 * last,
            "{layers} layers: {nh} nH, before {last}"
        );
        last = nh;
    }
}
