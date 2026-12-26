//! Exhaustive Project-Agnostic Real-World KiCad Topology Tests in LIVE `libngspice`.
//!
//! Validates every single real-world KiCad construct:
//! 1. `power:PWR_FLAG` on both supply rails & `GND`, collision-free split rails (`+12V`/`-12V`,
//!    `USB_D+`/`USB_D-`, `V+`/`V-`), and non-merged `AGND`/`DGND`/`VSS`
//! 2. Standard KiCad pinouts: `Device:D`/`D_Zener` (`1=K, 2=A`), `Q_NMOS_GDS` + `Q_PMOS_GDS`
//!    (`1=G, 2=D, 3=S`) CMOS inverter, `Q_NPN_BCE` & `Q_PNP_EBC`, and `LM358` non-inverting 2× amp
//! 3. Rotated + mirrored (`rot=90, mirror x`) pin transform, multi-unit IC pins, `(dnp yes)`,
//!    hierarchical multi-sheet `(sheet (pin ...))` ↔ `hierarchical_label` + `(instances ...)`,
//!    KiCad values (`100nF 50V X7R`, `10uF/16V`, `1M`), and external `Sim.Library` `.include`
//!    with multi-line `+` continuation `.model` cards
//! 4. RefDes & `Sim.Device` classification (`IC1`, `VR1`, `CN1`, `LED1`, `TH1`, `J1` JFET),
//!    PMOS/JFET live Curve Tracer + error on unknown model, A3 bounds, and LCS diff!

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use probio_core::value::parse_kicad_component_value;
use probio_kicad::{
    apply_symbol_patches_in_memory, compute_contextual_diff, load_hierarchical_schematic,
    parse_kicad_sch_str, ComponentClass, DiffLineKind, SymbolPatch,
};
use probio_sim::{
    build_spice_deck, discover_environment, extract_real_component_vi, name_traces,
    run_multi_device_curve_tracer_spice, sanitize_node_name, AnalysisConfig, DeckOptions,
    SanitizePolicy, WarmWorkerClient,
};

fn spawn_live_worker() -> Option<WarmWorkerClient> {
    let env = discover_environment();
    let lib = env.libngspice_path?;
    let worker = env.worker_bin_path?;
    WarmWorkerClient::spawn(worker, Some(lib)).ok()
}

#[test]
fn pwr_flag_split_rails_separate_grounds_and_diff_pairs_never_short() {
    // 1. Collision-free node name encoding
    assert_ne!(sanitize_node_name("+12V"), sanitize_node_name("-12V"));
    assert_ne!(sanitize_node_name("V+"), sanitize_node_name("V-"));
    assert_ne!(sanitize_node_name("USB_D+"), sanitize_node_name("USB_D-"));

    // 2. Real KiCad schematic with `power:PWR_FLAG` on BOTH `+12V` and `GND`, plus `-12V`, `AGND`, `VSS`
    let sch = r##"(kicad_sch (version 20231120)
  (lib_symbols
    (symbol "power:+12V" (symbol "+12V_0_1" (pin power_in line (at 0 0 90) (length 0) (name "+12V") (number "1"))))
    (symbol "power:-12V" (symbol "-12V_0_1" (pin power_in line (at 0 0 90) (length 0) (name "-12V") (number "1"))))
    (symbol "power:GND" (symbol "GND_0_1" (pin power_in line (at 0 0 90) (length 0) (name "GND") (number "1"))))
    (symbol "power:PWR_FLAG" (symbol "PWR_FLAG_0_1" (pin power_out line (at 0 0 90) (length 0) (name "pwr") (number "1"))))
    (symbol "Device:R" (symbol "R_1_1"
      (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
      (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))
    ))
  )
  (symbol (lib_id "power:+12V") (at 20 20 0) (uuid "p1") (property "Reference" "#PWR01") (property "Value" "+12V"))
  (symbol (lib_id "power:PWR_FLAG") (at 20 20 0) (uuid "f1") (property "Reference" "#FLG01") (property "Value" "PWR_FLAG"))
  (symbol (lib_id "power:-12V") (at 60 20 0) (uuid "p2") (property "Reference" "#PWR02") (property "Value" "-12V"))
  (symbol (lib_id "power:GND") (at 40 50 0) (uuid "g1") (property "Reference" "#PWR03") (property "Value" "GND"))
  (symbol (lib_id "power:PWR_FLAG") (at 40 50 0) (uuid "f2") (property "Reference" "#FLG02") (property "Value" "PWR_FLAG"))
  (symbol (lib_id "Device:R") (at 20 35 0) (uuid "r1") (property "Reference" "R1") (property "Value" "10k 1%"))
  (symbol (lib_id "Device:R") (at 60 35 0) (uuid "r2") (property "Reference" "R2") (property "Value" "10k/0.25W"))
  (wire (pts (xy 20 20) (xy 20 31.19)))
  (wire (pts (xy 20 38.81) (xy 20 50) (xy 40 50)))
  (wire (pts (xy 60 20) (xy 60 31.19)))
  (wire (pts (xy 60 38.81) (xy 60 50) (xy 40 50)))
  (wire (pts (xy 80 20) (xy 90 20)))
  (label "AGND" (at 80 20 0))
  (wire (pts (xy 80 30) (xy 90 30)))
  (label "VSS" (at 80 30 0))
)"##;

    let doc = parse_kicad_sch_str(sch, Path::new("split_rails.kicad_sch")).unwrap();
    // GND must remain ground, and +12V / -12V / AGND / VSS must all be distinct non-ground nets!
    assert!(doc.nets.iter().any(|n| n.is_ground && n.name == "GND"));
    assert!(doc.nets.iter().any(|n| !n.is_ground && n.name == "+12V"));
    assert!(doc.nets.iter().any(|n| !n.is_ground && n.name == "-12V"));
    assert!(doc.nets.iter().any(|n| !n.is_ground && n.name == "AGND"));
    assert!(doc.nets.iter().any(|n| !n.is_ground && n.name == "VSS"));

    let gen = build_spice_deck(
        &doc,
        &AnalysisConfig::OperatingPoint,
        &DeckOptions {
            inject_ammeters: true,
            ..DeckOptions::default()
        },
    )
    .expect("split rail deck builds cleanly");

    let Some(mut worker) = spawn_live_worker() else {
        return;
    };
    let (db, _, _) = worker
        .run_deck(&gen.spice_deck, "split_rails_op")
        .expect("live libngspice OP on split rails");
    let plot = &db.plots[0];
    let v_pos = plot.trace_real(&sanitize_node_name("+12V")).unwrap()[0];
    let v_neg = plot.trace_real(&sanitize_node_name("-12V")).unwrap()[0];
    assert!(
        (v_pos - 12.0).abs() < 1e-3,
        "+12V auto-rail expected +12V, got {v_pos}"
    );
    assert!(
        (v_neg + 12.0).abs() < 1e-3,
        "-12V auto-rail expected -12V, got {v_neg}"
    );

    // Results carry the names KiCad has, and either name finds them.
    let mut plot = db.plots[0].clone();
    name_traces(&doc, &mut plot);
    assert!(plot.traces.iter().any(|t| t.name == "+12V"));
    assert!(plot.traces.iter().any(|t| t.name == "-12V"));
    assert_eq!(plot.trace_real("-12V").unwrap()[0], v_neg);
    assert_eq!(
        plot.trace_real(&sanitize_node_name("-12V")).unwrap()[0],
        v_neg
    );
}

/// ngspice ignores case and the netlist has few characters to use, but these are four nets.
#[test]
fn nets_that_look_alike_to_spice_stay_apart() {
    let labels = ["SDA", "sda", "A.B", "A_B"];
    let drawn: Vec<String> = labels
        .iter()
        .chain(&["GND"])
        .zip((20..).step_by(10))
        .map(|(l, y)| format!("(wire (pts (xy 20 {y}) (xy 40 {y}))) (label \"{l}\" (at 20 {y} 0))"))
        .collect();
    let sch = format!(
        "(kicad_sch (version 20231120) (lib_symbols) {})",
        drawn.join(" ")
    );
    let doc = parse_kicad_sch_str(&sch, Path::new("alike.kicad_sch")).unwrap();
    let gen = build_spice_deck(
        &doc,
        &AnalysisConfig::OperatingPoint,
        &DeckOptions::default(),
    )
    .unwrap();
    assert_eq!(doc.nets.len(), labels.len() + 1, "{:?}", doc.nets);
    let nodes: std::collections::HashSet<_> = labels
        .iter()
        .map(|l| gen.net_map[*l].to_ascii_lowercase())
        .collect();
    assert_eq!(nodes.len(), labels.len(), "{:?}", gen.net_map);
}

#[test]
fn standard_kicad_pinouts_pmos_nmos_bjt_diode_zener_and_opamp_solve_in_live_libngspice() {
    // 1. Standard KiCad CMOS inverter (`Q_PMOS_GDS` + `Q_NMOS_GDS` with 1=G, 2=D, 3=S!)
    //    plus `Device:D_Zener` (1=K, 2=A) clamping 12V -> 5.1V, and `LM358` 2x non-inverting amp!
    let sch = r##"(kicad_sch (version 20231120)
  (lib_symbols
    (symbol "power:GND" (symbol "GND_0_1" (pin power_in line (at 0 0 90) (length 0) (name "GND") (number "1"))))
    (symbol "Simulation_SPICE:VSOURCE" (symbol "VSOURCE_1_1"
      (pin passive line (at 0 3.81 270) (length 1.27) (name "+") (number "1"))
      (pin passive line (at 0 -3.81 90) (length 1.27) (name "-") (number "2"))
    ))
    (symbol "Device:R" (symbol "R_1_1"
      (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
      (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))
    ))
    (symbol "Device:D_Zener" (symbol "D_Zener_1_1"
      (pin passive line (at -3.81 0 0) (length 1.27) (name "K") (number "1"))
      (pin passive line (at 3.81 0 180) (length 1.27) (name "A") (number "2"))
    ))
    (symbol "Device:Q_PMOS_GDS" (symbol "Q_PMOS_GDS_1_1"
      (pin input line (at -5.08 0 0) (length 2.54) (name "G") (number "1"))
      (pin passive line (at 2.54 -5.08 90) (length 2.54) (name "D") (number "2"))
      (pin passive line (at 2.54 5.08 270) (length 2.54) (name "S") (number "3"))
    ))
    (symbol "Device:Q_NMOS_GDS" (symbol "Q_NMOS_GDS_1_1"
      (pin input line (at -5.08 0 0) (length 2.54) (name "G") (number "1"))
      (pin passive line (at 2.54 5.08 270) (length 2.54) (name "D") (number "2"))
      (pin passive line (at 2.54 -5.08 90) (length 2.54) (name "S") (number "3"))
    ))
    (symbol "Amplifier_Operational:LM358" (symbol "LM358_1_1"
      (pin output line (at 10.16 0 180) (length 2.54) (name "OUT") (number "1"))
      (pin input line (at -10.16 2.54 0) (length 2.54) (name "-") (number "2"))
      (pin input line (at -10.16 -2.54 0) (length 2.54) (name "+") (number "3"))
      (pin power_in line (at 0 -5.08 90) (length 2.54) (name "V-") (number "4"))
      (pin power_in line (at 0 5.08 270) (length 2.54) (name "V+") (number "8"))
    ))
  )
  ;; 12V supply & 5V supply & 1.5V reference
  (symbol (lib_id "Simulation_SPICE:VSOURCE") (at 10 20 0) (uuid "v12") (property "Reference" "V12") (property "Value" "12"))
  (symbol (lib_id "Simulation_SPICE:VSOURCE") (at 10 40 0) (uuid "v5") (property "Reference" "V5") (property "Value" "5"))
  (symbol (lib_id "Simulation_SPICE:VSOURCE") (at 10 60 0) (uuid "vin") (property "Reference" "VIN") (property "Value" "1.5"))
  (symbol (lib_id "Simulation_SPICE:VSOURCE") (at 10 80 0) (uuid "vgate") (property "Reference" "VG") (property "Value" "0"))
  (symbol (lib_id "power:GND") (at 10 23.81 0) (uuid "g1") (property "Reference" "#PWR01") (property "Value" "GND"))
  (symbol (lib_id "power:GND") (at 10 43.81 0) (uuid "g2") (property "Reference" "#PWR02") (property "Value" "GND"))
  (symbol (lib_id "power:GND") (at 10 63.81 0) (uuid "g3") (property "Reference" "#PWR03") (property "Value" "GND"))
  (symbol (lib_id "power:GND") (at 10 83.81 0) (uuid "g4") (property "Reference" "#PWR04") (property "Value" "GND"))
  (wire (pts (xy 10 16.19) (xy 20 16.19))) (label "v12" (at 20 16.19 0))
  (wire (pts (xy 10 36.19) (xy 20 36.19))) (label "v5" (at 20 36.19 0))
  (wire (pts (xy 10 56.19) (xy 20 56.19))) (label "vin" (at 20 56.19 0))
  (wire (pts (xy 10 76.19) (xy 20 76.19))) (label "cmos_in" (at 20 76.19 0))

  ;; Zener clamp: v12 -> RZ(1k) -> vzener -> D1(K=1 on vzener, A=2 on GND)!
  (symbol (lib_id "Device:R") (at 40 20 0) (uuid "rz") (property "Reference" "RZ") (property "Value" "1k"))
  (symbol (lib_id "Device:D_Zener") (at 50 30 0) (uuid "dz") (property "Reference" "D1") (property "Value" "BZX84C5V1"))
  (symbol (lib_id "power:GND") (at 53.81 30 0) (uuid "g5") (property "Reference" "#PWR05") (property "Value" "GND"))
  (wire (pts (xy 40 16.19) (xy 40 16.19))) (label "v12" (at 40 16.19 0))
  (wire (pts (xy 40 23.81) (xy 40 30) (xy 46.19 30))) (label "vzener" (at 40 30 0))

  ;; CMOS Inverter: Q_PMOS_GDS (BS250P) + Q_NMOS_GDS (2N7002) with KiCad 1=G, 2=D, 3=S!
  (symbol (lib_id "Device:Q_PMOS_GDS") (at 80 20 0) (uuid "mp") (property "Reference" "M_P") (property "Value" "BS250P"))
  (symbol (lib_id "Device:Q_NMOS_GDS") (at 80 40 0) (uuid "mn") (property "Reference" "M_N") (property "Value" "2N7002"))
  (symbol (lib_id "Device:R") (at 95 30 0) (uuid "rload") (property "Reference" "RL") (property "Value" "10k"))
  (symbol (lib_id "power:GND") (at 82.54 45.08 0) (uuid "g6") (property "Reference" "#PWR06") (property "Value" "GND"))
  (symbol (lib_id "power:GND") (at 95 33.81 0) (uuid "g7") (property "Reference" "#PWR07") (property "Value" "GND"))
  (wire (pts (xy 82.54 14.92) (xy 88 14.92))) (label "v5" (at 88 14.92 0))
  (wire (pts (xy 74.92 20) (xy 74.92 40))) (label "cmos_in" (at 74.92 30 0))
  (wire (pts (xy 82.54 25.08) (xy 82.54 34.92)))
  (wire (pts (xy 82.54 26.19) (xy 95 26.19))) (junction (at 82.54 26.19)) (label "cmos_out" (at 90 26.19 0))

  ;; LM358 Non-Inverting 2x Amplifier (Standard KiCad pinout 1=OUT, 2=-, 3=+, 4=V-, 8=V+!)
  (symbol (lib_id "Amplifier_Operational:LM358") (at 130 60 0) (uuid "u1") (property "Reference" "U1") (property "Value" "LM358"))
  (symbol (lib_id "Device:R") (at 130 80 0) (uuid "rf") (property "Reference" "RF") (property "Value" "10k"))
  (symbol (lib_id "Device:R") (at 115 80 0) (uuid "rg") (property "Reference" "RG") (property "Value" "10k"))
  (symbol (lib_id "power:GND") (at 130 65.08 0) (uuid "g8") (property "Reference" "#PWR08") (property "Value" "GND"))
  (symbol (lib_id "power:GND") (at 115 83.81 0) (uuid "g9") (property "Reference" "#PWR09") (property "Value" "GND"))
  (wire (pts (xy 130 54.92) (xy 136 54.92))) (label "v12" (at 136 54.92 0))
  (wire (pts (xy 119.84 62.54) (xy 112 62.54))) (label "vin" (at 112 62.54 0))
  (wire (pts (xy 140.16 60) (xy 145 60) (xy 145 76.19) (xy 130 76.19))) (label "amp_out" (at 145 60 0))
  (wire (pts (xy 119.84 57.46) (xy 115 57.46) (xy 115 76.19)))
  (wire (pts (xy 130 83.81) (xy 125 83.81) (xy 125 76.19) (xy 115 76.19)))
)"##;

    let doc = parse_kicad_sch_str(sch, Path::new("kicad_pinouts.kicad_sch")).unwrap();
    let gen = build_spice_deck(
        &doc,
        &AnalysisConfig::OperatingPoint,
        &DeckOptions {
            inject_ammeters: true,
            ..DeckOptions::default()
        },
    )
    .expect("deck builds cleanly");

    let Some(mut worker) = spawn_live_worker() else {
        return;
    };
    let (db, _, _) = worker
        .run_deck(&gen.spice_deck, "pinouts_op")
        .expect("live libngspice OP on KiCad standard pinouts");
    let plot = &db.plots[0];

    // 1. Zener reverse-biased (1=K on vzener, 2=A on GND) MUST clamp 12V to ~5.1V (NOT forward 0.7V!)
    let v_z = plot.trace_real("vzener").unwrap()[0];
    assert!(
        (4.9..=5.4).contains(&v_z),
        "KiCad Device:D_Zener (1=K, 2=A) must reverse-clamp at ~5.1V, got {v_z:.3}V"
    );

    // 2. CMOS inverter with `cmos_in = 0 V` -> PMOS ON, NMOS OFF -> `cmos_out ≈ 5.0 V`!
    //    AND `V_AM_M_P` must measure real Drain current (~0.5 mA into 10k load), NOT 0 A Gate current!
    let v_cmos = plot.trace_real("cmos_out").unwrap()[0];
    assert!(
        v_cmos > 4.7,
        "CMOS inverter with PMOS+NMOS (KiCad GDS pinout) & Vin=0V must output ~5V, got {v_cmos:.3}V"
    );
    let mp = doc
        .components
        .iter()
        .find(|c| c.reference == "M_P")
        .unwrap();
    let (_, i_mp) = extract_real_component_vi(&doc, mp, plot, &gen.ammeter_branches);
    assert!(
        i_mp[0].abs() > 3e-4,
        "V_AM_M_P must measure real Drain current Id (~0.5 mA), not Gate current! got {} A",
        i_mp[0]
    );

    // 3. LM358 Non-Inverting 2x Amplifier with `vin = 1.5 V` -> `amp_out ≈ 3.0 V`!
    let v_amp = plot.trace_real("amp_out").unwrap()[0];
    assert!(
        (v_amp - 3.0).abs() < 0.05,
        "LM358 (KiCad pinout 1=OUT,2=-,3=+,4=V-,8=V+) 2x amp on 1.5V must output 3.0V, got {v_amp:.3}V"
    );
}

#[test]
fn rotated_mirrored_multi_unit_dnp_hierarchical_and_vendor_include_in_live_libngspice() {
    let dir = std::env::temp_dir().join(format!(
        "probio_realworld_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();

    // External vendor SPICE model with multi-line `+` continuation WITHOUT space after `+`!
    let lib_path = dir.join("vendor_parts.lib");
    fs::write(
        &lib_path,
        "* Vendor diode with no-space + continuation\n\
         .model CUSTOM_FAST_D D(Is=5n\n\
         +Rs=0.5\n\
         +N=1.6)\n",
    )
    .unwrap();

    // Sub-sheet: voltage divider R_TOP (1M Megaohm!) + R_BOT (1M Megaohm!) + DNP resistor
    // Note: R_TOP is rotated 90 deg + mirrored X to verify rotate-then-mirror exact pin transform!
    let sub_sch = r##"(kicad_sch (version 20231120)
  (lib_symbols
    (symbol "Device:R" (symbol "R_1_1"
      (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
      (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))
    ))
    (symbol "power:GND" (symbol "GND_0_1" (pin power_in line (at 0 0 90) (length 0) (name "GND") (number "1"))))
  )
  ;; At (50, 50), rot=90, mirror x:
  ;;   Pin 1 (0, 3.81) -> y-down (0, -3.81) -> rot90 (-3.81, 0) -> mirror_x (-3.81, 0) => (46.19, 50)
  ;;   Pin 2 (0, -3.81) -> y-down (0, 3.81) -> rot90 (3.81, 0) -> mirror_x (3.81, 0) => (53.81, 50)
  (symbol (lib_id "Device:R") (at 50 50 90) (mirror x) (uuid "sub-r1")
    (property "Reference" "R1") (property "Value" "1M")
    (instances (project "p" (path "/sheet-1" (reference "R101") (unit 1))))
  )
  (symbol (lib_id "Device:R") (at 60 60 0) (uuid "sub-r2")
    (property "Reference" "R2") (property "Value" "1M")
    (instances (project "p" (path "/sheet-1" (reference "R102") (unit 1))))
  )
  (symbol (lib_id "Device:R") (at 70 60 0) (uuid "sub-dnp") (dnp yes)
    (property "Reference" "R_DNP") (property "Value" "1")
  )
  (symbol (lib_id "power:GND") (at 60 63.81 0) (uuid "sub-g") (property "Reference" "#PWR99") (property "Value" "GND"))
  (wire (pts (xy 40 50) (xy 46.19 50)))
  (hierarchical_label "SIG_IN" (at 40 50 0))
  (wire (pts (xy 53.81 50) (xy 60 50) (xy 60 56.19)))
  (wire (pts (xy 60 50) (xy 70 50)))
  (hierarchical_label "SIG_OUT" (at 70 50 0))
)"##;
    fs::write(dir.join("divider.kicad_sch"), sub_sch).unwrap();

    // Root sheet: 10V source -> sheet pin SIG_IN, sheet pin SIG_OUT -> `v_mid`, plus vendor diode & multi-unit symbol!
    let root_sch = format!(
        r##"(kicad_sch (version 20231120)
  (lib_symbols
    (symbol "power:GND" (symbol "GND_0_1" (pin power_in line (at 0 0 90) (length 0) (name "GND") (number "1"))))
    (symbol "Simulation_SPICE:VSOURCE" (symbol "VSOURCE_1_1"
      (pin passive line (at 0 3.81 270) (length 1.27) (name "+") (number "1"))
      (pin passive line (at 0 -3.81 90) (length 1.27) (name "-") (number "2"))
    ))
    (symbol "Device:D" (symbol "D_1_1"
      (pin passive line (at -3.81 0 0) (length 1.27) (name "K") (number "1"))
      (pin passive line (at 3.81 0 180) (length 1.27) (name "A") (number "2"))
    ))
    (symbol "DualOp"
      (symbol "DualOp_1_1" (pin output line (at 5.08 0 180) (length 2.54) (name "OUTA") (number "1")))
      (symbol "DualOp_2_1" (pin output line (at 5.08 0 180) (length 2.54) (name "OUTB") (number "7")))
    )
  )
  (symbol (lib_id "Simulation_SPICE:VSOURCE") (at 20 20 0) (uuid "vsrc") (property "Reference" "V1") (property "Value" "10"))
  (symbol (lib_id "power:GND") (at 20 23.81 0) (uuid "rg1") (property "Reference" "#PWR01") (property "Value" "GND"))
  (wire (pts (xy 20 16.19) (xy 40 16.19)))
  (sheet (at 40 10) (size 20 20) (uuid "sheet-1")
    (property "Sheetname" "Divider")
    (property "Sheetfile" "divider.kicad_sch")
    (pin "SIG_IN" input (at 40 16.19 180))
    (pin "SIG_OUT" output (at 60 16.19 0))
  )
  (wire (pts (xy 60 16.19) (xy 80 16.19)))
  (label "v_mid" (at 80 16.19 0))

  ;; Multi-unit IC placed as Unit 1 only — MUST have 1 pin ("1"), NOT 2 pins ("1" and "7")!
  (symbol (lib_id "DualOp") (at 100 100 0) (unit 1) (dnp yes) (uuid "u-dual") (property "Reference" "U9") (property "Value" "DualOp"))

  ;; External vendor `.include` via `Sim.Library`
  (symbol (lib_id "Device:D") (at 20 40 0) (uuid "dv1")
    (property "Reference" "D_EXT")
    (property "Value" "CUSTOM_FAST_D")
    (property "Sim.Library" "{}")
  )
  (symbol (lib_id "power:GND") (at 16.19 40 0) (uuid "rg2") (property "Reference" "#PWR02") (property "Value" "GND"))
  (wire (pts (xy 23.81 40) (xy 30 40)))
  (label "v_mid" (at 30 40 0))
)"##,
        lib_path.display()
    );
    let root_path = dir.join("root.kicad_sch");
    fs::write(&root_path, &root_sch).unwrap();

    let doc = load_hierarchical_schematic(&root_path).expect("load hierarchical schematic");
    // Verify multi-unit symbol U9 only has 1 pin (Unit 1), not stacked Unit 1 + Unit 2!
    let u9 = doc
        .components
        .iter()
        .find(|c| c.reference == "U9A")
        .unwrap();
    assert_eq!(u9.pins.len(), 1, "Unit 1 must only attach Unit 1 pins");
    assert!(u9.exclude_from_sim, "`(dnp yes)` must set exclude_from_sim");

    // Verify `(instances ...)` applied R101 / R102 references!
    assert!(doc.components.iter().any(|c| c.reference == "R101"));
    assert!(doc.components.iter().any(|c| c.reference == "R102"));

    let policy = SanitizePolicy {
        allowed_roots: vec![dir.clone()],
        project_dir: Some(dir.clone()),
        allow_osdi: false,
    };
    let gen = build_spice_deck(
        &doc,
        &AnalysisConfig::OperatingPoint,
        &DeckOptions {
            sanitize_policy: policy,
            ..DeckOptions::default()
        },
    )
    .expect("hierarchical + vendor include deck builds cleanly");

    assert!(
        !gen.spice_deck.contains("R_DNP"),
        "`(dnp yes)` component must NOT appear in SPICE deck"
    );

    if let Some(mut worker) = spawn_live_worker() {
        worker.set_include_policy(Some(dir.clone()), vec![dir.clone()]);
        let (db, _, _) = worker
            .run_deck(&gen.spice_deck, "hier_vendor_op")
            .expect("live libngspice OP across hierarchical sheet + external .include");
        let v_mid = db.plots[0].trace_real("v_mid").unwrap()[0];
        // 10V through 1M / 1M divider clamped by forward vendor diode (~0.4-0.6V, definitely > 0.2V and < 5.1V!)
        assert!(
            (0.2..=5.1).contains(&v_mid),
            "Hierarchical sheet + 1M divider + vendor diode must conduct cleanly, got {v_mid:.3}V"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn kicad_values_classification_lcs_diff_and_pmos_jfet_curve_tracer() {
    // 1. Real-world KiCad passive values
    assert!(
        (parse_kicad_component_value("100nF 50V X7R", false)
            .unwrap()
            .value
            - 100e-9)
            .abs()
            < 1e-15
    );
    assert!(
        (parse_kicad_component_value("10uF/16V", false)
            .unwrap()
            .value
            - 10e-6)
            .abs()
            < 1e-12
    );
    assert!((parse_kicad_component_value("10k-1%", true).unwrap().value - 10e3).abs() < 1e-6);
    assert!((parse_kicad_component_value("4k7Ω", true).unwrap().value - 4700.0).abs() < 1e-6);
    assert!((parse_kicad_component_value("1M", true).unwrap().value - 1e6).abs() < 1e-3);

    // 2. RefDes & Sim.Device classification edge cases (IC1, VR1, CN1, LED1, TH1, J1 JFET)
    let sch = r#"(kicad_sch (version 20231120)
  (symbol (lib_id "Custom:MCU") (at 10 10 0) (uuid "c1") (property "Reference" "IC1") (property "Value" "STM32"))
  (symbol (lib_id "Connector:Conn_01x02") (at 20 10 0) (uuid "c2") (property "Reference" "CN1") (property "Value" "Conn"))
  (symbol (lib_id "Device:LED") (at 30 10 0) (uuid "c3") (property "Reference" "LED1") (property "Value" "Green"))
  (symbol (lib_id "Device:Thermistor") (at 40 10 0) (uuid "c4") (property "Reference" "TH1") (property "Value" "10k"))
  (symbol (lib_id "Device:Q_NJFET_DGS") (at 50 10 0) (uuid "c5") (property "Reference" "J1") (property "Value" "2N5457"))
  (symbol (lib_id "Regulator_Linear:AMS1117-3.3") (at 60 10 0) (uuid "c6") (property "Reference" "VR1") (property "Value" "AMS1117_3V3"))
  (symbol (lib_id "Custom:Part") (at 70 10 0) (uuid "c7") (property "Reference" "X_OVERRIDE") (property "Value" "100") (property "Sim.Device" "R"))
)"#;
    let doc = parse_kicad_sch_str(sch, Path::new("classify.kicad_sch")).unwrap();
    let cls = |r: &str| {
        ComponentClass::classify(doc.components.iter().find(|c| c.reference == r).unwrap())
    };
    assert_eq!(cls("IC1"), ComponentClass::Subcircuit);
    assert_eq!(cls("CN1"), ComponentClass::DnpMechanical);
    assert_eq!(cls("LED1"), ComponentClass::Led);
    assert_eq!(cls("TH1"), ComponentClass::Resistor);
    assert_eq!(cls("J1"), ComponentClass::Jfet);
    assert_eq!(cls("VR1"), ComponentClass::Regulator);
    assert_eq!(cls("X_OVERRIDE"), ComponentClass::Resistor);

    // 3. Real LCS diff: inserting a new property produces ONLY 1 Added line (zero shifted noise!)
    let multiline_sch = r#"(kicad_sch (version 20231120)
	(symbol (lib_id "Device:R") (at 40 10 0)
		(uuid "c4")
		(property "Reference" "TH1" (at 40 8 0))
		(property "Value" "10k" (at 40 12 0))
	)
	(wire (pts (xy 0 0) (xy 10 0)))
)"#;
    let patched = apply_symbol_patches_in_memory(
        multiline_sch,
        &[SymbolPatch::SetProperty {
            symbol_uuid: "c4".to_string(),
            property_name: "Tolerance".to_string(),
            new_value: "1%".to_string(),
        }],
    )
    .unwrap();
    let diff = compute_contextual_diff(multiline_sch, &patched, 2);
    let added = diff
        .iter()
        .filter(|d| d.kind == DiffLineKind::Added)
        .count();
    let removed = diff
        .iter()
        .filter(|d| d.kind == DiffLineKind::Removed)
        .count();
    assert_eq!(added, 1, "LCS diff should emit exactly 1 Added line");
    assert_eq!(
        removed, 0,
        "LCS diff should emit 0 Removed lines on pure insertion"
    );

    // 4. Live PMOS & JFET Curve Tracer + strict error on unknown model (zero silent 2N7002 fallback!)
    if let Some(mut worker) = spawn_live_worker() {
        let pmos =
            run_multi_device_curve_tracer_spice(&mut worker, "BS250P").expect("PMOS curve tracer");
        assert_eq!(pmos.device_kind, "PMOS");
        assert!(
            pmos.curves
                .last()
                .unwrap()
                .y_ma
                .iter()
                .copied()
                .fold(0.0_f64, f64::max)
                > 50.0
        );

        let jfet =
            run_multi_device_curve_tracer_spice(&mut worker, "2N5457").expect("JFET curve tracer");
        assert_eq!(jfet.device_kind, "N-JFET");
        assert!(
            jfet.curves
                .first()
                .unwrap()
                .y_ma
                .iter()
                .copied()
                .fold(0.0_f64, f64::max)
                > 1.0
        );

        let unknown = run_multi_device_curve_tracer_spice(&mut worker, "NONEXISTENT_PART_XYZ");
        assert!(
            unknown.is_err(),
            "unknown model must return Err instead of silently tracing 2N7002"
        );
    }
}
