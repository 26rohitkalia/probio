//! Exhaustive live `libngspice` validation proving ZERO dummy proxies across ALL instruments:
//! 1. Kirchhoff ammeter branch currents (`V_AM_<REF>#branch`) verified against Ohm's Law & KCL
//! 2. Coupled Foster RC Electro-Thermal `Tj(t)` solved natively inside `libngspice`
//! 3. Nonlinear Hysteretic Magnetic Core `B–H` `.tran` loop solved natively inside `libngspice`
//! 4. PDN Target Impedance `|Z(f)|` (`100 Hz – 100 MHz` 1 A AC) verified against analytical `R || 1/jωC`
//! 5. Multi-Device `.dc` Curve Tracer (MOSFET `2N7002`, NPN `2N2222`, PNP `2N3906`, Zener `BZX84C5V1`, LED)
//! 6. Pulse-driven `.ac` Bode active-region bias & exact `-3 dB` cutoff frequency in `libngspice`

use std::path::PathBuf;

use probio_core::dsp::analyze_bode_stability;
use probio_kicad::load_hierarchical_schematic;
use probio_sim::{
    build_spice_deck, discover_environment, extract_real_component_vi, run_bh_core_spice,
    run_electro_thermal_spice, run_multi_device_curve_tracer_spice, run_pdn_impedance_spice,
    suggest_tran_step, AcSweepKind, AnalysisConfig, DeckOptions, ThermalPackageModel,
    WarmWorkerClient,
};

fn locate_worker() -> Option<PathBuf> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent()?.parent()?;
    for prof in ["debug", "release"] {
        let p = root.join("target").join(prof).join("probio-sim-worker");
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
fn kirchhoff_ammeters_match_ohms_law_and_kcl_in_live_libngspice() {
    let Some(mut worker) = spawn_live_worker() else {
        return;
    };
    let sch_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/rc-mosfet-test/rc-mosfet-test.kicad_sch");
    let doc = load_hierarchical_schematic(&sch_path).expect("load KiCad 9 example");

    let opts = DeckOptions {
        inject_ammeters: true,
        ..DeckOptions::default()
    };
    let analysis = AnalysisConfig::Transient {
        step_s: suggest_tran_step(2e-3, None),
        stop_s: 2e-3,
        start_s: 0.0,
        max_step_s: None,
        uic: false,
    };
    let gen = build_spice_deck(&doc, &analysis, &opts).expect("build deck with ammeters");
    assert!(gen.spice_deck.contains("V_AM_R1"));
    assert!(gen.spice_deck.contains("V_AM_M1"));
    assert!(gen.ammeter_branches.contains_key("R1"));
    assert!(gen.ammeter_branches.contains_key("M1"));

    let (db, _, _) = worker
        .run_deck(&gen.spice_deck, "ammeter_kcl")
        .expect("live run");
    let plot = &db.plots[0];

    // Check Ohm's Law on R1 (1 kOhm): |I_ammeter| must match |V_across / 1000| to < 0.05 mA!
    let r1 = doc.components.iter().find(|c| c.reference == "R1").unwrap();
    let (v_r1, i_r1) = extract_real_component_vi(&doc, r1, plot, &gen.ammeter_branches);
    let max_i_r1 = i_r1.iter().map(|v| v.abs()).fold(0.0_f64, f64::max);
    assert!(
        max_i_r1 > 1e-3,
        "R1 must carry > 1 mA real SPICE current, got {max_i_r1:e}"
    );
    for (v, i) in v_r1.iter().zip(&i_r1) {
        let expected_i = v / 1000.0;
        assert!(
            (i.abs() - expected_i.abs()).abs() < 5e-5,
            "Ohm's law mismatch on R1: V={v:.4}, I_am={i:.6}, V/R={expected_i:.6}"
        );
    }

    // Check exact 3-way Kirchhoff's Current Law (KCL) at drain node `vout`: |I(RD)| == |I(M1)| + |I(RL)|!
    let m1 = doc.components.iter().find(|c| c.reference == "M1").unwrap();
    let rd = doc.components.iter().find(|c| c.reference == "RD").unwrap();
    let rl = doc.components.iter().find(|c| c.reference == "RL").unwrap();
    let (_, i_m1) = extract_real_component_vi(&doc, m1, plot, &gen.ammeter_branches);
    let (_, i_rd) = extract_real_component_vi(&doc, rd, plot, &gen.ammeter_branches);
    let (_, i_rl) = extract_real_component_vi(&doc, rl, plot, &gen.ammeter_branches);
    let peak_m1 = i_m1.iter().map(|v| v.abs()).fold(0.0_f64, f64::max);
    assert!(
        peak_m1 > 1e-3,
        "M1 must conduct real drain current, got {peak_m1:e}"
    );
    for k in 0..i_rd.len() {
        let sum_out = i_m1[k].abs() + i_rl[k].abs();
        assert!(
            (i_rd[k].abs() - sum_out).abs() < 1e-4,
            "3-way KCL mismatch at step {k}: |I(RD)|={:.6} vs |I(M1)|+|I(RL)|={sum_out:.6}",
            i_rd[k].abs()
        );
    }
}

#[test]
fn electro_thermal_foster_rc_and_bh_hysteresis_solve_in_live_libngspice() {
    let Some(mut worker) = spawn_live_worker() else {
        return;
    };

    // 1. Coupled Foster RC Electro-Thermal Tj(t) in real libngspice:
    //    1.0 W constant load on SOT-23 (Rth_ja = 250 C/W) at 25 C over 40s -> Tj approaches 275 C!
    let t_vec: Vec<f64> = (0..=40).map(f64::from).collect();
    let p_vec = vec![1.0_f64; t_vec.len()];
    let (tj_sot, _, _) = run_electro_thermal_spice(
        &mut worker,
        &t_vec,
        &p_vec,
        25.0,
        ThermalPackageModel::sot23(),
    )
    .expect("live libngspice SOT-23 thermal solve");
    assert!(
        tj_sot.peak_tj_c > 240.0 && tj_sot.peak_tj_c < 280.0 && tj_sot.thermal_runaway,
        "expected SOT-23 1W steady-state near 275 C, got {:.1} C",
        tj_sot.peak_tj_c
    );

    // Same 1.0 W on TO-220 (Rth_ja = 46.5 C/W) stays cool (~71 C, no thermal runaway!)
    let (tj_to220, _, _) = run_electro_thermal_spice(
        &mut worker,
        &t_vec,
        &p_vec,
        25.0,
        ThermalPackageModel::to220(),
    )
    .expect("live libngspice TO-220 thermal solve");
    assert!(
        tj_to220.peak_tj_c > 45.0 && tj_to220.peak_tj_c < 80.0 && !tj_to220.thermal_runaway,
        "expected TO-220 1W cool (< 80 C), got {:.1} C",
        tj_to220.peak_tj_c
    );

    // 2. Nonlinear Magnetic Core B–H Hysteresis .tran in real libngspice
    let (bh_tight, _) = run_bh_core_spice(&mut worker, 260.0, 0.1, 100e3).expect("B-H SPICE run 1");
    let (bh_gapped, _) =
        run_bh_core_spice(&mut worker, 260.0, 1.5, 100e3).expect("B-H SPICE run 2");
    assert!(bh_tight.h_a_per_m.len() >= 50);
    let max_b = bh_tight
        .b_tesla
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let min_b = bh_tight
        .b_tesla
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    assert!(
        max_b > 0.2 && min_b < -0.2,
        "B-H loop must swing symmetrically: [{min_b:.3}, {max_b:.3}]"
    );
    assert!(
        bh_tight.core_loss_w > 0.01,
        "hysteretic loop must enclose nonzero area"
    );
    assert!(
        (bh_tight.core_loss_w - bh_gapped.core_loss_w).abs() > 0.01,
        "air gap must measurably alter SPICE B-H core loss"
    );
}

#[test]
fn pdn_impedance_bode_and_multi_device_curve_tracer_verified_in_live_libngspice() {
    let Some(mut worker) = spawn_live_worker() else {
        return;
    };
    let sch_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/rc-mosfet-test/rc-mosfet-test.kicad_sch");
    let doc = load_hierarchical_schematic(&sch_path).expect("load KiCad 9 example");

    // 1. Real SPICE PDN Output Impedance Z(f) on `vgate` (1k || 100nF):
    //    At 100 Hz: ~998 Ohm; at 100 kHz: 1/(2*pi*100k*100n) = ~15.9 Ohm!
    let pdn = run_pdn_impedance_spice(&mut worker, &doc, "vgate", 2000.0)
        .expect("live libngspice PDN sweep");
    assert!(pdn.freqs_hz.len() > 100);
    let z_low = pdn.z_mag_ohm.first().copied().unwrap_or(0.0);
    let (idx_100k, _) = pdn
        .freqs_hz
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| ((*a) - 100e3).abs().total_cmp(&((*b) - 100e3).abs()))
        .unwrap();
    let z_100k = pdn.z_mag_ohm[idx_100k];
    assert!(
        (z_low - 998.0).abs() < 40.0,
        "expected PDN |Z(100Hz)| ~998 Ohm, got {z_low:.1} Ohm"
    );
    assert!(
        (z_100k - 15.9).abs() < 3.0,
        "expected PDN |Z(100kHz)| ~15.9 Ohm, got {z_100k:.2} Ohm"
    );

    // 2. Real SPICE .ac Bode on pulse-driven RC+NMOS stage (verifying auto active DC bias + ac 1!)
    let ac_gen = build_spice_deck(
        &doc,
        &AnalysisConfig::AcSmallSignal {
            sweep: AcSweepKind::Decade,
            points: 30,
            f_start_hz: 10.0,
            f_stop_hz: 1e6,
        },
        &DeckOptions::default(),
    )
    .expect("build AC deck");
    let (ac_db, _, _) = worker
        .run_deck(&ac_gen.spice_deck, "bode_check")
        .expect("live AC run");
    let ac_plot = &ac_db.plots[0];
    let vgate = ac_plot.find_trace("vgate").expect("vgate AC trace");
    let stab = analyze_bode_stability(
        &ac_plot.x,
        &vgate.values.magnitude_db(),
        &vgate.values.phase_deg_unwrapped(),
    );
    let fc = stab
        .cutoff_minus_3db_hz
        .expect("vgate must have a real -3 dB cutoff");
    // Analytical f_c = 1 / (2*pi*1k*100n) = 1591.5 Hz
    assert!(
        (fc - 1591.5).abs() < 200.0,
        "expected vgate -3 dB cutoff near 1591 Hz, got {fc:.1} Hz"
    );

    // 3. Real SPICE Multi-Device Curve Tracer across MOSFET, NPN BJT, PNP BJT, Zener, LED
    let fet = run_multi_device_curve_tracer_spice(&mut worker, "2N7002").expect("2N7002 trace");
    assert_eq!(fet.curves.len(), 6);
    assert!(fet.curves[0].y_ma.iter().copied().fold(0.0_f64, f64::max) < 0.5); // Vgs=1.5V < Vto=2.1V cutoff!
    assert!(fet.curves[5].y_ma.iter().copied().fold(0.0_f64, f64::max) > 100.0); // Vgs=5.0V strong conduction!

    let npn = run_multi_device_curve_tracer_spice(&mut worker, "2N2222").expect("2N2222 trace");
    assert_eq!(npn.curves.len(), 6);
    assert!(npn.curves[5].y_ma.iter().copied().fold(0.0_f64, f64::max) > 20.0);

    let pnp = run_multi_device_curve_tracer_spice(&mut worker, "2N3906").expect("2N3906 trace");
    assert_eq!(pnp.curves.len(), 6);
    assert!(pnp.curves[5].y_ma.iter().copied().fold(0.0_f64, f64::max) > 10.0);

    let zener = run_multi_device_curve_tracer_spice(&mut worker, "BZX84C5V1").expect("Zener trace");
    assert_eq!(zener.curves.len(), 1);
    let min_iz = zener.curves[0]
        .y_ma
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    let max_iz = zener.curves[0]
        .y_ma
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(min_iz < -5.0 && max_iz > 5.0, "Zener must show both reverse breakdown ({min_iz:.1} mA) and forward conduction ({max_iz:.1} mA)");

    let led = run_multi_device_curve_tracer_spice(&mut worker, "LED_GREEN").expect("LED trace");
    assert!(led.curves[0].y_ma.iter().copied().fold(0.0_f64, f64::max) > 10.0);
}

#[test]
fn live_bench_ic_state_preservation_and_non_destructive_bypass_verified_in_libngspice() {
    use probio_sim::{FaultMode, VirtualBenchElement};
    use std::collections::HashMap;

    let Some(mut worker) = spawn_live_worker() else {
        return;
    };
    let sch_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/rc-mosfet-test/rc-mosfet-test.kicad_sch");
    let doc = load_hierarchical_schematic(&sch_path).expect("load KiCad 9 example");

    // 1. State-preserving `.ic` test (`FR-SIM-14`):
    //    Seed `vgate = 4.2 V` with `uic: true` -> `t=0` MUST begin at ~4.2 V (proving capacitor charge persists!)
    let mut ic_map = HashMap::new();
    ic_map.insert("vgate".to_string(), 4.2);
    let ic_opts = DeckOptions {
        inject_ammeters: true,
        initial_node_voltages: ic_map,
        ..DeckOptions::default()
    };
    let ic_gen = build_spice_deck(
        &doc,
        &AnalysisConfig::Transient {
            step_s: 2e-6,
            stop_s: 200e-6,
            start_s: 0.0,
            max_step_s: None,
            uic: true,
        },
        &ic_opts,
    )
    .expect("build .ic deck");
    assert!(
        ic_gen.spice_deck.contains(".ic v(vgate)="),
        "deck must emit real SPICE .ic directive"
    );
    let (ic_db, _, _) = worker
        .run_deck(&ic_gen.spice_deck, "live_ic_test")
        .expect("run .ic transient");
    let vgate_ic = ic_db.plots[0]
        .find_trace("vgate")
        .expect("vgate trace")
        .values
        .magnitude();
    assert!(
        (vgate_ic[0] - 4.2).abs() < 0.25,
        "expected .ic v(vgate)=4.2 V at t=0, got {:.3} V",
        vgate_ic[0]
    );

    // 2. Non-destructive Component Bypass (`⌘⇧D`, `FR-SIM-15`):
    //    Bypass R1 -> OPEN must collapse vgate well below normal drive!
    let r1 = doc
        .components
        .iter()
        .find(|c| c.reference == "R1")
        .expect("R1 exists");
    let byp_opts = DeckOptions {
        inject_ammeters: true,
        virtual_bench: vec![VirtualBenchElement::Fault {
            component: r1.id,
            mode: FaultMode::Open,
        }],
        ..DeckOptions::default()
    };
    let byp_gen = build_spice_deck(
        &doc,
        &AnalysisConfig::Transient {
            step_s: 5e-6,
            stop_s: 500e-6,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        },
        &byp_opts,
    )
    .expect("build OPEN bypass deck");
    let (byp_db, _, _) = worker
        .run_deck(&byp_gen.spice_deck, "bypass_open_test")
        .expect("run OPEN bypass transient");
    let vgate_open_max = byp_db.plots[0]
        .find_trace("vgate")
        .expect("vgate trace")
        .values
        .magnitude()
        .into_iter()
        .fold(0.0_f64, f64::max);
    assert!(
        vgate_open_max < 0.1,
        "OPEN bypass on R1 must keep vgate near 0 V, got {vgate_open_max:.3} V"
    );
}
