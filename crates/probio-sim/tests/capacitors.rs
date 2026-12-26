//! Capacitors as the board has them: in a run with its copper, and where their kind matters.

mod common;

use std::collections::HashMap;
use std::sync::Arc;

use probio_kicad::SchematicDocument;
use probio_sim::checks::{check_board, CheckInput};
use probio_sim::copper::wiring::Wiring;
use probio_sim::{build_spice_deck, AnalysisConfig, DeckOptions};

fn deck(doc: &SchematicDocument, on_board: bool, edit: Option<(&str, &str)>) -> String {
    let edits = edit.map(|(part, value)| {
        let part = doc.components.iter().find(|c| c.reference == part);
        (part.unwrap().id, value.to_string())
    });
    let opts = DeckOptions {
        wiring: on_board.then(|| Arc::new(Wiring::default())),
        value_overrides: edits.into_iter().collect(),
        ..DeckOptions::default()
    };
    let analysis = AnalysisConfig::Transient {
        step_s: 1e-6,
        stop_s: 1e-3,
        start_s: 0.0,
        max_step_s: None,
        uic: false,
    };
    build_spice_deck(doc, &analysis, &opts).unwrap().spice_deck
}

/// The share of its value that a capacitor is simulated with.
fn share(deck: &str, part: &str) -> f64 {
    let start = format!("C_{part} ").to_ascii_lowercase();
    let line = deck
        .lines()
        .map(str::to_ascii_lowercase)
        .find(|l| l.starts_with(&start) || l.starts_with(&start[2..]))
        .unwrap_or_else(|| panic!("{part} in {deck}"));
    line.split_once('*')
        .map_or(1.0, |(_, s)| s.split('}').next().unwrap().parse().unwrap())
}

#[test]
fn a_run_of_the_board_has_what_is_left_of_a_ceramic() {
    let doc = common::sheet(
        "R1 Device:R 1k 1=+5V 2=SIG
         R2 Device:R 1k 1=SIG 2=GND
         C1 Device:C 10u/10V/X5R 1=+5V 2=GND
         C2 Device:C 1n/C0G 1=+5V 2=GND
         C3 Device:C 100n/50V/X7R 1=SIG 2=GND",
    );
    let ideal = deck(&doc, false, None);
    let built = deck(&doc, true, None);
    for part in ["C1", "C2", "C3"] {
        assert!((share(&ideal, part) - 1.0).abs() < 1e-12, "{part}");
    }
    // Without a case its loss at a voltage is unknown. Temperature and age are not.
    let c1 = share(&built, "C1");
    assert!((c1 - (0.85_f64 * 0.7 * 1.15).sqrt()).abs() < 1e-6, "{c1}");
    // Class I keeps its value, and the voltage of a signal is not known before the run.
    for part in ["C2", "C3"] {
        assert!((share(&built, part) - 1.0).abs() < 1e-12, "{part}");
    }
    // A value that is being tried counts with its own kind.
    let edited = deck(&doc, true, Some(("C1", "1u/50V/C0G")));
    assert!((share(&edited, "C1") - 1.0).abs() < 1e-12);
}

#[test]
fn ceramics_at_analog_signals_are_named() {
    let of = |lines: &str| {
        let doc = common::sheet(lines);
        let report = check_board(&CheckInput {
            doc: &doc,
            edits: &HashMap::new(),
            plot: None,
            ammeter_branches: &HashMap::new(),
            model_notes: &[],
            rails: &[],
            stress: &[],
            mcu_specs: &[],
            chips: &probio_mcu::ChipStates::default(),
            loads: &[],
            copper: None,
        });
        let mut all = report.findings.into_iter();
        all.find(|f| f.rule == "class-two-ceramic")
    };
    let adc = "U1 x:ADC ADS1115 VDD:power_in=+3V3 GND:power_in=GND AIN0:input=SENSE VREF:input=REF";
    let found = of(&format!(
        "{adc}
         C1 Device:C 100n/X7R 1=SENSE 2=GND
         C2 Device:C 1n/C0G 1=REF 2=GND
         C3 Device:C 100n/X7R 1=+3V3 2=GND"
    ));
    let found = found.expect("C1 at an input");
    assert!(
        found.explanation.starts_with("C1 is a class II"),
        "{}",
        found.explanation
    );
    // At the supply, or of class I, there is nothing to say.
    let none = of(&format!(
        "{adc}
         C2 Device:C 1n/C0G 1=REF 2=GND
         C3 Device:C 100n/X7R 1=+3V3 2=GND"
    ));
    assert!(none.is_none(), "{none:?}");
}
