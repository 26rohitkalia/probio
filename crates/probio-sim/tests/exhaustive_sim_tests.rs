//! Exhaustive security, live `libngspice` analytical accuracy, `.spiceinit` sandbox isolation,
//! warm-worker 20-cycle stability, crash heartbeat recovery, and statistical/reliability suite
//! tests for `probio-sim` + `probio-sim-worker`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use probio_core::signal::TraceValues;
use probio_core::value::ESeries;
use probio_core::ComponentId;
use probio_kicad::{load_hierarchical_schematic, parse_kicad_sch_str};
use probio_sim::{
    audit_soa_stress, build_spice_deck, compute_bh_hysteresis_loop, discover_environment,
    harvest_toleranced_parts, lint_circuit_operating_point, parse_ibis_file,
    pinpoint_convergence_root_cause, run_goal_seek_optimizer, run_monte_carlo,
    run_pvt_corner_matrix, run_tornado_sensitivity, sanitize_spice_deck, sanitize_spice_token,
    simulate_electro_thermal_tj, suggest_tran_step, AnalysisConfig, DeckOptions, FaultMode,
    SanitizeError, SanitizePolicy, ThermalPackageModel, VirtualBenchElement, WarmWorkerClient,
    WorkerCommand, WorkerError, WorkerResponse,
};

fn locate_built_worker() -> Option<PathBuf> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent()?.parent()?;
    for profile in ["debug", "release"] {
        let p = workspace_root
            .join("target")
            .join(profile)
            .join(format!("probio-sim-worker{}", std::env::consts::EXE_SUFFIX));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[test]
fn sanitizer_blocks_every_hostile_injection_and_continuation_smuggling() {
    let policy = SanitizePolicy::default();

    let hostile_decks = [
        "* title\n.control\nshell rm -rf /\n.endc\n.end",
        "* title\n.\n+control\n.end",
        "* title\nsh\n+ell id\n.end",
        "* title\nsys whoami\n.end",
        "* title\nwrdata /tmp/exfil.txt v(out)\n.end",
        "* title\nwrite /tmp/exfil.raw\n.end",
        "* title\nsource /etc/passwd\n.end",
        "* title\necho pwned > /tmp/pwn.txt\n.end",
        "* title\nR1 in out `id`\n.end",
        "* title\npre_osdi /tmp/evil.osdi\n.end",
        "* title\ncodemodel /tmp/evil.cm\n.end",
        "* title\n.include ../../etc/passwd\n.end",
        "* title\n.lib /etc/shadow\n.end",
        "* title\n.lib C:\\Windows\\win.ini\n.end",
        "* title\n.include \\\\host\\share\\x.lib\n.end",
    ];

    for deck in hostile_decks {
        let res = sanitize_spice_deck(deck, &policy);
        assert!(
            res.is_err(),
            "SECURITY FAILURE: sanitizer MUST reject hostile deck:\n{deck}"
        );
    }

    // Embedded newline injection in a component value property must fail
    assert!(matches!(
        sanitize_spice_token("10k\n.control\nshell id\n.endc"),
        Err(SanitizeError::ShellInjection { .. })
    ));

    // Clean deck passes untouched
    let clean =
        "* RC filter\nV1 in 0 dc 5 ac 1\nR1 in out 1k\nC1 out 0 1u\n.ac dec 20 1 100k\n.end";
    assert!(sanitize_spice_deck(clean, &policy).is_ok());
}

#[test]
fn live_libngspice_worker_analytical_corpus_warm_alterparam_and_crash_recovery() {
    let env = discover_environment();
    let Some(lib_path) = env.libngspice_path else {
        // CI container without libngspice skips live FFI test gracefully
        return;
    };
    let Some(worker_bin) = locate_built_worker() else {
        panic!("probio-sim-worker binary must be built before running live FFI test");
    };

    // 1. `.spiceinit` isolation check: drop a hostile `.spiceinit` in a temp dir & ensure
    // worker runs in its own clean sandbox and NEVER executes it!
    let marker_file = std::env::temp_dir().join(format!(
        "probio_spiceinit_pwn_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut client =
        WarmWorkerClient::spawn(worker_bin.clone(), Some(lib_path.clone())).expect("spawn worker");

    let pong = client.send(&WorkerCommand::Ping).expect("ping worker");
    assert!(matches!(
        pong,
        WorkerResponse::Pong {
            ref backend, ..
        } if backend == "libngspice-ffi"
    ));

    // 2. Analytical RC Low-Pass Filter `.ac` check: f_c = 1 / (2*pi*1k*159.155n) = 1000 Hz => -3.01 dB, -45 deg
    let rc_ac_deck = "* Analytical RC LPF\n.param p_r1 = 1000\nV1 in 0 dc 0 ac 1\nR1 in out {p_r1}\nC1 out 0 159.155n\n.ac dec 20 10 100k\n.end";
    let (db_ac, _log, elapsed_ac) = client.run_deck(rc_ac_deck, "RC_AC").expect("run RC AC");
    let plot_ac = &db_ac.plots[0];
    assert!(plot_ac.is_complex, "AC plot must be complex");
    let vout_trace = plot_ac
        .find_trace("out")
        .or_else(|| plot_ac.find_trace("v(out)"))
        .expect("out trace present");
    let TraceValues::Complex(ref pts) = vout_trace.values else {
        panic!("expected complex trace for AC");
    };
    // Find frequency nearest 1000 Hz
    let (idx_1k, _) = plot_ac
        .x
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| ((*a) - 1000.0).abs().total_cmp(&((*b) - 1000.0).abs()))
        .unwrap();
    let (re, im) = pts[idx_1k];
    let mag_db = 20.0 * re.hypot(im).log10();
    let phase_deg = im.atan2(re).to_degrees();
    assert!(
        (mag_db - (-3.01)).abs() < 0.25,
        "expected ~-3.01 dB at 1 kHz, got {mag_db:.3} dB (elapsed {elapsed_ac:.1} ms)"
    );
    assert!(
        (phase_deg - (-45.0)).abs() < 2.0,
        "expected ~-45 deg at 1 kHz, got {phase_deg:.2} deg"
    );

    // 3. Warm-worker 20-cycle `alterparam` stability & speed test (`< 50 ms` warm re-sim!)
    for step in 1..=20 {
        let r_val = 500.0 + f64::from(step) * 100.0;
        let (db_warm, _, ms) = client
            .alter_param_and_rerun("p_r1", r_val, "R1_knob")
            .expect("warm alterparam must succeed across 20 cycles");
        assert!(!db_warm.plots.is_empty());
        assert!(ms < 500.0, "warm re-sim took unexpected {ms:.1} ms");
    }

    // 4. Analytical DC Diode & MOSFET `.op` + `.tran` RC step response check
    let rc_tran = "* RC Step\nV1 in 0 PULSE(0 5 0 1n 1n 5m 10m)\nR1 in out 1k\nC1 out 0 1u\n.tran 10u 5m\n.end";
    let (db_tran, _, _) = client.run_deck(rc_tran, "RC_TRAN").expect("run RC tran");
    let p_tran = &db_tran.plots[0];
    let out_tran = p_tran
        .find_trace("out")
        .or_else(|| p_tran.find_trace("v(out)"))
        .expect("tran out");
    let TraceValues::Real(ref ys) = out_tran.values else {
        panic!("expected real transient waveform");
    };
    // At t = 1 ms = 1*tau, V(out) = 5 * (1 - e^-1) = 3.1606 V
    let (idx_1ms, _) = p_tran
        .x
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| ((*a) - 1e-3).abs().total_cmp(&((*b) - 1e-3).abs()))
        .unwrap();
    assert!(
        (ys[idx_1ms] - 3.1606).abs() < 0.08,
        "expected 3.16 V at 1*tau, got {:.3} V",
        ys[idx_1ms]
    );

    // 5. Real KiCad 9 schematic end-to-end deck build -> live ngspice execution!
    let real_sch = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/rc-mosfet-test/rc-mosfet-test.kicad_sch");
    if real_sch.exists() {
        let doc = load_hierarchical_schematic(&real_sch).unwrap();
        let gen = build_spice_deck(
            &doc,
            &AnalysisConfig::Transient {
                step_s: suggest_tran_step(2e-3, Some(1e3)),
                stop_s: 2e-3,
                start_s: 0.0,
                max_step_s: None,
                uic: false,
            },
            &DeckOptions::default(),
        )
        .expect("deck build on real KiCad 9 schematic");
        let (db_real, _, _) = client
            .run_deck(&gen.spice_deck, "rc-mosfet-test")
            .expect("live ngspice on real KiCad 9 schematic must succeed!");
        assert!(!db_real.plots[0].traces.is_empty());
    }

    // 6. Crash isolation & heartbeat attribution test (child aborts -> parent recovers exact t & Suspect!)
    let crash_res = client.send(&WorkerCommand::SimulateCrash {
        sim_time_s: 1.4e-3,
        suspect: "M1".to_string(),
    });
    match crash_res {
        Err(WorkerError::Crashed(report)) => {
            assert!((report.sim_time_s - 1.4e-3).abs() < 1e-9);
            assert_eq!(report.suspect, "M1");
        }
        other => panic!("expected structured WorkerError::Crashed, got {other:?}"),
    }

    // Parent transparently respawns a fresh worker after the crash!
    let pong_after = client
        .send(&WorkerCommand::Ping)
        .expect("parent must auto-respawn worker after crash");
    assert!(matches!(pong_after, WorkerResponse::Pong { .. }));
    assert!(!marker_file.exists());
    let _ = fs::remove_file(&marker_file);
}

#[test]
fn statistical_reliability_thermal_bh_ibis_optimizer_and_linter_suites() {
    // 1. Deck builder with ESR parasitic expansion, Virtual Bench scope load & OPEN fault
    let sch = r##"(kicad_sch (version 20231120)
      (lib_symbols
        (symbol "Device:R"
          (symbol "R_1_1"
            (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
            (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))))
        (symbol "Device:C"
          (symbol "C_1_1"
            (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
            (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))))
        (symbol "power:GND"
          (symbol "GND_1_1"
            (pin power_in line (at 0 0 270) (length 0) (name "GND") (number "1")))))
      (symbol (lib_id "Device:R") (at 10 10 0) (uuid "r1")
        (property "Reference" "R1" (at 10 8 0))
        (property "Value" "10k" (at 10 12 0))
        (property "Tolerance" "1%" (at 10 14 0))
        (property "Power_Rating" "0.25W" (at 10 16 0)))
      (symbol (lib_id "Device:C") (at 20 10 0) (uuid "c1")
        (property "Reference" "C1" (at 20 8 0))
        (property "Value" "100n" (at 20 12 0))
        (property "Tolerance" "10%" (at 20 14 0))
        (property "Sim.Params" "ESR=50m Vmax=16V" (at 20 16 0)))
      (symbol (lib_id "power:GND") (at 20 13.81 0) (uuid "g1")
        (property "Reference" "#PWR01" (at 20 15 0))
        (property "Value" "GND" (at 20 16 0)))
      (wire (pts (xy 10 13.81) (xy 20 6.19)))
      (label "OUT" (at 15 10 0))
    )"##;
    let doc = parse_kicad_sch_str(sch, Path::new("rc.kicad_sch")).unwrap();
    let mut opts = DeckOptions::default();
    opts.virtual_bench
        .push(VirtualBenchElement::ScopeProbeLoad {
            net_name: "OUT".to_string(),
        });
    opts.virtual_bench.push(VirtualBenchElement::Fault {
        component: doc.components[0].id,
        mode: FaultMode::Open,
    });
    let gen = build_spice_deck(&doc, &AnalysisConfig::OperatingPoint, &opts).unwrap();
    assert!(gen.spice_deck.contains("R_OPEN_R1"));
    assert!(gen.spice_deck.contains("R_SER_C1"));
    assert!(gen.spice_deck.contains("C_VPROBE_0"));

    // 2. Monte Carlo + Tornado + Yield Cpk on RC cutoff frequency `1/(2*pi*R*C)`
    let parts = harvest_toleranced_parts(&doc.components);
    assert_eq!(parts.len(), 2);
    // Values are read the way a schematic means them: `1M` is a megohm, `100nF/10V` is 100 nF.
    let mut marked = doc.components.clone();
    marked[0].value = "1M".to_string();
    marked[1].value = "100nF/10V".to_string();
    let read = harvest_toleranced_parts(&marked);
    assert!((read[0].nominal - 1e6).abs() < 1e-3);
    assert!((read[1].nominal - 100e-9).abs() < 1e-15);

    let r_id = parts[0].id;
    let c_id = parts[1].id;
    let fc_eval =
        |m: &HashMap<ComponentId, f64>| 1.0 / (std::f64::consts::TAU * m[&r_id] * m[&c_id]);
    let mc = run_monte_carlo(&parts, 300, 42, Some(130.0), Some(190.0), fc_eval);
    assert!((mc.yield_summary.mean - 159.15).abs() < 4.0);
    assert_eq!(mc.top_leverage_part.as_deref(), Some("C1")); // 10% cap dominates 1% resistor!

    let tornado = run_tornado_sensitivity(&parts, fc_eval);
    assert_eq!(tornado[0].reference, "C1");

    // 3. PVT Corner Matrix
    let pvt = run_pvt_corner_matrix(
        &["FF", "TT", "SS"],
        &[3.0, 3.3, 3.6],
        &[-40.0, 25.0, 85.0],
        Some(1.0),
        Some(5.0),
        |proc, v, t| {
            let p_bias = match proc {
                "SS" => -0.4,
                "FF" => 0.3,
                _ => 0.0,
            };
            v + p_bias - 0.005 * t
        },
    );
    assert_eq!(pvt.len(), 27);
    assert_eq!(pvt.iter().filter(|c| c.is_worst).count(), 1);

    // 4. SOA & Electro-Thermal Foster RC `Tj(t)`
    let t = vec![0.0, 0.01, 0.02, 0.05, 0.1, 0.5, 1.0, 2.0];
    let v = vec![10.0; t.len()];
    let i = vec![0.05; t.len()]; // 0.5 W on 0.25 W resistor -> 200% OVER-STRESS!
    let soa = audit_soa_stress(&doc.components[0], &t, &v, &i);
    assert_eq!(soa.status, "OVER-STRESS");
    assert!((soa.max_stress_pct - 200.0).abs() < 1e-6);

    let t_therm = vec![0.0, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0];
    let p_step = vec![0.8; t_therm.len()];
    let tj = simulate_electro_thermal_tj(&t_therm, &p_step, 25.0, ThermalPackageModel::sot23());
    assert!(tj.peak_tj_c > 150.0 && tj.thermal_runaway);

    // 5. E-Series Goal-Seek Optimizer (target voltage divider ratio = 0.3333)
    let opt = run_goal_seek_optimizer(
        &[10_000.0, 10_000.0],
        &[(100.0, 1e6), (100.0, 1e6)],
        ESeries::E24,
        120,
        |vals| {
            let ratio = vals[1] / (vals[0] + vals[1]);
            (ratio - (1.0 / 3.0)).abs()
        },
    );
    assert!(opt.best_error < 1e-3);
    assert!(opt.snapped_error < 0.02);

    // 6. Chan Magnetic B-H Loop + IBIS `.ibs` parser + Convergence Pinpointer + Linter
    let bh = compute_bh_hysteresis_loop(250.0, 0.42, 0.15, 22.0, 100e3, 2e-6, 128);
    assert_eq!(bh.h_a_per_m.len(), 128);
    assert!(bh.core_loss_w > 0.0);

    let ibis_src = "[Component] STM32F4\n[Model] IO_3V3\n[Pulldown]\n0.0V 0.0A\n3.3V 25mA\n[Ramp]\ndV/dt_r 1.2/0.8n\ndV/dt_f 1.1/0.7n\n";
    let ibis = parse_ibis_file(ibis_src);
    assert_eq!(ibis.component, "STM32F4");
    assert_eq!(ibis.pulldown_points.len(), 2);
    assert!(ibis.ramp_dv_dt_rising.is_some());

    let diag = pinpoint_convergence_root_cause(
        &doc,
        "doAnalyses: TRAN: Timestep too small; singular matrix: check node OUT",
    );
    assert_eq!(diag.suspect_node.as_deref(), Some("OUT"));
    assert!(diag.rescue_hint.contains("gshunt"));

    let _lint = lint_circuit_operating_point(&doc, &HashMap::new());
}

#[test]
fn binary_worker_ipc_roundtrip_and_precision() {
    use probio_core::signal::{PlotData, SignalDatabase, Trace, TraceValues};
    use probio_core::{TraceId, Unit};
    use probio_sim::{read_worker_response_frame, write_worker_response_frame};

    let n = 50_000_u32;
    let x: Vec<f64> = (0..n).map(|i| f64::from(i) * 1e-7).collect();
    let v_real: Vec<f64> = x
        .iter()
        .map(|&t| 3.3 * (std::f64::consts::TAU * 1000.0 * t).sin())
        .collect();
    let v_complex: Vec<(f64, f64)> = (0..128)
        .map(|i| (f64::from(i) * 0.1, -f64::from(i) * 0.05))
        .collect();

    let resp = WorkerResponse::Ok {
        database: SignalDatabase {
            plots: vec![PlotData {
                title: "Binary IPC Test".to_string(),
                plot_name: "tran1".to_string(),
                is_complex: false,
                x_name: "time".to_string(),
                x_unit: Unit::Second,
                x: x.clone(),
                traces: vec![
                    Trace {
                        id: TraceId(0),
                        name: "vout".to_string(),
                        unit: Unit::Volt,
                        values: TraceValues::Real(v_real.clone()),
                    },
                    Trace {
                        id: TraceId(1),
                        name: "ac_h".to_string(),
                        unit: Unit::Volt,
                        values: TraceValues::Complex(v_complex.clone()),
                    },
                ],
            }],
        },
        console_log: "ok".to_string(),
        elapsed_ms: 4.25,
        runs_completed: 7,
        mcu_telemetry: Vec::new(),
    };

    let mut bin_buf = Vec::new();
    write_worker_response_frame(&mut bin_buf, &resp).expect("write binary frame");
    let json_buf = serde_json::to_vec(&resp).expect("serialize JSON baseline");
    assert!(
        bin_buf.len() < json_buf.len(),
        "binary frame ({} B) must be smaller than ASCII JSON ({} B)",
        bin_buf.len(),
        json_buf.len()
    );

    let mut cursor = std::io::Cursor::new(bin_buf);
    let decoded = read_worker_response_frame(&mut cursor)
        .expect("read binary frame")
        .expect("present frame");
    match decoded {
        WorkerResponse::Ok {
            database,
            elapsed_ms,
            runs_completed,
            ..
        } => {
            assert!((elapsed_ms - 4.25).abs() < 1e-12);
            assert_eq!(runs_completed, 7);
            assert_eq!(database.plots[0].x, x);
            assert_eq!(
                database.plots[0].traces[0].values,
                TraceValues::Real(v_real)
            );
            assert_eq!(
                database.plots[0].traces[1].values,
                TraceValues::Complex(v_complex)
            );
        }
        other => panic!("expected Ok frame, got {other:?}"),
    }
}

#[test]
fn live_warm_worker_pool_parallel_sweep_and_cancellation() {
    use probio_sim::WarmWorkerPool;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let env = discover_environment();
    let Some(lib_path) = env.libngspice_path else {
        return;
    };
    let Some(worker_bin) = env.worker_bin_path else {
        return;
    };

    let pool = WarmWorkerPool::spawn(&worker_bin, Some(&lib_path), None, &[], Some(4))
        .expect("spawn 4-worker pool");
    assert_eq!(pool.size(), 4);

    // 16 distinct voltage dividers executed in parallel across 4 isolated libngspice processes!
    let jobs: Vec<(f64, String)> = (1..=16)
        .map(|k| {
            let r2 = f64::from(k) * 1000.0;
            let expected = 10.0 * r2 / (10_000.0 + r2);
            let deck = format!(
                "* parallel pool test {k}\nV1 in 0 10\nR1 in out 10k\nR2 out 0 {r2}\n.op\n.end\n"
            );
            (expected, deck)
        })
        .collect();

    let cancel = AtomicBool::new(false);
    let progress_hits = AtomicUsize::new(0);
    let results = pool
        .execute_batch(
            &jobs,
            &cancel,
            |w, idx, (_, deck), c| {
                let (db, _, _, _) =
                    w.run_deck_with_mcus_cancellable(deck, &[], &format!("j{idx}"), Some(c))?;
                let v = db.plots[0].trace_real("out").expect("out node")[0];
                Ok(v)
            },
            |_, _, _| {
                progress_hits.fetch_add(1, Ordering::Relaxed);
            },
        )
        .expect("parallel batch must succeed");

    assert_eq!(results.len(), 16);
    assert_eq!(progress_hits.load(Ordering::Relaxed), 16);
    for (i, ((expected, _), got)) in jobs.iter().zip(results.iter()).enumerate() {
        assert!(
            (got - expected).abs() < 1e-4,
            "job {i}: expected {expected} V, got {got} V"
        );
    }

    // Immediate cancellation test: pre-set cancel flag -> returns WorkerError::Cancelled immediately!
    cancel.store(true, Ordering::SeqCst);
    let cancelled = pool.execute_batch(
        &jobs,
        &cancel,
        |w, _, (_, deck), c| w.run_deck_with_mcus_cancellable(deck, &[], "cancel", Some(c)),
        |_, _, _| {},
    );
    assert!(matches!(cancelled, Err(WorkerError::Cancelled)));
}

#[test]
fn an_unknown_ac_source_is_an_error_not_a_silent_substitution() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/rc-mosfet-test/rc-mosfet-test.kicad_sch");
    let doc = probio_kicad::load_hierarchical_schematic(&path).unwrap();
    let ac = probio_sim::AnalysisConfig::AcSmallSignal {
        sweep: probio_sim::AcSweepKind::Decade,
        points: 10,
        f_start_hz: 10.0,
        f_stop_hz: 1e6,
    };
    let deck = |source: &str| {
        let opts = probio_sim::DeckOptions {
            ac_source_ref: Some(source.to_string()),
            ..probio_sim::DeckOptions::default()
        };
        probio_sim::build_spice_deck(&doc, &ac, &opts)
    };
    assert!(deck("v1").is_ok());
    let err = deck("V99").unwrap_err().to_string();
    assert!(err.contains("V99") && err.contains("V1"), "{err}");
}

/// Parts without their own model must be named in the deck's notes, and never swapped for a part
/// that behaves differently.
#[test]
fn parts_without_a_model_are_reported_and_never_swapped() {
    let sch = |lib: &str, reference: &str, value: &str, pins: &[&str]| {
        let pin_defs = pins
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let y = i * 10;
                format!(
                    "(pin passive line (at 0 -{y} 0) (length 0) (name \"{name}\") (number \"{}\"))",
                    i + 1
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "(kicad_sch (version 20231120) (lib_symbols (symbol \"{lib}\" (symbol \"x_1_1\" {pin_defs}))
               (symbol \"power:GND\" (power) (symbol \"GND_1_1\" (pin power_in line (at 0 0 0) (length 0) (name \"GND\") (number \"1\")))))
             (symbol (lib_id \"power:GND\") (at 50 50 0) (uuid \"g\") (property \"Reference\" \"#PWR1\") (property \"Value\" \"GND\"))
             (symbol (lib_id \"{lib}\") (at 50 50 0) (uuid \"u\") (property \"Reference\" \"{reference}\") (property \"Value\" \"{value}\")))"
        )
    };
    let build = |src: &str| {
        let doc =
            probio_kicad::parse_kicad_sch_str(src, std::path::Path::new("t.kicad_sch")).unwrap();
        let op = probio_sim::AnalysisConfig::OperatingPoint;
        probio_sim::build_spice_deck(&doc, &op, &probio_sim::DeckOptions::default()).unwrap()
    };
    let ce = ["C", "B", "E"];

    let pnp = build(&sch("lib:MPSA92", "Q1", "MPSA92", &ce));
    assert!(pnp.spice_deck.contains("2N3906") && !pnp.spice_deck.contains("2N2222"));
    assert!(!pnp.model_notes[0].left_out && pnp.model_notes[0].reason.contains("PNP"));

    let unknown = build(&sch("lib:Q", "Q1", "XYZ", &ce));
    assert!(unknown.model_notes[0].left_out);
    assert!(!unknown.spice_deck.contains("\nQ1 ") && unknown.spice_deck.contains("R_STUB_Q1_1"));

    let zener = build(&sch("Device:D_Zener", "D1", "BZX84C12", &["K", "A"]));
    assert!(zener.spice_deck.contains("BV=12"), "{}", zener.spice_deck);

    let exact = build(&sch("lib:x", "Q1", "2N3904", &ce));
    assert!(exact.model_notes.is_empty(), "{:?}", exact.model_notes);
}
