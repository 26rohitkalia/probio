//! Noise, DC sweep and loop gain checked against results that can be worked out by hand.

use probio_kicad::{parse_kicad_sch_str, SchematicDocument};
use probio_sim::converters::ConverterGiven;
use probio_sim::{
    bench_signals, build_spice_deck, discover_environment, loop_break_points, run_dc_sweep,
    run_loop_gain, run_noise, AcSweepKind, AnalysisConfig, DeckOptions, FunctionGenWaveform,
    SweepVariable, VirtualBenchElement, WarmWorkerClient,
};

/// `(reference, lib id, value, unit, [(pin number, pin name, net)])`
type Part<'a> = (
    &'a str,
    &'a str,
    &'a str,
    u32,
    &'a [(&'a str, &'a str, &'a str)],
);

/// A schematic with one label on every pin. Net `0` is ground.
fn circuit(parts: &[Part]) -> SchematicDocument {
    let mut libs = Vec::new();
    let mut placed = Vec::new();
    for (i, (reference, lib, value, unit, pins)) in parts.iter().enumerate() {
        let x = 100 + i * 50;
        let defs: Vec<_> = pins
            .iter()
            .enumerate()
            .map(|(k, (number, name, _))| {
                format!("(pin passive line (at 0 -{} 0) (length 0) (name \"{name}\") (number \"{number}\"))", k * 10)
            })
            .collect();
        libs.push(format!(
            "(symbol \"{lib}_{i}\" (symbol \"s_{unit}_1\" {}))",
            defs.join(" ")
        ));
        placed.push(format!(
            "(symbol (lib_id \"{lib}_{i}\") (at {x} 100 0) (unit {unit}) (uuid \"u{i}\") (property \"Reference\" \"{reference}\") (property \"Value\" \"{value}\"))"
        ));
        for (k, (_, _, net)) in pins.iter().enumerate() {
            let y = 100 + k * 10;
            placed.push(format!(
                "(label \"{net}\" (at {x} {y} 0) (uuid \"l{i}_{k}\"))"
            ));
        }
    }
    let text = format!(
        "(kicad_sch (version 20231120) (lib_symbols {}) {})",
        libs.join(" "),
        placed.join(" ")
    );
    parse_kicad_sch_str(&text, std::path::Path::new("t.kicad_sch")).unwrap()
}

fn worker() -> Option<WarmWorkerClient> {
    let env = discover_environment();
    let (Some(bin), Some(lib)) = (env.worker_bin_path, env.libngspice_path) else {
        eprintln!("skipped: ngspice or the worker binary is not available");
        return None;
    };
    Some(WarmWorkerClient::spawn(bin, Some(lib)).unwrap())
}

fn close(got: f64, want: f64, tolerance: f64) {
    assert!(
        (got / want - 1.0).abs() < tolerance,
        "got {got:e}, expected {want:e}"
    );
}

const R: &str = "Device:R";
const V: &str = "Simulation_SPICE:VDC";
const FOUR_K_T: f64 = 4.0 * 1.380_649e-23 * 300.15; // ngspice default, 27 °C

#[test]
fn noise_matches_johnson_and_k_t_over_c() {
    let Some(mut w) = worker() else { return };
    let doc = circuit(&[
        ("V1", V, "0", 1, &[("1", "+", "in"), ("2", "-", "0")]),
        ("R1", R, "1k", 1, &[("1", "~", "in"), ("2", "~", "out")]),
        (
            "C1",
            "Device:C",
            "100n",
            1,
            &[("1", "~", "out"), ("2", "~", "0")],
        ),
    ]);
    let n = run_noise(
        &mut w,
        &doc,
        &DeckOptions::default(),
        "out",
        "V1",
        (1.0, 1e8),
        None,
    )
    .unwrap();
    close(n.output_density[0], (FOUR_K_T * 1000.0).sqrt(), 0.005);
    // Total noise of any RC filter is sqrt(kT/C), whatever R is.
    close(n.output_total_v, (FOUR_K_T / 4.0 / 100e-9).sqrt(), 0.01);
    assert_eq!(n.contributors[0].reference, "R1");
    close(n.contributors[0].share, 1.0, 0.01);
}

#[test]
fn noise_is_attributed_to_the_right_parts() {
    let Some(mut w) = worker() else { return };
    let doc = circuit(&[
        ("V1", V, "0", 1, &[("1", "+", "in"), ("2", "-", "0")]),
        ("R1", R, "1k", 1, &[("1", "~", "in"), ("2", "~", "out")]),
        ("R2", R, "3k", 1, &[("1", "~", "out"), ("2", "~", "0")]),
    ]);
    let n = run_noise(
        &mut w,
        &doc,
        &DeckOptions::default(),
        "out",
        "v1",
        (10.0, 1e5),
        None,
    )
    .unwrap();
    // Each resistor's noise reaches the output through the other: 1k·(3/4)² against 3k·(1/4)².
    let shares: Vec<_> = n
        .contributors
        .iter()
        .map(|c| (c.reference.as_str(), c.share))
        .collect();
    assert_eq!((shares[0].0, shares[1].0), ("R1", "R2"));
    close(shares[0].1, 0.75, 0.01);
    close(shares[1].1, 0.25, 0.01);
    assert!(run_noise(
        &mut w,
        &doc,
        &DeckOptions::default(),
        "out",
        "R1",
        (10.0, 1e5),
        None
    )
    .is_err());
}

#[test]
fn dc_sweep_of_source_resistor_and_temperature() {
    let Some(mut w) = worker() else { return };
    let doc = circuit(&[
        ("V1", V, "10", 1, &[("1", "+", "in"), ("2", "-", "0")]),
        ("R1", R, "1k", 1, &[("1", "~", "in"), ("2", "~", "out")]),
        ("R2", R, "1k", 1, &[("1", "~", "out"), ("2", "~", "0")]),
        ("R3", R, "10k", 1, &[("1", "~", "in"), ("2", "~", "vf")]),
        (
            "D1",
            "Device:D",
            "1N4148",
            1,
            &[("1", "K", "0"), ("2", "A", "vf")],
        ),
    ]);
    let nets = ["out".to_string(), "vf".to_string()];
    let mut sweep = |var, range| {
        run_dc_sweep(
            &mut w,
            &doc,
            &DeckOptions::default(),
            &var,
            range,
            &nets,
            &["R1".to_string()],
            None,
        )
        .unwrap()
    };

    let s = sweep(SweepVariable::Source("V1".into()), (0.0, 10.0, 11));
    assert_eq!(s.x.len(), 11);
    assert!((s.x[10] - 10.0).abs() < 1e-9);
    close(s.traces[0].values[10], 5.0, 1e-6);
    close(s.traces[2].values[10], 5e-3, 1e-3);

    let r = sweep(SweepVariable::Resistor("R2".into()), (1e3, 4e3, 4));
    close(r.traces[0].values[3], 8.0, 1e-6); // 10 V · 4k / 5k

    let t = sweep(SweepVariable::Temperature, (0.0, 100.0, 11));
    let drift = (t.traces[1].values[10] - t.traces[1].values[0]) / 100.0;
    assert!(
        (-2.6e-3..-1.4e-3).contains(&drift),
        "silicon junction: about -2 mV/°C, got {drift}"
    );
}

/// LM358 model: gain 100k with one pole at 10.01 Hz, so its gain-bandwidth is 1.001 MHz.
fn amplifier(r_feedback: &str, r_ground: &str) -> SchematicDocument {
    circuit(&[
        ("V1", V, "1", 1, &[("1", "+", "in"), ("2", "-", "0")]),
        ("V2", V, "12", 1, &[("1", "+", "vcc"), ("2", "-", "0")]),
        ("V3", V, "-12", 1, &[("1", "+", "vee"), ("2", "-", "0")]),
        (
            "U1",
            "Amplifier_Operational:LM358",
            "LM358",
            1,
            &[
                ("1", "~", "out"),
                ("2", "-", "fb"),
                ("3", "+", "in"),
                ("4", "V-", "vee"),
                ("8", "V+", "vcc"),
            ],
        ),
        (
            "R1",
            R,
            r_feedback,
            1,
            &[("1", "~", "out"), ("2", "~", "fb")],
        ),
        ("R2", R, r_ground, 1, &[("1", "~", "fb"), ("2", "~", "0")]),
    ])
}

fn crossover(w: &mut WarmWorkerClient, doc: &SchematicDocument) -> (f64, f64, f64) {
    let at = loop_break_points(doc).remove(0);
    assert_eq!((at.reference.as_str(), at.pin_name.as_str()), ("U1", "-"));
    let g = run_loop_gain(
        w,
        doc,
        &DeckOptions::default(),
        at.component,
        &at.pin,
        &ConverterGiven::default(),
        (0.1, 1e7),
        None,
    )
    .unwrap();
    (
        g.mag_db[0],
        g.stability.gain_crossover_hz.unwrap(),
        g.stability.phase_margin_deg.unwrap(),
    )
}

#[test]
fn loop_gain_of_a_feedback_amplifier() {
    let Some(mut w) = worker() else { return };
    let (dc_db, fc, margin) = crossover(&mut w, &amplifier("10k", "10k"));
    assert!(
        (dc_db - 94.0).abs() < 0.2,
        "100k · 1/2 is 94 dB, got {dc_db}"
    );
    close(fc, 500e3, 0.02);
    assert!(
        (margin - 90.0).abs() < 2.0,
        "one pole leaves 90°, got {margin}"
    );
}

#[test]
fn loop_gain_accounts_for_what_the_pin_draws() {
    let Some(mut w) = worker() else { return };
    // The divider is 5 MΩ and the op-amp input 2 MΩ, which cuts the loop gain to 2/7 of the
    // unloaded value. Injecting only a voltage would miss that and report 500 kHz.
    let (_, fc, _) = crossover(&mut w, &amplifier("10Meg", "10Meg"));
    close(fc, 500.5e3 * 2.0 / 7.0, 0.02);
}

#[test]
fn both_halves_of_a_dual_op_amp_keep_their_own_signals() {
    let doc = circuit(&[
        ("V2", V, "12", 1, &[("1", "+", "vcc"), ("2", "-", "0")]),
        (
            "U1",
            "Amplifier_Operational:TL072",
            "TL072",
            1,
            &[("1", "~", "o1"), ("2", "-", "o1"), ("3", "+", "a")],
        ),
        (
            "U1",
            "Amplifier_Operational:TL072",
            "TL072",
            2,
            &[("7", "~", "o2"), ("6", "-", "o2"), ("5", "+", "b")],
        ),
        (
            "U1",
            "Amplifier_Operational:TL072",
            "TL072",
            3,
            &[("4", "V-", "0"), ("8", "V+", "vcc")],
        ),
        ("R1", R, "1k", 1, &[("1", "~", "a"), ("2", "~", "0")]),
        ("R2", R, "1k", 1, &[("1", "~", "b"), ("2", "~", "0")]),
    ]);
    let deck = build_spice_deck(
        &doc,
        &AnalysisConfig::OperatingPoint,
        &DeckOptions::default(),
    )
    .unwrap();
    let amps: Vec<_> = deck
        .spice_deck
        .lines()
        .filter(|l| l.starts_with('X'))
        .collect();
    assert_eq!(amps.len(), 2, "{amps:?}");
    assert!(amps[0].contains(" a o1 vcc 0 o1 "), "{amps:?}");
    assert!(amps[1].contains(" b o2 vcc 0 o2 "), "{amps:?}");
}

/// The desktop UI sends the swept quantity in this form.
#[test]
fn sweep_variables_are_read_from_json() {
    let read = |s: &str| serde_json::from_str::<SweepVariable>(s).unwrap();
    assert_eq!(
        read(r#"{"kind":"source","reference":"V1"}"#),
        SweepVariable::Source("V1".to_string())
    );
    assert_eq!(
        read(r#"{"kind":"temperature"}"#),
        SweepVariable::Temperature
    );
}

#[test]
fn a_signal_from_the_bench_drives_noise_and_frequency_response() {
    let Some(mut w) = worker() else { return };
    // R1 from `in` to `out`, R2 from there to ground: half of the signal, whatever its size or shape.
    let doc = circuit(&[
        ("R1", R, "1k", 1, &[("1", "~", "in"), ("2", "~", "out")]),
        ("R2", R, "1k", 1, &[("1", "~", "out"), ("2", "~", "0")]),
    ]);
    for waveform in [FunctionGenWaveform::Sine, FunctionGenWaveform::Chirp] {
        let opts = DeckOptions {
            virtual_bench: vec![VirtualBenchElement::VirtualFunctionGen {
                net_name: "in".into(),
                waveform,
                v_offset: 0.0,
                v_amp: 0.2,
                freq_hz: 1e3,
                f_stop_hz: None,
                duty: None,
                r_series_ohm: Some(1e-3),
            }],
            ..DeckOptions::default()
        };
        let (name, _) = bench_signals(&opts.virtual_bench).remove(0);
        let r = run_noise(&mut w, &doc, &opts, "out", &name, (10.0, 1e5), None).unwrap();
        // 500 Ω seen from the output.
        close(r.output_density[0], (FOUR_K_T * 500.0).sqrt(), 0.01);

        let ac = AnalysisConfig::AcSmallSignal {
            sweep: AcSweepKind::Decade,
            points: 5,
            f_start_hz: 10.0,
            f_stop_hz: 1e4,
        };
        let deck = build_spice_deck(&doc, &ac, &opts).unwrap();
        let (db, _, _) = w.run_deck(&deck.spice_deck, "bench_ac").unwrap();
        close(
            db.plots[0].find_trace("out").unwrap().values.magnitude()[0],
            0.5,
            1e-3,
        );
    }
}
