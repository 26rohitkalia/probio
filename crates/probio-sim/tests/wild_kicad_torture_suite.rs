//! Automated Unmodified Wild GitHub KiCad 8/9/10 Torture Suite (`Phase 3 · Item 12`).
//!
//! Exercises Probio's parser, spatial index, embedded symbol graphics extractor, lossless CST
//! patcher, SPICE deck builder, and live `libngspice` execution against 6 diverse, completely
//! unmodified real-world open-source KiCad 8/9/10 projects (see `wild_kicad_corpus/MANIFEST.md`).

use std::fs;
use std::path::PathBuf;

use probio_kicad::{apply_symbol_patches_in_memory, load_hierarchical_schematic, SymbolPatch};
use probio_sim::{
    build_spice_deck, discover_environment, AnalysisConfig, DeckOptions, WarmWorkerClient,
};

struct WildProjectCase {
    name: &'static str,
    rel_path: &'static str,
    min_components: usize,
    min_nets: usize,
    expect_sheets: bool,
}

const WILD_PROJECTS: &[WildProjectCase] = &[
    WildProjectCase {
        name: "01_kicad_sallen_key",
        rel_path: "tests/wild_kicad_corpus/01_kicad_sallen_key/sallen_key.kicad_sch",
        min_components: 5,
        min_nets: 4,
        expect_sheets: false,
    },
    WildProjectCase {
        name: "02_kicad_rectifier",
        rel_path: "tests/wild_kicad_corpus/02_kicad_rectifier/rectifier.kicad_sch",
        min_components: 4,
        min_nets: 3,
        expect_sheets: false,
    },
    WildProjectCase {
        name: "03_kicad_complex_hierarchy",
        rel_path: "tests/wild_kicad_corpus/03_kicad_complex_hierarchy/complex_hierarchy.kicad_sch",
        min_components: 20,
        min_nets: 10,
        expect_sheets: true,
    },
    WildProjectCase {
        name: "04_kicad_multichannel_mixer",
        rel_path:
            "tests/wild_kicad_corpus/04_kicad_multichannel_mixer/multichannel_mixer.kicad_sch",
        min_components: 30,
        min_nets: 15,
        expect_sheets: true,
    },
    WildProjectCase {
        name: "05_kicad_stickhub",
        rel_path: "tests/wild_kicad_corpus/05_kicad_stickhub/StickHub.kicad_sch",
        min_components: 20,
        min_nets: 10,
        expect_sheets: false,
    },
    WildProjectCase {
        name: "06_olimex_esp32_poe",
        rel_path: "tests/wild_kicad_corpus/06_olimex_esp32_poe/ESP32-PoE_Rev_M2.kicad_sch",
        min_components: 80,
        min_nets: 30,
        expect_sheets: false,
    },
];

fn locate_worker() -> Option<PathBuf> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent()?.parent()?;
    for prof in ["debug", "release"] {
        let p = root
            .join("target")
            .join(prof)
            .join(format!("probio-sim-worker{}", std::env::consts::EXE_SUFFIX));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn spawn_live_worker() -> Option<WarmWorkerClient> {
    let env = discover_environment();
    let lib = env.libngspice_path?;
    let worker_bin = locate_worker()?;
    WarmWorkerClient::spawn(worker_bin, Some(lib)).ok()
}

#[test]
fn wild_github_kicad_8_9_10_unmodified_torture_suite() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut worker = spawn_live_worker();

    let mut passed_parse = 0_usize;
    let mut passed_cst = 0_usize;
    let mut passed_netlist = 0_usize;
    let mut passed_live_spice = 0_usize;

    for case in WILD_PROJECTS {
        let sch_path = manifest_dir.join(case.rel_path);
        assert!(
            sch_path.is_file(),
            "missing wild corpus file: {}",
            sch_path.display()
        );

        // 1. Hierarchical Parse + Embedded Symbols + Spatial Index + Canvas Geometry Sanity
        let doc = load_hierarchical_schematic(&sch_path)
            .unwrap_or_else(|e| panic!("[{}] parse failed: {e}", case.name));
        assert!(
            doc.components.len() >= case.min_components,
            "[{}] expected >= {} components, got {}",
            case.name,
            case.min_components,
            doc.components.len()
        );
        assert!(
            doc.nets.len() >= case.min_nets,
            "[{}] expected >= {} nets, got {}",
            case.name,
            case.min_nets,
            doc.nets.len()
        );
        if case.expect_sheets {
            assert!(
                !doc.sheets.is_empty(),
                "[{}] expected hierarchical sub-sheets",
                case.name
            );
        }
        // Verify all bounding boxes & pin coordinates are finite for canvas rendering
        for comp in &doc.components {
            assert!(
                comp.x.is_finite()
                    && comp.y.is_finite()
                    && comp.bbox_min.0.is_finite()
                    && comp.bbox_min.1.is_finite()
                    && comp.bbox_max.0.is_finite()
                    && comp.bbox_max.1.is_finite(),
                "[{}] non-finite canvas geometry on {}",
                case.name,
                comp.reference
            );
        }
        for pin in &doc.pins {
            assert!(
                pin.x.is_finite() && pin.y.is_finite(),
                "[{}] non-finite pin coordinate on pin {}",
                case.name,
                pin.number
            );
        }
        passed_parse += 1;

        // 2. Lossless CST Surgical Patch Roundtrip on a real root-sheet component
        let raw_src = fs::read_to_string(&sch_path).expect("read raw sch");
        if let Some(target_comp) = doc
            .components
            .iter()
            .find(|c| c.sheet_path == "/" && !c.is_power_symbol() && !c.is_pwr_flag())
        {
            let patch = SymbolPatch::SetProperty {
                symbol_uuid: target_comp.uuid.clone(),
                property_name: "Value".to_string(),
                new_value: "4.7k".to_string(),
            };
            let patched = apply_symbol_patches_in_memory(&raw_src, &[patch])
                .unwrap_or_else(|e| panic!("[{}] CST patch failed: {e}", case.name));
            assert!(
                patched.contains("\"4.7k\""),
                "[{}] patched CST must contain new value",
                case.name
            );
            // Verify surrounding bytes outside the patched line remained intact (size delta < 128 B)
            let size_diff = raw_src.len().abs_diff(patched.len());
            assert!(
                size_diff < 128,
                "[{}] CST patch unexpectedly altered {size_diff} bytes",
                case.name
            );
        }
        passed_cst += 1;

        // 3. SPICE Netlist Generation (must gracefully handle wild values, DNP, custom power, multi-unit!)
        // Same settings as pressing Run in the app: helping the solver here would hide real hangs.
        let analysis = AnalysisConfig::Transient {
            step_s: 4e-6,
            stop_s: 2e-3,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };
        let mut opts = DeckOptions {
            inject_ammeters: true,
            ..DeckOptions::default()
        };
        if let Some(dir) = sch_path.parent() {
            opts.sanitize_policy.project_dir = Some(dir.to_path_buf());
            opts.sanitize_policy.allowed_roots = vec![dir.to_path_buf()];
        }
        let gen = match build_spice_deck(&doc, &analysis, &opts) {
            Ok(g) => g,
            Err(e) => {
                eprintln!(
                    "FAIL_NETLIST [{}] comps={} nets={}: {e}",
                    case.name,
                    doc.components.len(),
                    doc.nets.len()
                );
                continue;
            }
        };
        assert!(
            gen.spice_deck.contains(".end"),
            "[{}] generated SPICE deck missing .end",
            case.name
        );
        passed_netlist += 1;

        // 4. Live `libngspice` Execution!
        if let Some(ref mut w) = worker {
            match w.run_deck(&gen.spice_deck, case.name) {
                Ok((db, log, elapsed_ms)) => {
                    // The first try at the operating point must have a chance: the fallbacks can hang.
                    assert!(!log.contains("singular matrix"), "[{}] {log}", case.name);
                    assert!(
                        !db.plots.is_empty() && !db.plots[0].traces.is_empty(),
                        "[{}] libngspice returned empty plot",
                        case.name
                    );
                    eprintln!(
                        "PASS [{}] comps={} nets={} sheets={} spice_pts={} ({elapsed_ms:.1} ms)",
                        case.name,
                        doc.components.len(),
                        doc.nets.len(),
                        doc.sheets.len(),
                        db.plots[0].x.len()
                    );
                    passed_live_spice += 1;
                }
                Err(err) => {
                    eprintln!(
                        "FAIL_SPICE [{}] comps={} nets={}: {err:?}\n--- DECK TAIL ---\n{}\n---",
                        case.name,
                        doc.components.len(),
                        doc.nets.len(),
                        gen.spice_deck
                            .lines()
                            .rev()
                            .take(40)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect::<Vec<_>>()
                            .join("\n")
                    );
                }
            }
        }
    }

    assert_eq!(passed_parse, WILD_PROJECTS.len());
    assert_eq!(passed_cst, WILD_PROJECTS.len());
    assert_eq!(passed_netlist, WILD_PROJECTS.len());
    if worker.is_some() {
        assert_eq!(passed_live_spice, WILD_PROJECTS.len());
    }
}

/// Two sources that disagree have no solution. That must surface as an error with ngspice's reason,
/// never as a successful run without data.
#[test]
fn a_circuit_ngspice_cannot_solve_reports_why() {
    let Some(mut worker) = spawn_live_worker() else {
        eprintln!("skipped: libngspice worker not available");
        return;
    };
    let deck = "* two sources\nV1 a 0 5\nV2 a 0 3\nR1 a 0 1k\n.tran 1u 1m\n.end\n";
    let err = worker.run_deck(deck, "two_sources").unwrap_err();
    assert!(err.to_string().contains("could not solve"), "{err}");
}

/// This sheet has no positive high-voltage and no negative supply when opened on its own. It still
/// runs, and says what is missing.
#[test]
fn a_sheet_without_its_supplies_runs_and_names_them() {
    let Some(mut worker) = spawn_live_worker() else {
        eprintln!("skipped: libngspice worker not available");
        return;
    };
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/wild_kicad_corpus/03_kicad_complex_hierarchy/ampli_ht.kicad_sch");
    let doc = load_hierarchical_schematic(&path).unwrap();
    let tran = AnalysisConfig::Transient {
        step_s: 4e-6,
        stop_s: 2e-3,
        start_s: 0.0,
        max_step_s: None,
        uic: false,
    };
    let deck = build_spice_deck(&doc, &tran, &DeckOptions::default()).unwrap();
    worker.run_deck(&deck.spice_deck, "ampli_ht").unwrap();
    for net in ["HT", "-VAA"] {
        let rail = deck.rails.iter().find(|r| r.net == net).unwrap();
        assert_eq!(rail.from, probio_sim::RailSource::Unknown, "{net}");
    }
}

/// Capacitors to nowhere, one in each channel, must not need ngspice's fallbacks, and a net that parts feed must not get a path that hides its missing supply.
#[test]
fn only_nets_behind_capacitors_get_a_path_to_ground() {
    let deck = |file: &str| {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/wild_kicad_corpus")
            .join(file);
        let doc = load_hierarchical_schematic(&path).unwrap();
        let op = AnalysisConfig::Transient {
            step_s: 4e-6,
            stop_s: 2e-3,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };
        build_spice_deck(&doc, &op, &DeckOptions::default())
            .unwrap()
            .spice_deck
    };
    let leaks = |deck: &str| {
        deck.lines()
            .filter_map(|l| l.strip_prefix("G_LEAK_")?.split(' ').next())
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        leaks(&deck(
            "04_kicad_multichannel_mixer/multichannel_mixer.kicad_sch"
        )),
        [
            "CH1_Net_20",
            "CH2_Net_20",
            "CH3_Net_20",
            "CH4_Net_20",
            "Net_7"
        ]
    );
    assert!(leaks(&deck("03_kicad_complex_hierarchy/ampli_ht.kicad_sch")).is_empty());
}
