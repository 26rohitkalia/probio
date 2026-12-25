//! One board with the symbols KiCad ships for the parts found on almost any design, each wired the
//! usual way. Every part has to do what it does on a real board.

#![allow(clippy::cast_precision_loss, clippy::format_push_string)]

use std::path::Path;

use probio_kicad::{load_hierarchical_schematic, parse_kicad_sch_str};
use probio_sim::{
    build_spice_deck, discover_environment, AnalysisConfig, DeckOptions, RailSource,
    WarmWorkerClient,
};

#[test]
fn everyday_parts_do_their_job() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/everyday_parts.kicad_sch");
    let doc = load_hierarchical_schematic(&path).unwrap();
    let run = AnalysisConfig::Transient {
        step_s: 1e-6,
        stop_s: 1e-3,
        start_s: 0.0,
        max_step_s: None,
        uic: false,
    };
    let deck = build_spice_deck(&doc, &run, &DeckOptions::default()).unwrap();

    // Only the resistor whose value is a word is missing, and it is named.
    let left_out: Vec<_> = deck.model_notes.iter().filter(|n| n.left_out).collect();
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert_eq!(left_out[0].reference, "R15");
    let usb = deck.rails.iter().find(|r| r.net == "VBUS").unwrap();
    assert_eq!(
        (usb.from, usb.part.as_deref()),
        (RailSource::Part, Some("J1"))
    );

    let env = discover_environment();
    let (Some(bin), Some(lib)) = (env.worker_bin_path, env.libngspice_path) else {
        eprintln!("skipped: ngspice or the worker binary is not available");
        return;
    };
    let mut worker = WarmWorkerClient::spawn(bin, Some(lib)).unwrap();
    let (signals, _, _) = worker.run_deck(&deck.spice_deck, "everyday").unwrap();
    let plot = &signals.plots[0];
    let range = |net: &str| {
        let trace = plot
            .traces
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(net))
            .unwrap_or_else(|| panic!("no trace for {net}"));
        let ends =
            |f: fn(f64, f64) -> f64, from| trace.values.as_real().iter().copied().fold(from, f);
        (ends(f64::min, f64::MAX), ends(f64::max, f64::MIN))
    };
    for (net, low, high) in [
        ("P5", 4.9, 5.0),         // through the fuse
        ("P3", 3.28, 3.32),       // a regulator that is enabled
        ("OFF", -0.01, 0.01),     // and one that is not
        ("N12", -12.1, -11.9),    // a negative one
        ("BUCK", 4.9, 5.1),       // a switching one for a fixed voltage
        ("COIL", 0.0, 0.3),       // the transistor pulls the relay in
        ("RELAY_NO", 4.8, 5.0),   // so this contact is closed
        ("RELAY_NC", -0.01, 0.1), // and this one open
        ("SINK_ON", 0.6, 1.2),
        ("SINK_OFF", 4.8, 5.0),
        ("MOTOR_A", 4.5, 5.0),
        ("MOTOR_B", 0.0, 0.4),
        ("OPTO_LED", 1.0, 1.5),
        ("OPTO_OUT", 0.0, 0.3),
        ("GATE_HIGH", 3.2, 3.32), // at the supply of the chip, not at 5 V
        ("GATE_LOW", -0.01, 0.1),
        ("LIGHT", 2.3, 2.6),
        ("PACK", 2.3, 2.6),
        ("BRIDGED", 3.6, 3.8),
        ("UNBRIDGED", -0.01, 0.01),
        ("FET", 0.0, 0.05),
        ("TEMP", 0.26, 0.28),
        ("MUX", 3.2, 3.32),
    ] {
        let (min, max) = range(net);
        assert!(min >= low && max <= high, "{net}: {min} to {max}");
    }
    // A Schmitt trigger with a resistor and a capacitor starts to oscillate by itself.
    let (min, max) = range("OSC");
    assert!(min < 0.2 && max > 4.7, "OSC: {min} to {max}");
}

/// A TP4056 between USB power and a cell: the current its resistor sets, less for an empty or a
/// full cell, and the light that says so.
#[test]
fn a_charger_charges() {
    // Cell voltage, PROG resistor, chip, then the current in amperes and whether CHRG is low.
    for (cell, prog, chip, amps, charging) in [
        (3.7, "1.2k", "TP4056-42-ESOP8", 1.0, true),
        (3.7, "10k", "TP4056-42-ESOP8", 0.12, true),
        (2.5, "1.2k", "TP4056-42-ESOP8", 0.1, true),
        (4.2, "1.2k", "TP4056-42-ESOP8", 0.0, false),
        (3.7, "2k", "MCP73831-2-OT", 0.5, true),
        (4.3, "2k", "MCP73831-3-OT", 0.5, true),
    ] {
        let pins = [
            ("V_{CC}", "vcc", "power_in"),
            ("GND", "GND", "power_in"),
            ("BAT", "bat", "power_out"),
            ("PROG", "prog", "input"),
            ("~{CHRG}", "light", "open_collector"),
        ];
        let mut library = String::new();
        for (n, (pin, _, kind)) in pins.iter().enumerate() {
            library += &format!(
                "(pin {kind} line (at 0 {} 0) (length 0) (name \"{pin}\") (number \"{n}\"))",
                -5.08 * n as f64
            );
        }
        let two = "(pin passive line (at 0 0 0) (length 0) (name \"1\") (number \"1\")) \
                   (pin passive line (at 0 -5.08 0) (length 0) (name \"2\") (number \"2\"))";
        let id = format!("Battery_Management:{chip}");
        let mut text = format!(
            "(kicad_sch (version 20231120) (lib_symbols \
             (symbol \"{id}\" (symbol \"{chip}_1_1\" {library})) \
             (symbol \"Device:R\" (symbol \"R_1_1\" {two})) \
             (symbol \"Simulation_SPICE:VDC\" (symbol \"VDC_1_1\" {two})))"
        );
        let cell = cell.to_string();
        let nets: Vec<&str> = pins.iter().map(|p| p.1).collect();
        for (n, (lib, name, value, nets)) in [
            (id.as_str(), "U1", chip, &nets[..]),
            ("Simulation_SPICE:VDC", "V1", "5", &["vcc", "GND"]),
            ("Simulation_SPICE:VDC", "V2", &cell, &["cell", "GND"]),
            ("Device:R", "R1", prog, &["prog", "GND"]),
            ("Device:R", "R2", "1k", &["vcc", "light"]),
            ("Device:R", "R3", "10m", &["bat", "cell"]),
        ]
        .into_iter()
        .enumerate()
        {
            let x = 25.4 * (n + 1) as f64;
            text += &format!(
                "(symbol (lib_id \"{lib}\") (at {x} 50.8 0) (unit 1) (uuid \"u{n}\") \
                 (property \"Reference\" \"{name}\") (property \"Value\" \"{value}\"))"
            );
            for (k, net) in nets.iter().enumerate() {
                let y = 50.8 + 5.08 * k as f64;
                text += &format!("(global_label \"{net}\" (at {x} {y} 0) (uuid \"l{n}{k}\"))");
            }
        }
        let doc = parse_kicad_sch_str(&(text + ")"), Path::new("charger.kicad_sch")).unwrap();
        let run = AnalysisConfig::Transient {
            step_s: 1e-6,
            stop_s: 1e-4,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };
        let deck = build_spice_deck(&doc, &run, &DeckOptions::default()).unwrap();
        assert!(deck.model_notes.iter().all(|n| !n.left_out));
        let env = discover_environment();
        let (Some(bin), Some(lib)) = (env.worker_bin_path, env.libngspice_path) else {
            eprintln!("skipped: ngspice or the worker binary is not available");
            return;
        };
        let mut worker = WarmWorkerClient::spawn(bin, Some(lib)).unwrap();
        let (signals, _, _) = worker.run_deck(&deck.spice_deck, "charger").unwrap();
        let last = |net: &str| {
            let all = &signals.plots[0].traces;
            let trace = all.iter().find(|t| t.name.eq_ignore_ascii_case(net));
            *trace.unwrap().values.as_real().last().unwrap()
        };
        let is = (last("bat") - last("cell")) / 0.01;
        assert!((is - amps).abs() < 0.02, "{chip} {cell} V {prog}: {is} A");
        let low = last("light") < 1.0;
        assert_eq!(low, charging, "{chip} {cell} V: {}", last("light"));
    }
}
