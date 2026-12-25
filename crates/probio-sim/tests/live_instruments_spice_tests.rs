//! Exhaustive live `libngspice` validation proving ZERO dummy proxies across ALL instruments:
//! 1. Kirchhoff ammeter branch currents (`V_AM_<REF>#branch`) verified against Ohm's Law & KCL
//! 2. Coupled Foster RC Electro-Thermal `Tj(t)` solved natively inside `libngspice`
//! 3. Nonlinear Hysteretic Magnetic Core `B–H` `.tran` loop solved natively inside `libngspice`
//! 4. PDN Target Impedance `|Z(f)|` (`100 Hz – 100 MHz` 1 A AC) verified against analytical `R || 1/jωC`
//! 5. Multi-Device `.dc` Curve Tracer (MOSFET `2N7002`, NPN `2N2222`, PNP `2N3906`, Zener `BZX84C5V1`, LED)
//! 6. Pulse-driven `.ac` Bode active-region bias & exact `-3 dB` cutoff frequency in `libngspice`

use std::collections::HashMap;
use std::path::PathBuf;

use probio_core::dsp::analyze_bode_stability;
use probio_kicad::load_hierarchical_schematic;
use probio_mcu::McuWatch;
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
    for (v, i) in v_r1.iter().zip(i_r1.iter()) {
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

    // Without power it stays at the temperature of the air, from the first moment on.
    let (idle, _, _) = run_electro_thermal_spice(
        &mut worker,
        &t_vec,
        &vec![0.0; t_vec.len()],
        25.0,
        ThermalPackageModel::sot23(),
    )
    .expect("live libngspice idle thermal solve");
    assert!((idle.peak_tj_c - 25.0).abs() < 0.1, "{:.1}", idle.peak_tj_c);
    let settled = ThermalPackageModel::sot23().settled_c(&t_vec, &p_vec, 25.0);
    assert!((settled - 275.0).abs() < 0.5, "{settled:.1}");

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

#[test]
fn tier1_xspice_codemodels_poly2_and_analog_power_ics_verified_in_libngspice() {
    use probio_kicad::find_curated_model;

    let Some(mut worker) = spawn_live_worker() else {
        return;
    };

    // 1. Verify KiCad's bundled `spice2poly.cm` executes a real vendor-style POLY(2) behavioral IC!
    let poly_deck = "\
* Tier 1 POLY(2) XSPICE spice2poly.cm verification
Va a 0 dc 2.0
Vb b 0 dc 3.0
Eprod out 0 poly(2) a 0 b 0 0 0 0 0 1
Rload out 0 1k
.op
.end
";
    let (db_poly, log_poly, _) = worker
        .run_deck(poly_deck, "tier1_poly2")
        .expect("POLY(2) must run via preloaded spice2poly.cm");
    let v_prod = db_poly.plots[0]
        .find_trace("out")
        .expect("out trace")
        .values
        .magnitude()[0];
    assert!(
        (v_prod - 6.0).abs() < 0.05,
        "POLY(2) multiplier 2V*3V must equal 6.0 V, got {v_prod:.3} V\nLog:\n{log_poly}"
    );

    // 2. Verify LM317 adjustable regulator regulates to ~5.0 V (Vref=1.25V * (1 + 720/240) = 5.0V)
    let lm317 = find_curated_model("LM317").expect("LM317 curated model");
    let lm317_deck = format!(
        "\
* LM317 5V test
Vin vin 0 dc 12
X1 vin adj vout LM317
R1 vout adj 240
R2 adj 0 720
Rload vout 0 100
{}
.op
.end
",
        lm317.spice_card
    );
    let (db_317, _, _) = worker.run_deck(&lm317_deck, "tier1_lm317").expect("LM317");
    let v_317 = db_317.plots[0]
        .find_trace("vout")
        .expect("vout")
        .values
        .magnitude()[0];
    assert!(
        (v_317 - 5.0).abs() < 0.15,
        "LM317 with 240/720 divider must regulate near 5.0 V, got {v_317:.3} V"
    );

    // 3. Verify TL431 shunt reference clamps to ~2.495 V when REF tied to CATHODE
    let tl431 = find_curated_model("TL431").expect("TL431 curated model");
    let tl431_deck = format!(
        "\
* TL431 2.495V shunt test
Vsup sup 0 dc 10
Rbias sup k 1k
X1 k 0 k TL431
{}
.op
.end
",
        tl431.spice_card
    );
    let (db_431, _, _) = worker.run_deck(&tl431_deck, "tier1_tl431").expect("TL431");
    let v_431 = db_431.plots[0]
        .find_trace("k")
        .expect("k")
        .values
        .magnitude()[0];
    assert!(
        (v_431 - 2.495).abs() < 0.08,
        "TL431 must regulate cathode to ~2.495 V, got {v_431:.3} V"
    );

    // 4. Verify NE555 astable oscillator actually oscillates in transient SPICE!
    let ne555 = find_curated_model("NE555").expect("NE555 curated model");
    let ne555_deck = format!(
        "\
* NE555 astable test (~1.44 / ((1k + 2*4.7k)*100n) = ~1.38 kHz)
Vcc vcc 0 dc 9
Ra vcc disch 1k
Rb disch cap 4.7k
Ctiming cap 0 100n ic=1
Cctrl ctrl 0 10n
X555 0 cap out vcc ctrl cap disch vcc NE555
Rload out 0 1k
{}
.tran 5u 3m uic
.end
",
        ne555.spice_card
    );
    let (db_555, _, _) = worker.run_deck(&ne555_deck, "tier1_ne555").expect("NE555");
    let out_555 = db_555.plots[0]
        .find_trace("out")
        .expect("out")
        .values
        .magnitude();
    let v_min = out_555.iter().copied().fold(f64::INFINITY, f64::min);
    let v_max = out_555.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert!(
        v_max - v_min > 5.0,
        "NE555 astable must oscillate > 5 Vpp, got min={v_min:.2} V max={v_max:.2} V"
    );
}

#[test]
fn tier2_xspice_digital_logic_74hc_gates_and_dff_verified_in_libngspice() {
    use probio_kicad::find_curated_model;

    let Some(mut worker) = spawn_live_worker() else {
        return;
    };

    // 1. Verify KiCad family alias resolution (`74LS00` / `CD4011` -> `74HC00`, `CD4013` -> `74HC74`)
    let nand = find_curated_model("74LS00").expect("74LS00 alias resolves to 74HC00");
    let inv = find_curated_model("74HC04").expect("74HC04");
    let xor = find_curated_model("74HC86").expect("74HC86");
    let dff = find_curated_model("CD4013").expect("CD4013 alias resolves to 74HC74");

    // 2. Real mixed-signal XSPICE `digital.cm` circuit:
    //    - Va = 0->5V step at 100u, Vb = 5V DC -> NAND(A,B) drops 5V->0V; XOR(A,B) drops 5V->0V
    //    - 74HC74 wired as divide-by-2 toggle flip-flop (`D = QN`, clocked by 10 kHz `Vclk`) -> `Q` toggles at 5 kHz!
    let deck = format!(
        "\
* Tier 2 XSPICE digital.cm Mixed-Signal Verification
Va a 0 PULSE(0 5 100u 5n 5n 400u 1m)
Vb b 0 dc 5
Vclk clk 0 PULSE(0 5 20u 5n 5n 50u 100u)
Vhi vhi 0 dc 5
X1 a b y_nand 74HC00
X2 y_nand y_and 74HC04
X3 a b y_xor 74HC86
Xff qn clk vhi vhi q qn 74HC74
Rload1 y_nand 0 10k
Rload2 y_and 0 10k
Rload3 y_xor 0 10k
Rloadq q 0 10k
{}
{}
{}
{}
.tran 1u 300u uic
.end
",
        nand.spice_card, inv.spice_card, xor.spice_card, dff.spice_card
    );
    let (db, log, _) = worker
        .run_deck(&deck, "tier2_digital")
        .expect("XSPICE digital.cm deck must solve");
    let pl = &db.plots[0];
    let x = &pl.x;
    let at_t = |name: &str, t_target: f64| -> f64 {
        let idx = x.partition_point(|&t| t < t_target).min(x.len() - 1);
        pl.find_trace(name)
            .expect(name)
            .values
            .magnitude()
            .get(idx)
            .copied()
            .unwrap_or(f64::NAN)
    };

    // Before t=100u: A=0, B=1 -> NAND=HIGH (~4.95V), AND=LOW (~0.05V), XOR=HIGH (~4.95V)
    assert!(
        at_t("y_nand", 50e-6) > 4.5,
        "NAND(0,1) must be HIGH; log:\n{log}"
    );
    assert!(at_t("y_and", 50e-6) < 0.5, "AND(0,1) must be LOW");
    assert!(at_t("y_xor", 50e-6) > 4.5, "XOR(0,1) must be HIGH");

    // After t=100u: A=1, B=1 -> NAND=LOW (~0.05V), AND=HIGH (~4.95V), XOR=LOW (~0.05V)
    assert!(at_t("y_nand", 200e-6) < 0.5, "NAND(1,1) must be LOW");
    assert!(at_t("y_and", 200e-6) > 4.5, "AND(1,1) must be HIGH");
    assert!(at_t("y_xor", 200e-6) < 0.5, "XOR(1,1) must be LOW");

    // 74HC74 divide-by-2 toggle: clk rises at 20u (Q: 0->1), 120u (Q: 1->0), 220u (Q: 0->1)!
    let q_50 = at_t("q", 50e-6);
    let q_150 = at_t("q", 150e-6);
    let q_250 = at_t("q", 250e-6);
    assert!(
        q_50 > 4.5 && q_150 < 0.5 && q_250 > 4.5,
        "74HC74 toggle flip-flop must divide clock by 2 (q@50u={q_50:.2}V, q@150u={q_150:.2}V, q@250u={q_250:.2}V)"
    );
}

#[test]
fn tier3_real_avr_atmega328p_adc_pwm_uart_cosim_verified_in_live_libngspice() {
    use probio_kicad::parse_kicad_sch_str;

    let Some(mut worker) = spawn_live_worker() else {
        return;
    };

    // Real KiCad 9 schematic containing an ATmega328P MCU powered by 5V VCC, with an analog
    // resistive voltage divider (R1=2.5k, R2=7.5k -> 3.75V) into PC0/ADC0, hardware Fast PWM
    // out on PD6/OC0A through an RC low-pass filter (R3=10k, C1=100n), and status LED pin PB5!
    let kicad_sch = r##"(kicad_sch
  (version 20231120)
  (generator "eeschema")
  (lib_symbols
    (symbol "MCU_Microchip_ATmega:ATmega328P-P"
      (property "Reference" "U" (at 0 10 0))
      (property "Value" "ATmega328P" (at 0 -10 0))
      (symbol "ATmega328P-P_1_1"
        (pin power_in line (at -10.16 5.08 0) (length 2.54) (name "VCC" (effects (font (size 1.27 1.27)))) (number "7" (effects (font (size 1.27 1.27)))))
        (pin power_in line (at -10.16 -5.08 0) (length 2.54) (name "GND" (effects (font (size 1.27 1.27)))) (number "8" (effects (font (size 1.27 1.27)))))
        (pin bidirectional line (at -10.16 0 0) (length 2.54) (name "PC0/ADC0" (effects (font (size 1.27 1.27)))) (number "23" (effects (font (size 1.27 1.27)))))
        (pin bidirectional line (at 10.16 2.54 180) (length 2.54) (name "PD6/OC0A" (effects (font (size 1.27 1.27)))) (number "12" (effects (font (size 1.27 1.27)))))
        (pin bidirectional line (at 10.16 -2.54 180) (length 2.54) (name "PB5/SCK" (effects (font (size 1.27 1.27)))) (number "19" (effects (font (size 1.27 1.27)))))
      )
    )
    (symbol "Device:R"
      (property "Reference" "R" (at 0 0 0))
      (property "Value" "R" (at 0 0 0))
      (symbol "R_1_1"
        (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
        (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))
      )
    )
    (symbol "Device:C"
      (property "Reference" "C" (at 0 0 0))
      (property "Value" "C" (at 0 0 0))
      (symbol "C_1_1"
        (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
        (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))
      )
    )
    (symbol "Simulation_SPICE:VDC"
      (property "Reference" "V" (at 0 0 0))
      (property "Value" "5" (at 0 0 0))
      (symbol "VDC_1_1"
        (pin passive line (at 0 5.08 270) (length 1.27) (name "+") (number "1"))
        (pin passive line (at 0 -5.08 90) (length 1.27) (name "-") (number "2"))
      )
    )
    (symbol "power:GND"
      (power)
      (property "Reference" "#PWR" (at 0 0 0))
      (property "Value" "GND" (at 0 0 0))
      (symbol "GND_0_1"
        (pin power_in line (at 0 0 90) (length 0) (name "GND") (number "1"))
      )
    )
  )
  (symbol (lib_id "Simulation_SPICE:VDC") (at 20.32 50.8 0) (unit 1) (uuid "a1")
    (property "Reference" "V1" (at 0 0 0))
    (property "Value" "5" (at 0 0 0))
  )
  (symbol (lib_id "Device:R") (at 40.64 45.72 0) (unit 1) (uuid "a2")
    (property "Reference" "R1" (at 0 0 0))
    (property "Value" "2.5k" (at 0 0 0))
  )
  (symbol (lib_id "Device:R") (at 40.64 55.88 0) (unit 1) (uuid "a3")
    (property "Reference" "R2" (at 0 0 0))
    (property "Value" "7.5k" (at 0 0 0))
  )
  (symbol (lib_id "MCU_Microchip_ATmega:ATmega328P-P") (at 66.04 50.8 0) (unit 1) (uuid "a4")
    (property "Reference" "U1" (at 0 0 0))
    (property "Value" "ATmega328P" (at 0 0 0)) (property "Sim.Firmware" "probio:example" (at 0 0 0))
  )
  (symbol (lib_id "Device:R") (at 86.36 48.26 90) (unit 1) (uuid "a5")
    (property "Reference" "R3" (at 0 0 0))
    (property "Value" "10k" (at 0 0 0))
  )
  (symbol (lib_id "Device:C") (at 93.98 52.07 0) (unit 1) (uuid "a6")
    (property "Reference" "C1" (at 0 0 0))
    (property "Value" "10n" (at 0 0 0))
  )
  (symbol (lib_id "Device:R") (at 86.36 58.42 0) (unit 1) (uuid "a7")
    (property "Reference" "R4" (at 0 0 0))
    (property "Value" "1k" (at 0 0 0))
  )
  (symbol (lib_id "power:GND") (at 20.32 55.88 0) (unit 1) (uuid "g1") (property "Reference" "#PWR01" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (symbol (lib_id "power:GND") (at 40.64 59.69 0) (unit 1) (uuid "g2") (property "Reference" "#PWR02" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (symbol (lib_id "power:GND") (at 55.88 55.88 0) (unit 1) (uuid "g3") (property "Reference" "#PWR03" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (symbol (lib_id "power:GND") (at 93.98 55.88 0) (unit 1) (uuid "g4") (property "Reference" "#PWR04" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (symbol (lib_id "power:GND") (at 86.36 62.23 0) (unit 1) (uuid "g5") (property "Reference" "#PWR05" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (wire (pts (xy 20.32 45.72) (xy 40.64 45.72)))
  (wire (pts (xy 40.64 45.72) (xy 40.64 41.91)))
  (wire (pts (xy 40.64 41.91) (xy 55.88 41.91)))
  (wire (pts (xy 55.88 41.91) (xy 55.88 45.72)))
  (wire (pts (xy 40.64 49.53) (xy 40.64 52.07)))
  (wire (pts (xy 40.64 50.8) (xy 55.88 50.8)))
  (wire (pts (xy 76.2 48.26) (xy 82.55 48.26)))
  (wire (pts (xy 90.17 48.26) (xy 93.98 48.26)))
  (wire (pts (xy 76.2 53.34) (xy 86.36 53.34)))
  (wire (pts (xy 86.36 53.34) (xy 86.36 54.61)))
  (label "vcc" (at 30.48 45.72 0))
  (label "vadc" (at 48.26 50.8 0))
  (label "vpwm" (at 78.74 48.26 0))
  (label "vfilt" (at 93.98 48.26 0))
  (label "vled" (at 81.28 53.34 0))
)"##;

    let doc = parse_kicad_sch_str(kicad_sch, std::path::Path::new("avr_test.kicad_sch"))
        .expect("parse AVR KiCad schematic");
    let gen = build_spice_deck(
        &doc,
        &AnalysisConfig::Transient {
            step_s: 2e-6,
            stop_s: 450e-6,
            start_s: 0.0,
            max_step_s: Some(2.5e-6),
            uic: false,
        },
        &DeckOptions {
            inject_ammeters: true,
            mcu_watch: HashMap::from([(
                doc.components
                    .iter()
                    .find(|c| c.reference == "U1")
                    .unwrap()
                    .id,
                McuWatch {
                    net: "vled".into(),
                    level_v: 2.5,
                    rising: true,
                },
            )]),
            ..DeckOptions::default()
        },
    )
    .expect("build AVR SPICE deck");

    assert_eq!(gen.chips.mcus.len(), 1, "must emit 1 ATmega328P McuRunSpec");
    let watch = gen.chips.mcus[0].watch.as_ref().expect("the watched net");
    assert_eq!(Some(&watch.net), gen.net_map.get("vled"));
    let (db, log, _, telemetry) = worker
        .run_deck_with_chips(&gen.spice_deck, &gen.chips, "tier3_avr")
        .expect("AVR + libngspice sync co-sim must solve");

    assert_eq!(telemetry.mcus.len(), 1, "must return telemetry for U1");
    let t = &telemetry.mcus[0];
    assert_eq!(
        t.uart_tx, "OK\n",
        "real AVR USART0 TX must capture OK\\n; telemetry={t:?}\nlog:\n{log}"
    );
    let pl = &db.plots[0];
    let vadc_last = pl
        .find_trace("vadc")
        .map(|tr| *tr.values.magnitude().last().unwrap_or(&-1.0));
    assert!(
        (i32::from(t.adc_last) - 767).abs() <= 15,
        "AVR 10-bit ADC must read real SPICE divider voltage 3.75V (~767/1023), got {} (vadc_last={vadc_last:?}, telemetry={t:?})\ndeck:\n{}",
        t.adc_last,
        gen.spice_deck
    );
    let vled = pl
        .find_trace("vled")
        .expect("vled trace")
        .values
        .magnitude();
    let vpwm = pl
        .find_trace("vpwm")
        .expect("vpwm trace")
        .values
        .magnitude();
    let vled_last = *vled.last().unwrap_or(&0.0);
    assert!(
        vled_last > 4.2,
        "AVR PB5 must drive real SPICE node vled HIGH (~4.85V) since V(PC0)=3.75V > 2.5V, got {vled_last:.2} V"
    );
    // The LED turning on is caught where it happens, with the pin that did it.
    let times = &pl.x;
    let k = (1..vled.len())
        .find(|&k| vled[k - 1] < 2.5 && vled[k] >= 2.5)
        .unwrap();
    assert!(t.moment_count >= 1 && t.moments.len() == t.moment_count.min(50));
    let caught = &t.moments[0];
    assert!(
        caught.t_s > times[k - 1] && caught.t_s <= times[k],
        "{caught:?} is not between {} and {}",
        times[k - 1],
        times[k]
    );
    assert_eq!(caught.pin_states["PB5"], "OUT·H");
    assert!(caught.pc > 0 && !caught.in_reset);
    let pwm_min = vpwm.iter().copied().fold(f64::INFINITY, f64::min);
    let pwm_max = vpwm.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert!(
        pwm_max - pwm_min > 4.0,
        "AVR Timer0 OC0A on PD6 must toggle real SPICE node vpwm (~0V..5V), got min={pwm_min:.2}V max={pwm_max:.2}V"
    );
}

#[test]
fn real_avr_physical_uart_analog_decode_pot_crystal_and_pin_stress_lint() {
    let Some(mut worker) = spawn_live_worker() else {
        return;
    };

    // Real-world ATmega328P KiCad schematic with:
    // - 3-pin `Device:R_Potentiometer` (RV1 = 10k, Sim.Wiper = 75%) feeding PC0/ADC0
    // - `Device:Crystal` (Y1 = 16MHz) auto-detected for MCU clock
    // - `PD1/TXD` driving `vtx` with real physical 8N1 UART frames ("OK\n")
    // - `PB5` shorted through a `10` ohm resistor to trigger >40 mA MCU Pin Stress ERROR!
    let kicad_sch = r##"(kicad_sch (version 20231120) (generator "eeschema")
  (lib_symbols
    (symbol "MCU_Microchip_ATmega:ATmega328P-P"
      (property "Reference" "U" (at 0 0 0))
      (property "Value" "ATmega328P" (at 0 0 0))
      (symbol "ATmega328P_1_1"
        (pin power_in line (at -10.16 5.08 0) (length 2.54) (name "VCC") (number "7"))
        (pin power_in line (at -10.16 -5.08 0) (length 2.54) (name "GND") (number "8"))
        (pin bidirectional line (at -10.16 0 0) (length 2.54) (name "PC0/ADC0") (number "23"))
        (pin bidirectional line (at 10.16 2.54 180) (length 2.54) (name "PD6/OC0A") (number "12"))
        (pin bidirectional line (at 10.16 0 180) (length 2.54) (name "PD1/TXD") (number "3"))
        (pin bidirectional line (at 10.16 -2.54 180) (length 2.54) (name "PB5/SCK") (number "19"))
      )
    )
    (symbol "Device:R_Potentiometer"
      (property "Reference" "RV" (at 0 0 0))
      (property "Value" "10k" (at 0 0 0))
      (symbol "POT_1_1"
        (pin passive line (at 0 3.81 270) (length 1.27) (name "1") (number "1"))
        (pin passive line (at 3.81 0 180) (length 1.27) (name "2") (number "2"))
        (pin passive line (at 0 -3.81 90) (length 1.27) (name "3") (number "3"))
      )
    )
    (symbol "Device:Crystal"
      (property "Reference" "Y" (at 0 0 0))
      (property "Value" "16MHz" (at 0 0 0))
      (symbol "Y_1_1"
        (pin passive line (at -2.54 0 0) (length 1.27) (name "1") (number "1"))
        (pin passive line (at 2.54 0 180) (length 1.27) (name "2") (number "2"))
      )
    )
    (symbol "Device:R"
      (property "Reference" "R" (at 0 0 0))
      (property "Value" "R" (at 0 0 0))
      (symbol "R_1_1"
        (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
        (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))
      )
    )
    (symbol "Simulation_SPICE:VDC"
      (property "Reference" "V" (at 0 0 0))
      (property "Value" "5" (at 0 0 0))
      (symbol "VDC_1_1"
        (pin passive line (at 0 5.08 270) (length 1.27) (name "+") (number "1"))
        (pin passive line (at 0 -5.08 90) (length 1.27) (name "-") (number "2"))
      )
    )
    (symbol "power:GND"
      (power)
      (property "Reference" "#PWR" (at 0 0 0))
      (property "Value" "GND" (at 0 0 0))
      (symbol "GND_0_1"
        (pin power_in line (at 0 0 90) (length 0) (name "GND") (number "1"))
      )
    )
  )
  (symbol (lib_id "Simulation_SPICE:VDC") (at 20.32 50.8 0) (unit 1) (uuid "u1") (property "Reference" "V1" (at 0 0 0)) (property "Value" "5" (at 0 0 0)))
  (symbol (lib_id "Device:R_Potentiometer") (at 40.64 50.8 0) (unit 1) (uuid "u2")
    (property "Reference" "RV1" (at 0 0 0))
    (property "Value" "10k" (at 0 0 0))
    (property "Sim.Wiper" "75%" (at 0 0 0))
  )
  (symbol (lib_id "Device:Crystal") (at 66.04 35.56 0) (unit 1) (uuid "u3") (property "Reference" "Y1" (at 0 0 0)) (property "Value" "16MHz" (at 0 0 0)))
  (symbol (lib_id "MCU_Microchip_ATmega:ATmega328P-P") (at 66.04 50.8 0) (unit 1) (uuid "u4")
    (property "Reference" "U1" (at 0 0 0))
    (property "Value" "ATmega328P" (at 0 0 0)) (property "Sim.Firmware" "probio:example" (at 0 0 0))
  )
  (symbol (lib_id "Device:R") (at 86.36 58.42 0) (unit 1) (uuid "u5") (property "Reference" "RSHORT" (at 0 0 0)) (property "Value" "10" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 86.36 45.72 0) (unit 1) (uuid "u6") (property "Reference" "RPWM" (at 0 0 0)) (property "Value" "10k" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 96.52 50.8 0) (unit 1) (uuid "u7") (property "Reference" "RTX" (at 0 0 0)) (property "Value" "100k" (at 0 0 0)))
  (symbol (lib_id "power:GND") (at 20.32 55.88 0) (unit 1) (uuid "g1") (property "Reference" "#PWR01" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (symbol (lib_id "power:GND") (at 40.64 54.61 0) (unit 1) (uuid "g2") (property "Reference" "#PWR02" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (symbol (lib_id "power:GND") (at 55.88 55.88 0) (unit 1) (uuid "g3") (property "Reference" "#PWR03" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (symbol (lib_id "power:GND") (at 86.36 62.23 0) (unit 1) (uuid "g4") (property "Reference" "#PWR04" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (symbol (lib_id "power:GND") (at 86.36 49.53 0) (unit 1) (uuid "g5") (property "Reference" "#PWR05" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (symbol (lib_id "power:GND") (at 96.52 54.61 0) (unit 1) (uuid "g6") (property "Reference" "#PWR06" (at 0 0 0)) (property "Value" "GND" (at 0 0 0)))
  (wire (pts (xy 20.32 45.72) (xy 40.64 45.72) (xy 55.88 45.72)))
  (wire (pts (xy 40.64 45.72) (xy 40.64 46.99)))
  (wire (pts (xy 44.45 50.8) (xy 55.88 50.8)))
  (wire (pts (xy 76.2 48.26) (xy 82.55 48.26) (xy 82.55 41.91) (xy 86.36 41.91)))
  (wire (pts (xy 76.2 50.8) (xy 91.44 50.8) (xy 91.44 46.99) (xy 96.52 46.99)))
  (wire (pts (xy 76.2 53.34) (xy 86.36 53.34) (xy 86.36 54.61)))
  (label "vcc" (at 30.48 45.72 0))
  (label "vadc" (at 48.26 50.8 0))
  (label "vpwm" (at 78.74 48.26 0))
  (label "vtx" (at 80.01 50.8 0))
  (label "vled" (at 81.28 53.34 0))
)"##;

    let doc = probio_kicad::parse_kicad_sch_str(
        kicad_sch,
        std::path::Path::new("avr_bench_full.kicad_sch"),
    )
    .expect("parse real-world AVR bench schematic");
    let gen = build_spice_deck(
        &doc,
        &AnalysisConfig::Transient {
            step_s: 1.5e-6,
            stop_s: 450e-6,
            start_s: 0.0,
            max_step_s: Some(1.5e-6),
            uic: false,
        },
        &DeckOptions::default(),
    )
    .expect("build deck with pot + crystal + AVR");

    assert_eq!(gen.chips.mcus.len(), 1);
    assert!((gen.chips.mcus[0].f_cpu_hz - 16_000_000.0).abs() < 1.0);
    let (db, _log, _, telemetry) = worker
        .run_deck_with_chips(&gen.spice_deck, &gen.chips, "avr_uart_decode")
        .expect("co-sim must converge");

    let plot = &db.plots[0];
    // 1. Decode real physical 8N1 UART frames straight off SPICE analog node `vtx`!
    let vtx = plot
        .find_trace("vtx")
        .expect("vtx trace")
        .values
        .magnitude();
    let uart_pkts = probio_core::dsp::decode_uart_analog(&plot.x, &vtx, Some(111_111.111), None);
    let decoded_labels: Vec<&str> = uart_pkts.iter().map(|p| p.label.as_str()).collect();
    assert!(
        decoded_labels.len() >= 3
            && decoded_labels[0] == "'O'"
            && decoded_labels[1] == "'K'"
            && decoded_labels[2] == "\\n",
        "Analog UART decoder must decode 'O', 'K', \\n straight off SPICE node vtx, got {decoded_labels:?}"
    );

    // 2. Decode real PWM duty (~75% from RV1 75% wiper!) straight off SPICE node `vpwm`!
    let vpwm = plot
        .find_trace("vpwm")
        .expect("vpwm trace")
        .values
        .magnitude();
    let pwm_pkts = probio_core::dsp::decode_pwm_analog(&plot.x, &vpwm, None);
    assert!(
        !pwm_pkts.is_empty(),
        "Analog PWM decoder must detect Timer0 OC0A pulses on vpwm"
    );
    assert!(
        (i32::from(telemetry.mcus[0].adc_last) - 767).abs() <= 15,
        "Potentiometer RV1 75% wiper must produce ~767/1023 ADC code, got {}",
        telemetry.mcus[0].adc_last
    );

    // 3. MCU Pin Electrical Stress Linter must catch PB5 driving 10 Ω (~125 mA > 40 mA abs max)!
    let pin_lint = probio_sim::audit_mcu_pin_stress(plot, &gen.chips.mcus);
    assert!(
        pin_lint.iter().any(|f| f.severity == "ERROR"
            && f.headline.contains("PB5")
            && f.headline.contains("over-current")),
        "MCU Pin Stress Linter must catch PB5 >40 mA over-current on 10 Ohm load, got {pin_lint:?}"
    );
}

#[test]
fn virtual_bench_stimuli_funcgen_stepload_and_node_fault_live_spice() {
    use probio_sim::{audit_soa_stress, FunctionGenWaveform, NodeFaultMode, VirtualBenchElement};

    let Some(mut worker) = spawn_live_worker() else {
        return;
    };
    let sch_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/rc-mosfet-test/rc-mosfet-test.kicad_sch");
    let doc = load_hierarchical_schematic(&sch_path).expect("load KiCad 9 example");
    let analysis = AnalysisConfig::Transient {
        step_s: 5e-6,
        stop_s: 1e-3,
        start_s: 0.0,
        max_step_s: Some(5e-6),
        uic: false,
    };

    // 1. Virtual Function Generator (Sine/Square/Triangle/Chirp/Step/PRBS) overlaid onto `vout`
    for wf in [
        FunctionGenWaveform::Sine,
        FunctionGenWaveform::Square,
        FunctionGenWaveform::Triangle,
        FunctionGenWaveform::Chirp,
        FunctionGenWaveform::Step,
        FunctionGenWaveform::Prbs,
    ] {
        let mut opts = DeckOptions {
            inject_ammeters: true,
            ..DeckOptions::default()
        };
        opts.virtual_bench
            .push(VirtualBenchElement::VirtualFunctionGen {
                net_name: "vout".to_string(),
                waveform: wf,
                v_offset: 2.0,
                v_amp: 1.0,
                freq_hz: 5_000.0,
                f_stop_hz: Some(25_000.0),
                duty: Some(0.5),
                r_series_ohm: Some(1.0),
            });
        let gen = build_spice_deck(&doc, &analysis, &opts).expect("build VFG deck");
        let (db, _, _) = worker
            .run_deck(&gen.spice_deck, "vfg_test")
            .expect("VFG waveform must solve in libngspice");
        let vout = db.plots[0].trace_real("vout").expect("vout trace");
        assert!(vout.len() > 20, "VFG {wf:?} must produce transient points");
    }

    // 2. Dynamic Step Load on `vout` pulls real transient voltage droop!
    let mut opts_load = DeckOptions {
        inject_ammeters: true,
        ..DeckOptions::default()
    };
    opts_load
        .virtual_bench
        .push(VirtualBenchElement::DynamicStepLoad {
            net_name: "vout".to_string(),
            i_low_a: 0.0,
            i_high_a: 0.05, // 50 mA step load across RD
            t_delay_s: 200e-6,
            t_rise_s: 2e-6,
            t_width_s: 300e-6,
            t_period_s: 1e-3,
        });
    let gen_load = build_spice_deck(&doc, &analysis, &opts_load).expect("step load deck");
    let (db_load, _, _) = worker
        .run_deck(&gen_load.spice_deck, "step_load")
        .expect("step load must solve");
    let v_load = db_load.plots[0].trace_real("vout").expect("vout");
    let v_min = v_load.iter().copied().fold(f64::INFINITY, f64::min);
    assert!(
        v_min < 4.5,
        "50 mA Dynamic Step Load must measurably droop rail voltage (min={v_min:.3} V)"
    );

    // 3. Node Fault Switch (Short-to-GND) collapses `vout` near 0 V!
    let mut opts_short = DeckOptions {
        inject_ammeters: true,
        ..DeckOptions::default()
    };
    opts_short
        .virtual_bench
        .push(VirtualBenchElement::NodeFaultSwitch {
            net_name: "vout".to_string(),
            mode: NodeFaultMode::ShortToGnd,
        });
    let gen_short = build_spice_deck(&doc, &analysis, &opts_short).expect("short fault deck");
    let (db_short, _, _) = worker
        .run_deck(&gen_short.spice_deck, "node_short")
        .expect("node short fault must solve");
    let v_short = db_short.plots[0].trace_real("vout").expect("vout");
    let v_peak_short = v_short.iter().copied().fold(0.0_f64, |a, b| a.max(b.abs()));
    assert!(
        v_peak_short < 0.05,
        "ShortToGnd node fault switch must collapse vout near 0 V (got {v_peak_short:.4} V)"
    );

    // Verify SOA audit returns real power & peak stress info
    let r_load = doc
        .components
        .iter()
        .find(|c| c.reference == "RD")
        .expect("RD");
    let (v_r, i_r) =
        extract_real_component_vi(&doc, r_load, &db_load.plots[0], &gen_load.ammeter_branches);
    let soa = audit_soa_stress(r_load, &db_load.plots[0].x, &v_r, &i_r);
    assert!(soa.peak_p_w > 0.0);
}

#[test]
fn phase4_arm_cortex_m0_and_riscv_rv32imac_live_libngspice_cosim_and_pin_stress() {
    use probio_core::dsp::{decode_pwm_analog, decode_uart_analog};
    use probio_kicad::parse_kicad_sch_str;
    use probio_sim::audit_mcu_pin_stress;
    use std::path::Path;

    let Some(mut worker) = spawn_live_worker() else {
        return;
    };

    // Helper generating a minimal authentic KiCad 9 schematic for either STM32F0 (ARM Cortex-M0)
    // or RV32IMAC (RISC-V) with 3.3V supply, 75% divider (2.475V) -> ADC pin, PWM pin -> RC,
    // UART TX pin -> 100k load, LED pin -> R_led (180 ohm normal or 5 ohm short for stress test).
    let make_sch = |lib_id: &str,
                    val: &str,
                    p_adc: &str,
                    p_pwm: &str,
                    p_tx: &str,
                    p_led: &str,
                    r_led: &str| {
        format!(
            r##"(kicad_sch (version 20231120) (generator "eeschema")
  (lib_symbols
    (symbol "{lib_id}"
      (symbol "MCU_1_1"
        (pin power_in line (at -10.16 5.08 0) (length 2.54) (name "VDD") (number "1"))
        (pin power_in line (at -10.16 -5.08 0) (length 2.54) (name "GND") (number "2"))
        (pin bidirectional line (at -10.16 0 0) (length 2.54) (name "{p_adc}") (number "3"))
        (pin bidirectional line (at 10.16 5.08 180) (length 2.54) (name "{p_pwm}") (number "4"))
        (pin bidirectional line (at 10.16 0 180) (length 2.54) (name "{p_tx}") (number "5"))
        (pin bidirectional line (at 10.16 -5.08 180) (length 2.54) (name "{p_led}") (number "6"))))
    (symbol "Device:R"
      (symbol "R_1_1"
        (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
        (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))))
    (symbol "Simulation_SPICE:VDC"
      (symbol "VDC_1_1"
        (pin passive line (at 0 5.08 270) (length 2.54) (name "+") (number "1"))
        (pin passive line (at 0 -5.08 90) (length 2.54) (name "-") (number "2"))))
    (symbol "Simulation_SPICE:0"
      (power)
      (symbol "0_1_1"
        (pin power_in line (at 0 0 270) (length 0) (name "0") (number "1")))))
  (symbol (lib_id "Simulation_SPICE:VDC") (at 20.32 50.8 0) (uuid "v1")
    (property "Reference" "V1" (at 0 0 0)) (property "Value" "3.3" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 40.64 45.72 0) (uuid "r1")
    (property "Reference" "R1" (at 0 0 0)) (property "Value" "2.5k" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 40.64 55.88 0) (uuid "r2")
    (property "Reference" "R2" (at 0 0 0)) (property "Value" "7.5k" (at 0 0 0)))
  (symbol (lib_id "{lib_id}") (at 66.04 50.8 0) (uuid "u1")
    (property "Reference" "U1" (at 0 0 0)) (property "Value" "{val}" (at 0 0 0)) (property "Sim.Firmware" "probio:example" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 86.36 45.72 0) (uuid "r3")
    (property "Reference" "R3" (at 0 0 0)) (property "Value" "10k" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 86.36 55.88 0) (uuid "r4")
    (property "Reference" "R4" (at 0 0 0)) (property "Value" "100k" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 96.52 55.88 0) (uuid "r5")
    (property "Reference" "R5" (at 0 0 0)) (property "Value" "{r_led}" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 20.32 55.88 0) (uuid "g1") (property "Reference" "#GND1" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 40.64 59.69 0) (uuid "g2") (property "Reference" "#GND2" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 55.88 55.88 0) (uuid "g3") (property "Reference" "#GND3" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 86.36 49.53 0) (uuid "g4") (property "Reference" "#GND4" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 86.36 59.69 0) (uuid "g5") (property "Reference" "#GND5" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 96.52 59.69 0) (uuid "g6") (property "Reference" "#GND6" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (wire (pts (xy 20.32 45.72) (xy 20.32 41.91) (xy 40.64 41.91) (xy 55.88 41.91) (xy 55.88 45.72)))
  (wire (pts (xy 40.64 49.53) (xy 40.64 52.07)))
  (wire (pts (xy 40.64 50.8) (xy 55.88 50.8)))
  (wire (pts (xy 76.2 45.72) (xy 86.36 45.72) (xy 86.36 41.91)))
  (wire (pts (xy 76.2 50.8) (xy 86.36 50.8) (xy 86.36 52.07)))
  (wire (pts (xy 76.2 55.88) (xy 96.52 55.88) (xy 96.52 52.07)))
  (junction (at 40.64 50.8))
  (label "vdd" (at 30.48 41.91 0))
  (label "vadc" (at 48.26 50.8 0))
  (label "vpwm" (at 81.28 45.72 0))
  (label "vtx" (at 81.28 50.8 0))
  (label "vled" (at 88.9 55.88 0))
)"##
        )
    };

    let cases = [
        (
            "ARM Cortex-M0",
            "MCU_ST_STM32F0:STM32F030F4Px",
            "STM32F030F4",
            "PA1/ADC1_IN1",
            "PA6/TIM2_CH1",
            "PA9/USART1_TX",
            "PA5/LED",
            "ARM\n",
        ),
        (
            "RISC-V RV32IMAC",
            "MCU_RISCV:RV32IMAC-QFN32",
            "RV32IMAC",
            "GPIO1/ADC1",
            "GPIO6/PWM0",
            "GPIO9/UART_TX",
            "GPIO5/LED",
            "RV32\n",
        ),
    ];

    let analysis = AnalysisConfig::Transient {
        step_s: 1e-6,
        stop_s: 450e-6,
        start_s: 0.0,
        max_step_s: Some(1e-6),
        uic: false,
    };

    for (label, lib_id, val, p_adc, p_pwm, p_tx, p_led, expected_uart) in cases {
        // 1. Nominal mixed-signal co-simulation
        let sch = make_sch(lib_id, val, p_adc, p_pwm, p_tx, p_led, "180");
        let doc = parse_kicad_sch_str(&sch, Path::new(label)).expect("parse MCU sch");
        let gen = build_spice_deck(&doc, &analysis, &DeckOptions::default()).expect("build deck");
        assert_eq!(gen.chips.mcus.len(), 1, "{label} must emit 1 McuRunSpec");

        let (db, log, _ms, tel) = worker
            .run_deck_with_chips(&gen.spice_deck, &gen.chips, label)
            .expect("live libngspice MCU co-sim must succeed");
        assert_eq!(tel.mcus.len(), 1, "{label} telemetry missing; log:\n{log}");
        assert_eq!(
            tel.mcus[0].uart_tx, expected_uart,
            "{label} UART TX must match; got {:?}",
            tel.mcus[0].uart_tx
        );
        assert!(
            (i32::from(tel.mcus[0].adc_last) - 3071).abs() <= 40,
            "{label} 12-bit ADC must sample ~75% of 3.3V (~3071), got {}",
            tel.mcus[0].adc_last
        );

        let pl = &db.plots[0];
        let vpwm = pl.trace_real("vpwm").expect("vpwm trace");
        let vtx = pl.trace_real("vtx").expect("vtx trace");
        let vled = pl.trace_real("vled").expect("vled trace");

        // Verify real PWM edges (~75% duty cycle) on the analog SPICE wire!
        let pwm_pkts = decode_pwm_analog(&pl.x, &vpwm, Some(1.65));
        assert!(
            pwm_pkts.len() >= 5,
            "{label} must produce live SPICE PWM cycles (got {})",
            pwm_pkts.len()
        );
        let last_pwm = &pwm_pkts[pwm_pkts.len() - 1];
        assert!(
            last_pwm.label.contains("74.")
                || last_pwm.label.contains("75.")
                || last_pwm.label.contains("73.")
                || last_pwm.label.contains("76."),
            "{label} closed-loop PWM duty must track ~75% ADC input, got `{}`",
            last_pwm.label
        );

        // Verify physical 8N1 UART frames decoded straight from the SPICE analog wire `vtx`!
        let uart_pkts = decode_uart_analog(&pl.x, &vtx, Some(115_200.0), Some(1.65));
        assert!(
            uart_pkts.len() >= 3,
            "{label} must physically shift 8N1 UART frames onto SPICE wire (decoded {})",
            uart_pkts.len()
        );

        // Verify LED output pin drove HIGH (~2.8V across 180 ohm + 30 ohm pin impedance)
        let vled_tail = *vled.last().unwrap_or(&0.0);
        assert!(
            vled_tail > 2.2,
            "{label} LED pin must drive HIGH (>2.2V), got {vled_tail:.2} V"
        );

        // 2. Pin-stress audit: short LED pin through 5 ohm to GND -> >80 mA > 25 mA abs max!
        let short_sch = make_sch(lib_id, val, p_adc, p_pwm, p_tx, p_led, "5");
        let short_doc = parse_kicad_sch_str(&short_sch, Path::new("short")).expect("parse");
        let short_gen =
            build_spice_deck(&short_doc, &analysis, &DeckOptions::default()).expect("deck");
        let (short_db, _, _, _) = worker
            .run_deck_with_chips(&short_gen.spice_deck, &short_gen.chips, "short")
            .expect("short deck solves");
        let lint = audit_mcu_pin_stress(&short_db.plots[0], &short_gen.chips.mcus);
        assert!(
            lint.iter()
                .any(|f| f.severity == "ERROR" && f.headline.contains("over-current")),
            "{label} pin-stress linter must flag over-current on 5-ohm shorted GPIO (got {lint:?})"
        );
    }
}

#[test]
fn each_unit_of_a_resistor_pack_reports_its_own_current() {
    let Some(mut worker) = spawn_live_worker() else {
        return;
    };
    // One pack, RN1: unit 1 sits across 10 V, unit 2 across 5 V.
    let src = r##"(kicad_sch (version 20231120)
      (lib_symbols
        (symbol "power:GND" (symbol "GND_0_1" (pin power_in line (at 0 0 90) (length 0) (name "GND") (number "1"))))
        (symbol "Simulation_SPICE:VSOURCE" (symbol "VSOURCE_1_1"
          (pin passive line (at 0 3.81 270) (length 1.27) (name "+") (number "1"))
          (pin passive line (at 0 -3.81 90) (length 1.27) (name "-") (number "2"))))
        (symbol "Device:R_Pack02_Split"
          (symbol "R_Pack02_Split_1_1"
            (pin passive line (at 0 3.81 270) (length 1.27) (name "R1.1") (number "1"))
            (pin passive line (at 0 -3.81 90) (length 1.27) (name "R1.2") (number "4")))
          (symbol "R_Pack02_Split_2_1"
            (pin passive line (at 0 3.81 270) (length 1.27) (name "R2.1") (number "2"))
            (pin passive line (at 0 -3.81 90) (length 1.27) (name "R2.2") (number "3")))))
      (symbol (lib_id "Simulation_SPICE:VSOURCE") (at 20 20 0) (uuid "v1") (property "Reference" "V1") (property "Value" "10"))
      (symbol (lib_id "Simulation_SPICE:VSOURCE") (at 60 20 0) (uuid "v2") (property "Reference" "V2") (property "Value" "5"))
      (symbol (lib_id "Device:R_Pack02_Split") (at 40 20 0) (unit 1) (uuid "a") (property "Reference" "RN1") (property "Value" "1k"))
      (symbol (lib_id "Device:R_Pack02_Split") (at 80 20 0) (unit 2) (uuid "b") (property "Reference" "RN1") (property "Value" "1k"))
      (wire (pts (xy 20 16.19) (xy 40 16.19)))
      (wire (pts (xy 60 16.19) (xy 80 16.19)))
      (wire (pts (xy 20 23.81) (xy 80 23.81)))
      (symbol (lib_id "power:GND") (at 20 23.81 0) (uuid "g") (property "Reference" "#PWR01") (property "Value" "GND")))"##;
    let doc =
        probio_kicad::parse_kicad_sch_str(src, std::path::Path::new("pack.kicad_sch")).unwrap();
    let analysis = AnalysisConfig::Transient {
        step_s: 1e-5,
        stop_s: 1e-3,
        start_s: 0.0,
        max_step_s: None,
        uic: false,
    };
    let opts = DeckOptions {
        inject_ammeters: true,
        ..DeckOptions::default()
    };
    let gen = build_spice_deck(&doc, &analysis, &opts).unwrap();
    let (db, _, _) = worker.run_deck(&gen.spice_deck, "pack").unwrap();
    let current = |name: &str| {
        let comp = doc.components.iter().find(|c| c.reference == name).unwrap();
        let (_, i) = extract_real_component_vi(&doc, comp, &db.plots[0], &gen.ammeter_branches);
        i.last().unwrap().abs()
    };
    assert!(
        (current("RN1A") - 10e-3).abs() < 1e-6,
        "{}",
        current("RN1A")
    );
    assert!((current("RN1B") - 5e-3).abs() < 1e-6, "{}", current("RN1B"));
}
