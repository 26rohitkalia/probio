//! Reproducible real-physics performance benchmark suite for `docs/PERFORMANCE.md`.
//!
//! Run with:
//! `cargo build --release -p probio-sim-worker && PROBIO_SIM_WORKER=./target/release/probio-sim-worker cargo run --release -p probio-sim --example perf_report`

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use probio_core::signal::{PlotData, SignalDatabase, Trace, TraceValues};
use probio_core::{TraceId, Unit};
use probio_kicad::load_hierarchical_schematic;
use probio_sim::{
    build_spice_deck, default_pool_size, discover_environment, read_worker_response_frame,
    write_worker_response_frame, AnalysisConfig, DeckOptions, WarmWorkerClient, WarmWorkerPool,
    WorkerResponse,
};

fn build_synthetic_db(n_samples: usize, n_traces: usize) -> SignalDatabase {
    let x: Vec<f64> = (0..n_samples).map(|i| i as f64 * 1e-9).collect();
    let mut traces = Vec::with_capacity(n_traces);
    for t in 0..n_traces {
        let mut vals = Vec::with_capacity(n_samples);
        for i in 0..n_samples {
            let v = (i as f64 * 0.001 + t as f64).sin() * 3.3 + 1.65;
            vals.push(v);
        }
        traces.push(Trace {
            id: TraceId(t as u32),
            name: format!("v_node_{t}"),
            unit: Unit::Volt,
            values: TraceValues::Real(vals),
        });
    }
    SignalDatabase {
        plots: vec![PlotData {
            title: "Transient Analysis".to_string(),
            plot_name: "tran1".to_string(),
            is_complex: false,
            x_name: "time".to_string(),
            x_unit: Unit::Second,
            x,
            traces,
        }],
    }
}

fn bench_ipc(label: &str, n_samples: usize, n_traces: usize) {
    let db = build_synthetic_db(n_samples, n_traces);
    let resp = WorkerResponse::Ok {
        database: db,
        console_log: String::new(),
        elapsed_ms: 1.0,
        runs_completed: 1,
        mcu_telemetry: Vec::new(),
    };

    // Baseline: ASCII JSON serialization + deserialization
    let t0 = Instant::now();
    let json_str = serde_json::to_string(&resp).expect("json enc");
    let json_enc_ms = t0.elapsed().as_secs_f64() * 1e3;
    let t1 = Instant::now();
    let _dec_json: WorkerResponse = serde_json::from_str(&json_str).expect("json dec");
    let json_dec_ms = t1.elapsed().as_secs_f64() * 1e3;
    let json_bytes = json_str.len();

    // New: Binary PRB1 length-prefixed raw LE f64 frame
    let mut bin_buf = Vec::with_capacity(n_samples * (n_traces + 1) * 8 + 4096);
    let t2 = Instant::now();
    write_worker_response_frame(&mut bin_buf, &resp).expect("bin enc");
    let bin_enc_ms = t2.elapsed().as_secs_f64() * 1e3;
    let t3 = Instant::now();
    let mut cur = Cursor::new(&bin_buf);
    let _dec_bin = read_worker_response_frame(&mut cur).expect("bin dec");
    let bin_dec_ms = t3.elapsed().as_secs_f64() * 1e3;
    let bin_bytes = bin_buf.len();

    let json_tot = json_enc_ms + json_dec_ms;
    let bin_tot = bin_enc_ms + bin_dec_ms;
    println!(
        "IPC [{label}] JSON: {:.2} MB, enc={json_enc_ms:.2}ms dec={json_dec_ms:.2}ms total={json_tot:.2}ms | \
         Binary PRB1: {:.2} MB, enc={bin_enc_ms:.2}ms dec={bin_dec_ms:.2}ms total={bin_tot:.2}ms | \
         speedup={:.1}x size_ratio={:.2}x",
        json_bytes as f64 / 1e6,
        bin_bytes as f64 / 1e6,
        json_tot / bin_tot.max(1e-6),
        json_bytes as f64 / bin_bytes.max(1) as f64
    );
}

fn bench_parallel_sweeps() {
    let env = discover_environment();
    let worker_bin = env.worker_bin_path.expect("worker binary");
    let lib_path = env.libngspice_path;

    let deck_for = |r_val: f64, temp_c: f64| {
        format!(
            "\
* Real RC-NMOS sweep benchmark
V1 vin 0 PULSE(0 5 20u 2u 2u 100u 250u)
R1 vin vgate {r_val:.3}
C1 vgate 0 47n
V2 vdd 0 dc 12
R2 vdd vout 470
M1 vout vgate 0 0 2N7002
.model 2N7002 NMOS (VTO=2.1 KP=0.35 RD=1.2 RS=0.3)
.temp {temp_c:.1}
.tran 200n 2m
.end
"
        )
    };

    // 1. 27-Corner PVT (3 temps x 3 R tol x 3 Vdd tol)
    let pvt_decks: Vec<(String, String)> = [-40.0, 27.0, 125.0]
        .iter()
        .flat_map(|&t| {
            [0.9, 1.0, 1.1].iter().flat_map(move |&rs| {
                [0.95, 1.0, 1.05]
                    .iter()
                    .map(move |&vs| (deck_for(1000.0 * rs * vs, t), format!("pvt_{t}_{rs}_{vs}")))
            })
        })
        .collect();

    // Sequential (1 warm worker)
    let mut seq_worker =
        WarmWorkerClient::spawn(worker_bin.clone(), lib_path.clone()).expect("spawn worker");
    // Warm up single worker
    let _ = seq_worker
        .run_deck(&pvt_decks[0].0, "warmup")
        .expect("warmup");
    let t_seq_pvt = Instant::now();
    for (d, lbl) in &pvt_decks {
        let _ = seq_worker.run_deck(d, lbl).expect("seq pvt run");
    }
    let seq_pvt_ms = t_seq_pvt.elapsed().as_secs_f64() * 1e3;

    // Parallel WarmWorkerPool
    let pool_n = default_pool_size();
    let pool = WarmWorkerPool::spawn(&worker_bin, lib_path.as_deref(), None, &[], Some(pool_n))
        .expect("spawn pool");
    let cancel = AtomicBool::new(false);
    // Warm up pool workers once
    let _ = pool.execute_batch(
        &pvt_decks[..pool_n.min(pvt_decks.len())],
        &cancel,
        |w, _, (d, l), c| w.run_deck_with_mcus_cancellable(d, &[], l, Some(c)),
        |_, _, _| {},
    );
    let t_par_pvt = Instant::now();
    let res = pool
        .execute_batch(
            &pvt_decks,
            &cancel,
            |w, _, (d, l), c| w.run_deck_with_mcus_cancellable(d, &[], l, Some(c)),
            |_, _, _| {},
        )
        .expect("par pvt");
    let par_pvt_ms = t_par_pvt.elapsed().as_secs_f64() * 1e3;
    assert_eq!(res.len(), 27);
    println!(
        "PVT-27 (real libngspice, 10k pts/run): seq(1 worker)={seq_pvt_ms:.1}ms | parallel({pool_n} workers)={par_pvt_ms:.1}ms | speedup={:.2}x",
        seq_pvt_ms / par_pvt_ms.max(1e-6)
    );

    // 2. 100-Run Monte Carlo
    let mc_decks: Vec<(String, String)> = (0..100)
        .map(|i| {
            let scale = 0.90 + f64::from(i) * 0.002;
            (deck_for(1000.0 * scale, 27.0), format!("mc_{i}"))
        })
        .collect();
    let t_seq_mc = Instant::now();
    for (d, lbl) in &mc_decks {
        let _ = seq_worker.run_deck(d, lbl).expect("seq mc run");
    }
    let seq_mc_ms = t_seq_mc.elapsed().as_secs_f64() * 1e3;

    let t_par_mc = Instant::now();
    let mc_res = pool
        .execute_batch(
            &mc_decks,
            &cancel,
            |w, _, (d, l), c| w.run_deck_with_mcus_cancellable(d, &[], l, Some(c)),
            |_, _, _| {},
        )
        .expect("par mc");
    let par_mc_ms = t_par_mc.elapsed().as_secs_f64() * 1e3;
    assert_eq!(mc_res.len(), 100);
    println!(
        "MC-100 (real libngspice, 10k pts/run): seq(1 worker)={seq_mc_ms:.1}ms | parallel({pool_n} workers)={par_mc_ms:.1}ms | speedup={:.2}x",
        seq_mc_ms / par_mc_ms.max(1e-6)
    );
}

fn bench_wild_kicad_corpus() {
    let env = discover_environment();
    let worker_bin = env.worker_bin_path.expect("worker binary");
    let lib_path = env.libngspice_path;
    let corpus = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/wild_kicad_corpus");
    let projects = [
        ("01_kicad_sallen_key", "sallen_key.kicad_sch"),
        ("02_kicad_rectifier", "rectifier.kicad_sch"),
        ("03_kicad_complex_hierarchy", "complex_hierarchy.kicad_sch"),
        (
            "04_kicad_multichannel_mixer",
            "multichannel_mixer.kicad_sch",
        ),
        ("05_kicad_stickhub", "StickHub.kicad_sch"),
        ("06_olimex_esp32_poe", "ESP32-PoE_Rev_M2.kicad_sch"),
    ];
    let mut worker = WarmWorkerClient::spawn(worker_bin, lib_path).expect("spawn worker");
    let mut passed = 0_usize;
    for (dir, file) in projects {
        let path = corpus.join(dir).join(file);
        let t0 = Instant::now();
        let doc = load_hierarchical_schematic(&path).expect("parse");
        let parse_ms = t0.elapsed().as_secs_f64() * 1e3;

        let t1 = Instant::now();
        let deck = build_spice_deck(
            &doc,
            &AnalysisConfig::OperatingPoint,
            &DeckOptions::default(),
        )
        .expect("deck");
        let deck_ms = t1.elapsed().as_secs_f64() * 1e3;

        let t2 = Instant::now();
        let (db, _, _) = worker.run_deck(&deck.spice_deck, dir).expect("spice");
        let spice_ms = t2.elapsed().as_secs_f64() * 1e3;
        assert!(!db.plots.is_empty());
        passed += 1;
        println!(
            "WILD [{dir}] comps={} nets={} parse={parse_ms:.2}ms deck={deck_ms:.2}ms libngspice={spice_ms:.2}ms",
            doc.components.len(),
            doc.nets.len()
        );
    }
    println!("WILD TOTAL: {passed}/{} passed (100%)", projects.len());
}

fn main() {
    bench_ipc("100k x 4 traces", 100_000, 4);
    bench_ipc("1M x 4 traces", 1_000_000, 4);
    bench_parallel_sweeps();
    bench_wild_kicad_corpus();
}
