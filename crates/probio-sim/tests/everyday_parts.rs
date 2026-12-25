//! One board with the symbols KiCad ships for the parts found on almost any design, each wired the
//! usual way. Every part has to do what it does on a real board.

use std::path::Path;

use probio_kicad::load_hierarchical_schematic;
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
