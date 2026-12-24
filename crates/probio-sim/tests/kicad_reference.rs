//! Probio and KiCad must simulate the same schematic to the same voltages.

use std::path::{Path, PathBuf};

use probio_core::signal::PlotData;
use probio_kicad::{load_hierarchical_schematic, SchematicDocument, SheetAnalysis};
use probio_sim::{
    build_spice_deck, discover_environment, AnalysisConfig, DeckOptions, GeneratedDeck, RailSource,
    VirtualBenchElement, WarmWorkerClient,
};

fn worker() -> Option<WarmWorkerClient> {
    let lib = discover_environment().libngspice_path?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.parent()?;
    let bin = ["debug", "release"]
        .iter()
        .map(|p| {
            root.join("target")
                .join(p)
                .join(format!("probio-sim-worker{}", std::env::consts::EXE_SUFFIX))
        })
        .find(|p| p.is_file())?;
    WarmWorkerClient::spawn(bin, Some(lib)).ok()
}

fn wave(plot: &PlotData, net: &str) -> Vec<(f64, f64)> {
    let y = plot
        .trace_real(net)
        .or_else(|_| plot.trace_real(&format!("v({net})")))
        .unwrap_or_else(|e| panic!("{net}: {e}"));
    plot.x.iter().copied().zip(y).collect()
}

fn at(wave: &[(f64, f64)], t: f64) -> f64 {
    let i = wave.partition_point(|p| p.0 < t).clamp(1, wave.len() - 1);
    let ((t0, v0), (t1, v1)) = (wave[i - 1], wave[i]);
    if t1 > t0 {
        v0 + (v1 - v0) * ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
    } else {
        v1
    }
}

/// Nets where the two differ, on average over the run, as a share of the signal's size.
fn differences(worker: &mut WarmWorkerClient, name: &str) -> Vec<String> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/kicad_reference");
    let doc = load_hierarchical_schematic(&dir.join(format!("{name}.kicad_sch"))).unwrap();
    let Some(SheetAnalysis::Tran { stop_s }) = doc.analysis else {
        panic!("{name}: the .tran on the sheet was not read")
    };
    let step = stop_s / 2000.0;
    let analysis = AnalysisConfig::Transient {
        step_s: step,
        stop_s,
        start_s: 0.0,
        max_step_s: Some(step),
        uic: false,
    };
    let ours = build_spice_deck(&doc, &analysis, &DeckOptions::default()).unwrap();
    assert!(ours.model_notes.is_empty(), "{:?}", ours.model_notes);
    let theirs: String = std::fs::read_to_string(dir.join(format!("{name}.cir")))
        .unwrap()
        .lines()
        .map(|l| {
            if l.starts_with(".tran") {
                format!(".tran {step:e} {stop_s:e} 0 {step:e}\n")
            } else {
                format!("{l}\n")
            }
        })
        .collect();
    let mut run = |deck: &str| {
        let (db, log, _) = worker
            .run_deck(deck, name)
            .unwrap_or_else(|e| panic!("{e}\n{deck}"));
        db.plots
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("{log}"))
    };
    let (a, b) = (run(&ours.spice_deck), run(&theirs));

    let mut wrong = Vec::new();
    for net in doc.nets.iter().filter(|n| !n.is_ground) {
        let (ours, theirs) = (wave(&a, &ours.net_map[&net.name]), wave(&b, &net.name));
        let samples: Vec<(f64, f64)> = (0..=1000)
            .map(|i| f64::from(i) / 1000.0 * stop_s)
            .map(|t| (at(&ours, t), at(&theirs, t)))
            .collect();
        // The average, so that an ideal switch flipping one solver step apart doesn't count for much.
        let mean = |f: &dyn Fn(&(f64, f64)) -> f64| samples.iter().map(f).sum::<f64>() / 1001.0;
        let size = mean(&|s| s.1.abs());
        assert!(size > 1e-3, "{name}: {} is dead in KiCad too", net.name);
        let off = mean(&|s| (s.0 - s.1).abs()) / size;
        if off > 0.01 {
            wrong.push(format!("{}: {:.1}% off", net.name, off * 100.0));
        }
    }
    wrong
}

#[test]
fn every_kicad_source_and_part_reads_the_same_as_in_kicad() {
    let Some(mut worker) = worker() else {
        eprintln!("skipped: no ngspice or worker");
        return;
    };
    let mut wrong = differences(&mut worker, "sources");
    wrong.extend(differences(&mut worker, "parts"));
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn board(name: &str) -> SchematicDocument {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/wild_kicad_corpus");
    load_hierarchical_schematic(&dir.join(name)).unwrap()
}

fn deck(doc: &SchematicDocument, bench: Vec<VirtualBenchElement>) -> GeneratedDeck {
    let analysis = AnalysisConfig::Transient {
        step_s: 1e-6,
        stop_s: 1e-3,
        start_s: 0.0,
        max_step_s: None,
        uic: false,
    };
    let opts = DeckOptions {
        virtual_bench: bench,
        ..DeckOptions::default()
    };
    build_spice_deck(doc, &analysis, &opts).unwrap()
}

#[test]
fn says_what_powers_and_drives_a_board() {
    let rectifier = board("02_kicad_rectifier/rectifier.kicad_sch");
    assert!(deck(&rectifier, vec![]).has_signal);

    let mixer = board("04_kicad_multichannel_mixer/multichannel_mixer.kicad_sch");
    let plain = deck(&mixer, vec![]);
    assert!(!plain.has_signal, "nothing drives the mixer");
    let rail = |d: &GeneratedDeck| d.rails.iter().find(|r| r.net == "+12V").cloned().unwrap();
    assert_eq!(rail(&plain).from, RailSource::Name);
    assert_eq!(rail(&plain).volts, Some(12.0));

    let set = deck(
        &mixer,
        vec![VirtualBenchElement::Supply {
            net_name: "+12V".to_string(),
            volts: 9.0,
        }],
    );
    assert_eq!(rail(&set).from, RailSource::Added);
    assert!(!set.spice_deck.contains("V_PWR_"), "one supply per net");
}

#[test]
fn a_new_value_goes_where_kicad_simulates_it_from() {
    let mut doc = load_hierarchical_schematic(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/kicad_reference/parts.kicad_sch"),
    )
    .unwrap();
    let new_params = |doc: &SchematicDocument, part: &str, value: &str| {
        let c = doc.components.iter().find(|c| c.reference == part).unwrap();
        probio_kicad::params_with_value(c, value)
    };
    assert_eq!(new_params(&doc, "R11", "4.7k").as_deref(), Some("r=4.7k"));
    assert_eq!(
        new_params(&doc, "V3", "SIN(0 2 5k)").as_deref(),
        Some("dc=0 ampl=2 f=5k")
    );
    assert_eq!(new_params(&doc, "R1", "2k"), None, "a plain value field");

    let v3 = doc
        .components
        .iter_mut()
        .find(|c| c.reference == "V3")
        .unwrap();
    v3.set_value("PULSE(0 5 0 1u 1u 10u 20u)");
    assert!(deck(&doc, vec![])
        .spice_deck
        .contains("PULSE(0 5 0 1u 1u 10u 20u)"));
}
