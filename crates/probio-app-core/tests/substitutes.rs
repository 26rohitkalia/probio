//! Another part in the place of one, on a real KiCad schematic.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use probio_app_core::substitute::{fit, try_substitute, Substitute, SubstituteReport};
use probio_kicad::{
    harvest_ratings, load_hierarchical_schematic, SchematicDocument, SpecAssertion,
};
use probio_sim::{discover_environment, AnalysisConfig, Bench, DeckOptions, WarmWorkerPool};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn board(path: &str) -> SchematicDocument {
    let corpus = root().join("crates/probio-sim/tests/wild_kicad_corpus");
    load_hierarchical_schematic(&corpus.join(path)).unwrap()
}

fn rectifier() -> SchematicDocument {
    board("02_kicad_rectifier/rectifier.kicad_sch")
}

fn other(part: &str, value: &str) -> Substitute {
    Substitute {
        part: part.into(),
        value: value.into(),
        ..Substitute::default()
    }
}

/// None without a simulator.
fn run(new: &Substitute, limits: &[SpecAssertion]) -> Option<SubstituteReport> {
    run_on(&rectifier(), new, limits)
}

fn run_on(
    doc: &SchematicDocument,
    new: &Substitute,
    limits: &[SpecAssertion],
) -> Option<SubstituteReport> {
    let lib = discover_environment().libngspice_path?;
    let bin = ["debug", "release"]
        .iter()
        .map(|p| {
            root()
                .join("target")
                .join(p)
                .join(format!("probio-sim-worker{}", std::env::consts::EXE_SUFFIX))
        })
        .find(|p| p.is_file())?;
    let pool = WarmWorkerPool::spawn(&bin, Some(&lib), None, &[], Some(1)).unwrap();
    let bench = Bench {
        doc,
        opts: &DeckOptions::default(),
        analysis: &AnalysisConfig::Transient {
            step_s: 1e-5,
            stop_s: 5e-3,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        },
        pool: &pool,
        cancel: &AtomicBool::new(false),
    };
    Some(try_substitute(&bench, new, limits).unwrap())
}

#[test]
fn the_ratings_of_the_old_part_are_not_those_of_the_new_one() {
    let mut doc = rectifier();
    let id = doc
        .components
        .iter()
        .position(|c| c.reference == "C1")
        .unwrap();
    for (key, text) in [("Voltage", "50V"), ("Sim.Params", "c=100u esr=0.5")] {
        doc.components[id]
            .properties
            .insert(key.into(), text.into());
    }
    let plain = fit(&doc, &other("C1", "47u")).unwrap();
    let now = harvest_ratings(&plain.components[id]);
    assert_eq!((now.v_max_v, now.esr_ohm), (None, None));
    let rated = Substitute {
        volts: Some(6.3),
        ohms: Some(0.02),
        ..other("C1", "47u")
    };
    let now = harvest_ratings(&fit(&doc, &rated).unwrap().components[id]);
    assert_eq!((now.v_max_v, now.rser_ohm), (Some(6.3), Some(0.02)));
    assert!(fit(&doc, &other("C1", " ")).is_err() && fit(&doc, &other("C99", "1u")).is_err());
}

#[test]
fn a_part_that_is_too_weak_or_too_small_is_found_out() {
    let weak = Substitute {
        volts: Some(0.05),
        ..other("C1", "100n")
    };
    let Some(report) = run(&weak, &[]) else {
        return;
    };
    let after = report.after.unwrap();
    assert!(
        after.volts > 0.05 && after.most_volts == Some(0.05),
        "{after:?}"
    );
    assert!(
        report
            .changes
            .new_findings
            .iter()
            .any(|f| f.reference == "C1" && f.severity == "ERROR"),
        "{:?}",
        report.changes.new_findings
    );

    let same = run(&other("R1", "100k"), &[]).unwrap();
    assert!(same.failed.is_none() && !same.changes.broke, "{same:?}");
    // A part number nobody knows is simulated as a common one, and that is said.
    let unknown = run(&other("D1", "XYZ123"), &[]).unwrap();
    assert!(unknown.stand_in.unwrap().contains("diode"));
}

#[test]
fn a_part_in_place_of_itself_changes_nothing() {
    // Several capacitors here share one finding, and it is named after the first of them.
    let doc = board("05_kicad_stickhub/StickHub.kicad_sch");
    let Some(report) = run_on(&doc, &other("C17", "0.1uF 100V"), &[]) else {
        return;
    };
    assert!(report.failed.is_none());
    let changes = &report.changes;
    assert!(
        changes.new_findings.is_empty() && changes.gone_findings.is_empty(),
        "{changes:?}"
    );
}
