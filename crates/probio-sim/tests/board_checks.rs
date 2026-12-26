//! Every check on a circuit it must object to and one it must not, solved by ngspice, and all of
//! them on real boards, where a false alarm costs more than a missed risk.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use probio_kicad::{
    layout::read_layout, load_hierarchical_schematic, parse_kicad_sch_str, ChipLoad, PowerMode,
    SchematicDocument, SpecAssertion,
};
use probio_sim::copper::switching::LoopVerdict;
use probio_sim::yield_bench::{Measure, YieldQuestion, YieldReport, YieldStep};
use probio_sim::{
    build_spice_deck, check_board, discover_environment, explain_net, sanitize_node_name,
    stress_reports, Abuse, AbuseOutcome, AbuseResult, AcSweepKind, AnalysisConfig, Basis, Bench,
    BoardCopper, BoardReport, CheckInput, CircuitLintFinding, DeckOptions, FindValues, FoundValues,
    LimitedBy, VerdictLevel, VirtualBenchElement, WarmWorkerClient, WarmWorkerPool, Why,
};

fn worker_files() -> Option<(PathBuf, PathBuf)> {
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
    Some((bin, lib))
}

fn worker() -> Option<WarmWorkerClient> {
    let (bin, lib) = worker_files()?;
    WarmWorkerClient::spawn(bin, Some(lib)).ok()
}

/// A sheet from one line per part: reference, library symbol, value, then `pin=net`, where a pin
/// may carry its type (`VDD:power_in=+5V`). `field:Name=Value` adds a field, `x` a no-connect.
fn sheet(lines: &str) -> SchematicDocument {
    let (mut symbols, mut placed, mut labels) = (String::new(), String::new(), String::new());
    for (k, line) in lines
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .enumerate()
    {
        let mut words = line.split_whitespace();
        let (reference, lib, value) = (
            words.next().unwrap(),
            words.next().unwrap(),
            words.next().unwrap().replace('_', " "),
        );
        let x = 100 * (k + 1);
        let (mut pins, mut fields) = (String::new(), String::new());
        for (i, word) in words.enumerate() {
            let (left, right) = word.split_once('=').unwrap();
            if let Some(name) = left.strip_prefix("field:") {
                let _ = write!(fields, "(property \"{name}\" \"{right}\")");
                continue;
            }
            let (name, kind) = left.split_once(':').unwrap_or((left, "passive"));
            let y = 5 * i;
            let _ = write!(
                pins,
                "(pin {kind} line (at 0 -{y} 0) (length 0) (name \"{name}\") (number \"{}\"))",
                i + 1
            );
            if right == "x" {
                let _ = write!(labels, "(no_connect (at {x} {y}))");
            } else if !right.is_empty() {
                let _ = write!(labels, "(global_label \"{right}\" (at {x} {y} 0))");
            }
        }
        let symbol = lib.to_string();
        let local = symbol.rsplit(':').next().unwrap();
        let _ = write!(
            symbols,
            "(symbol \"{symbol}_{k}\" (symbol \"{local}_{k}_1_1\" {pins}))"
        );
        let _ = write!(
            placed,
            "(symbol (lib_id \"{symbol}_{k}\") (at {x} 0 0) (unit 1) (uuid \"{k}\") (property \"Reference\" \"{reference}\") (property \"Value\" \"{value}\") {fields})"
        );
    }
    let src = format!(
        "(kicad_sch (version 20231120) (generator \"eeschema\") (lib_symbols {symbols}) {placed} {labels})"
    );
    parse_kicad_sch_str(&src, Path::new("t.kicad_sch")).unwrap()
}

/// None if ngspice is not installed, where only what needs no simulation can be tested.
fn review(doc: &SchematicDocument) -> Option<BoardReport> {
    review_with(doc, &over(1e-5, 2e-3))
}

fn over(step_s: f64, stop_s: f64) -> AnalysisConfig {
    AnalysisConfig::Transient {
        step_s,
        stop_s,
        start_s: 0.0,
        max_step_s: None,
        uic: false,
    }
}

fn review_with(doc: &SchematicDocument, analysis: &AnalysisConfig) -> Option<BoardReport> {
    review_board(doc, analysis, &[], None)
}

fn review_board(
    doc: &SchematicDocument,
    analysis: &AnalysisConfig,
    loads: &[ChipLoad],
    copper: Option<&BoardCopper>,
) -> Option<BoardReport> {
    let opts = DeckOptions {
        virtual_bench: loads
            .iter()
            .cloned()
            .map(VirtualBenchElement::ChipLoad)
            .collect(),
        inject_ammeters: true,
        ..DeckOptions::default()
    };
    let gen = build_spice_deck(doc, analysis, &opts).unwrap();
    let (db, _, _) = worker()?
        .run_deck(&gen.spice_deck, "checks")
        .unwrap_or_else(|e| panic!("{e}\n{}", gen.spice_deck));
    let plot = db.plots.into_iter().next().unwrap();
    let stress = stress_reports(doc, &plot, &gen.ammeter_branches);
    Some(check_board(&CheckInput {
        doc,
        edits: &HashMap::new(),
        plot: Some(&plot),
        ammeter_branches: &gen.ammeter_branches,
        model_notes: &gen.model_notes,
        rails: &gen.rails,
        stress: &stress,
        mcu_specs: &gen.chips.mcus,
        chips: &probio_mcu::ChipStates::default(),
        loads,
        copper,
    }))
}

fn found<'a>(report: &'a BoardReport, rule: &str) -> Vec<&'a CircuitLintFinding> {
    report.findings.iter().filter(|f| f.rule == rule).collect()
}

/// The findings of one rule on one circuit, as `severity reference headline`.
fn findings(rule: &str, lines: &str) -> Option<Vec<String>> {
    let report = review(&sheet(lines))?;
    Some(
        found(&report, rule)
            .iter()
            .map(|f| format!("{} {} {}", f.severity, f.reference, f.headline))
            .collect(),
    )
}

macro_rules! expect {
    ($rule:expr, $lines:expr, [$($want:expr),*]) => {
        if let Some(got) = findings($rule, $lines) {
            let want: Vec<&str> = vec![$($want),*];
            assert_eq!(got, want);
        }
    };
}

const BUCK: &str = "
    V1 Simulation_SPICE:VDC 12 1=VIN 2=GND
    U1 mylib:TPS54302 TPS54302 VIN:power_in=VIN GND:power_in=GND SW:output=SW FB:input=FB EN:input=VIN
    L1 Device:L 10u 1=SW 2=+5V
    R1 Device:R 100k 1=+5V 2=FB
    C1 Device:C 22u/25V 1=+5V 2=GND
    R9 Device:R 50 1=+5V 2=GND field:Footprint=Resistor_SMD:R_2512_6332Metric
";

#[test]
fn a_regulator_is_simulated_from_its_feedback_resistors() {
    // 0.596 V · (1 + 100k/13.7k) = 4.95 V
    let good = sheet(&format!("{BUCK}\n R2 Device:R 13.7k 1=FB 2=GND"));
    let Some(report) = review(&good) else { return };
    assert_eq!(report.findings.len(), 0, "{:?}", report.findings);
    assert_eq!(report.verdict.level, VerdictLevel::Clear);

    // The classic slip of a decade: 10k where 100k was meant.
    let bad = sheet(&format!("{BUCK}\n R2 Device:R 33k 1=FB 2=GND"));
    let report = review(&bad).unwrap();
    let f = found(&report, "regulator-setting");
    assert_eq!(f.len(), 1, "{:?}", report.findings);
    assert_eq!(f[0].severity, "ERROR");
    assert_eq!(f[0].headline, "Set to 2.402 V on +5V");
    assert_eq!(f[0].basis, Basis::Calculated);
    assert_eq!(f[0].remedy[0].value, "243k");
    assert!(f[0].fix.contains("4.985"), "{}", f[0].fix);
    // Said once, not again as a wrong supply.
    assert!(found(&report, "supply-voltage").is_empty());
    assert_eq!(report.verdict.headline, "1 problem");
}

#[test]
fn a_supply_is_held_by_its_regulator_and_not_by_its_name() {
    let doc = sheet(
        "V1 Simulation_SPICE:VDC 5 1=VIN 2=GND
         U1 Regulator_Linear:AMS1117-3.3 AMS1117-3.3 VI:power_in=VIN GND:power_in=GND VO:power_out=+3V3
         #PWR1 power:+3V3 +3V3 1:power_in=+3V3
         R1 Device:R 33 1=+3V3 2=GND field:Footprint=x:R_2512 
         C1 Device:C 10u/10V 1=+3V3 2=GND",
    );
    let gen = build_spice_deck(
        &doc,
        &AnalysisConfig::OperatingPoint,
        &DeckOptions::default(),
    )
    .unwrap();
    assert!(!gen.spice_deck.contains("V_PWR_"), "{}", gen.spice_deck);
    let Some(mut worker) = worker() else { return };
    let (db, _, _) = worker.run_deck(&gen.spice_deck, "op").unwrap();
    let at = |name: &str| db.plots[0].find_trace(name).unwrap().values.as_real()[0];
    // 100 mA through 20 mΩ, and the same 100 mA (and what the chip needs) from the input.
    let output = at(&sanitize_node_name("+3V3"));
    assert!((output - 3.298).abs() < 0.002, "{output}");
    assert!(
        (at("v1#branch") + 0.105).abs() < 0.001,
        "{}",
        at("v1#branch")
    );

    // Without anything at its input the name holds the supply, so the rest can still be tried.
    let unfed = sheet(
        "U1 Regulator_Linear:AMS1117-3.3 AMS1117-3.3 VI:power_in=VIN GND:power_in=GND VO:power_out=+3V3
         #PWR1 power:+3V3 +3V3 1:power_in=+3V3
         R1 Device:R 330 1=+3V3 2=GND",
    );
    let gen = build_spice_deck(
        &unfed,
        &AnalysisConfig::OperatingPoint,
        &DeckOptions::default(),
    )
    .unwrap();
    assert!(gen.spice_deck.contains("V_PWR_"), "{}", gen.spice_deck);
    assert!(gen.model_notes[0]
        .reason
        .contains("nothing feeds its input"));
}

#[test]
fn heat_and_headroom_of_a_linear_regulator() {
    let circuit = |volts: &str, ohms: &str| {
        format!(
            "V1 Simulation_SPICE:VDC {volts} 1=VIN 2=GND
             U1 Regulator_Linear:AMS1117-3.3 AMS1117-3.3 VI:power_in=VIN GND:power_in=GND VO:power_out=+3V3 field:Footprint=Package_TO_SOT_SMD:SOT-223-3_TabPin2
             R1 Device:R {ohms} 1=+3V3 2=GND field:Footprint=x:R_2512
             C1 Device:C 10u/10V 1=+3V3 2=GND"
        )
    };
    expect!("regulator-heat", &circuit("5", "33"), []);
    // 8.7 V at 105 mA in a SOT-223.
    expect!(
        "regulator-heat",
        &circuit("12", "33"),
        ["WARN U1 Gets to about 122 °C"]
    );
    expect!("regulator-headroom", &circuit("5", "33"), []);
    expect!(
        "regulator-headroom",
        &circuit("3", "330"),
        ["ERROR U1 Can't make 3.3 V from 3 V"]
    );
    expect!(
        "regulator-headroom",
        &circuit("4", "330"),
        ["INFO U1 Only 700 mV above its output"]
    );
}

#[test]
fn limits_come_from_values_and_sizes() {
    let circuit = "
        V1 Simulation_SPICE:VDC 12 1=VIN 2=GND
        C1 Device:C 10uF/6.3V 1=VIN 2=GND
        C2 Device:C 10uF/25V 1=VIN 2=GND
        R1 Device:R 470 1=VIN 2=GND field:Footprint=Resistor_SMD:R_0402_1005Metric
        R2 Device:R 10k 1=VIN 2=GND field:Footprint=Resistor_SMD:R_0402_1005Metric";
    expect!(
        "stress",
        circuit,
        [
            "ERROR C1 190% of its voltage limit",
            "ERROR R1 490% of its power limit"
        ]
    );
}

#[test]
fn leds_gates_and_polarity() {
    let led = |ohms| {
        format!(
            "V1 Simulation_SPICE:VDC 12 1=VIN 2=GND
        R1 Device:R {ohms} 1=VIN 2=A
        D1 Device:LED RED K=GND A=A"
        )
    };
    expect!("led-current", &led("1k"), []);
    if let Some(got) = findings("led-current", &led("100")) {
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].starts_with("WARN D1 "), "{got:?}");
    }
    let cap = |plus, minus| {
        format!(
            "V1 Simulation_SPICE:VDC 12 1=VIN 2=GND
        C1 Device:C_Polarized 10u/25V +={plus} -={minus}"
        )
    };
    expect!("polarity", &cap("VIN", "GND"), []);
    expect!(
        "polarity",
        &cap("GND", "VIN"),
        ["ERROR C1 The wrong way round, at −12 V"]
    );
    let gate = |volts| {
        format!(
            "V1 Simulation_SPICE:VDC {volts} 1=VIN 2=GND
        R1 Device:R 1k 1=VIN 2=D
        Q1 Device:Q_NMOS_GDS 2N7002 G=VIN D=D S=GND"
        )
    };
    expect!("gate-voltage", &gate(10), []);
    expect!(
        "gate-voltage",
        &gate(24),
        ["WARN Q1 24 V between gate and source"]
    );
}

const TWO_CHIPS: &str = "
    V1 Simulation_SPICE:VDC 5 1=VIN 2=GND
    #P1 power:+3V3 +3V3 1:power_in=+3V3
    #P2 power:+5V +5V 1:power_in=+5V
    C1 Device:C 100n/50V 1=+3V3 2=GND
    C2 Device:C 100n/50V 1=+5V 2=GND
    U1 x:SENSOR SENSOR VDD:power_in=+3V3 GND:power_in=GND SDA:bidirectional=SDA SCL:input=SCL TX:output=TX EN:input=+3V3
";

#[test]
fn i2c_lines_need_resistors() {
    let bus = format!("{TWO_CHIPS}\n U2 x:HOST HOST VDD:power_in=+3V3 GND:power_in=GND SDA:bidirectional=SDA SCL:bidirectional=SCL");
    expect!("i2c-pull-up", &bus, ["WARN U2 No pull-up on SDA and SCL"]);
    let good = format!(
        "{bus}
        R1 Device:R 4.7k 1=SDA 2=+3V3
        R2 Device:R 4.7k 1=SCL 2=+3V3"
    );
    expect!("i2c-pull-up", &good, []);
    let strong = format!(
        "{bus}
        R1 Device:R 470 1=SDA 2=+3V3
        R2 Device:R 4.7k 1=SCL 2=+3V3"
    );
    expect!(
        "i2c-pull-up",
        &strong,
        ["WARN U2 Pull-ups on SDA are too strong"]
    );
    // A sensor alone on named nets is not a bus.
    expect!("i2c-pull-up", TWO_CHIPS, []);
}

#[test]
fn levels_between_supplies() {
    let high = format!(
        "{TWO_CHIPS}\n U2 x:HOST HOST VDD:power_in=+5V GND:power_in=GND TX:output=RX
        U3 x:RADIO RADIO VDD:power_in=+3V3 GND:power_in=GND RX:input=RX"
    );
    expect!(
        "logic-level",
        &high,
        ["WARN U3 Gets 5 V signals from U2, but runs on 3.3 V"]
    );
    let same = high.replace("VDD:power_in=+5V", "VDD:power_in=+3V3");
    expect!("logic-level", &same, []);
}

#[test]
fn open_pins_and_missing_capacitors() {
    let chip = |en, reset| {
        format!("{TWO_CHIPS}\n U2 x:RADIO RADIO VDD:power_in=+5V GND:power_in=GND EN:input={en} NRST:input={reset} IN:input=TX CK:output=SCL SD:bidirectional=SDA")
    };
    expect!("open-input", &chip("+5V", "+5V"), []);
    expect!(
        "open-input",
        &chip("", "+5V"),
        ["WARN U2 EN is connected to nothing"]
    );
    // A Pico connects its supplies inside.
    let pico = "
        V1 Simulation_SPICE:VDC 5 1=VBUS 2=GND
        U1 MCU_Module:RaspberryPi_Pico Pico VBUS:power_out=VBUS GND:power_out=GND VSYS:power_in= ADC_VREF:power_in=";
    expect!("open-input", pico, []);
    // An STM32 has a resistor behind its reset pin.
    let stm32 = "
        V1 Simulation_SPICE:VDC 3.3 1=VDD 2=GND
        U1 MCU_ST_STM32F1:STM32F103C8Tx STM32F103C8Tx VDD:power_in=VDD VSS:power_in=GND NRST:input=";
    expect!("open-input", stm32, []);
    // A no-connect cross says it is on purpose.
    expect!("open-input", &chip("x", "+5V"), []);
    let bare = "
        V1 Simulation_SPICE:VDC 5 1=VIN 2=GND
        R1 Device:R 1 1=VIN 2=VCC
        U1 x:SENSOR SENSOR VDD:power_in=VCC GND:power_in=GND";
    expect!("decoupling", bare, ["WARN U1 No capacitor on VCC"]);
    expect!(
        "decoupling",
        &format!("{bare}\nC1 Device:C 100n 1=VCC 2=GND"),
        []
    );
    // Nor is one missing behind a link of 0 Ω, at a pin that sets a current, or on a block that is
    // left open, whose pins only meet each other.
    let more = |pins: &str| {
        format!(
            "V1 Simulation_SPICE:VDC 5 1=VCC 2=GND
            C1 Device:C 100n 1=VCC 2=GND
            U1 x:FPGA FPGA VDD:power_in=VCC GND:power_in=GND {pins}"
        )
    };
    let linked = more("VCCO:power_in=BANK\nR1 Device:R 0R 1=VCC 2=BANK");
    expect!("decoupling", &linked, []);
    expect!(
        "decoupling",
        &linked.replace("0R", "2R2"),
        ["WARN U1 No capacitor on BANK"]
    );
    let sets = more("MGTRREF:power_in=REF\nR1 Device:R 100 1=VCC 2=REF");
    expect!("decoupling", &sets, []);
    let open = more("AVCC:power_in=PARK AVCC:power_in=PARK");
    expect!("decoupling", &open, []);
}

#[test]
fn current_monitors_may_sense_above_their_supply() {
    let board = |value: &str| {
        format!(
            "V1 Simulation_SPICE:VDC 3.3 1=VCC 2=GND
            V2 Simulation_SPICE:VDC 12 1=MOTOR 2=GND
            U1 x:MON {value} VDD:power_in=VCC GND:power_in=GND IN+:input=MOTOR SDA:bidirectional=VCC INT:input=VCC"
        )
    };
    expect!(
        "pin-voltage",
        &board("SENSOR"),
        ["WARN U1 IN+ reaches 12 V"]
    );
    expect!("pin-voltage", &board("INA219"), []);
    // Their logic pins are like any other.
    let wrong = board("PAC1954T-E").replace("SDA:bidirectional=VCC", "SDA:bidirectional=MOTOR");
    expect!("pin-voltage", &wrong, ["WARN U1 SDA reaches 12 V"]);
}

#[test]
fn crystals_get_the_load_they_ask_for() {
    let clock = |value, c| {
        format!(
            "V1 Simulation_SPICE:VDC 5 1=VIN 2=GND
        Y1 Device:Crystal {value} 1=XI 2=XO
        C1 Device:C {c} 1=XI 2=GND
        C2 Device:C {c} 1=XO 2=GND"
        )
    };
    expect!("crystal-load", &clock("16MHz_18pF", "30p"), []);
    expect!(
        "crystal-load",
        &clock("16MHz_18pF", "10p"),
        ["WARN Y1 Loaded with 8 pF, made for 18 pF"]
    );
    // Nothing on the sheet says what it needs, and that is said.
    if let Some(report) = review(&sheet(&clock("16MHz", "10p"))) {
        assert!(found(&report, "crystal-load").is_empty());
        assert!(report
            .coverage
            .iter()
            .any(|c| c.skipped.iter().any(|s| s.starts_with("Y1"))));
    }
}

#[test]
fn a_switched_coil_needs_a_diode() {
    let relay = "V1 Simulation_SPICE:VDC 12 1=VIN 2=GND
        K1 Relay:G5Q RELAY A1=VIN A2=COIL
        R1 Device:R 1k 1=VIN 2=B
        Q1 Device:Q_NPN_BCE 2N2222 B=B C=COIL E=GND";
    expect!("coil-diode", relay, ["WARN K1 No diode across its coil"]);
    expect!(
        "coil-diode",
        &format!("{relay}\nD1 Device:D 1N4148 K=VIN A=COIL"),
        []
    );
}

#[test]
fn voltages_set_by_missing_parts_are_not_judged() {
    // U9 has no model. It drives +5V_AUX, which therefore reads 0 V or anything else.
    let doc = "
        V1 Simulation_SPICE:VDC 12 1=VIN 2=GND
        U9 x:MYSTERY MYSTERY IN:power_in=VIN GND:power_in=GND OUT:power_out=+5V_AUX
        C9 Device:C 10u/10V 1=+5V_AUX 2=GND
        C8 Device:C 10u/25V 1=VIN 2=GND
        R1 Device:R 10k 1=VIN 2=+5V_AUX";
    if let Some(report) = review(&sheet(doc)) {
        assert!(
            found(&report, "supply-voltage").is_empty(),
            "{:?}",
            report.findings
        );
        assert_eq!(
            report.verdict.headline,
            "No problems found in what was checked"
        );
        assert!(report.verdict.detail.contains("U9 is not simulated"));
    }
}

#[test]
fn real_boards_raise_no_false_alarms() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/wild_kicad_corpus");
    for board in [
        "01_kicad_sallen_key/sallen_key",
        "02_kicad_rectifier/rectifier",
        "03_kicad_complex_hierarchy/complex_hierarchy",
        "04_kicad_multichannel_mixer/multichannel_mixer",
        "05_kicad_stickhub/StickHub",
        "06_olimex_esp32_poe/ESP32-PoE_Rev_M2",
    ] {
        let doc = load_hierarchical_schematic(&corpus.join(format!("{board}.kicad_sch"))).unwrap();
        let Some(report) = review(&doc) else { return };
        let alarms: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.severity != "INFO")
            .map(|f| (&f.reference, &f.headline))
            .collect();
        assert!(alarms.is_empty(), "{board}: {alarms:?}");
        assert!(!report.coverage.is_empty(), "{board}: nothing was checked");
    }
}

#[test]
fn a_run_that_checks_nothing_does_not_pass() {
    let doc = sheet(
        "V1 Simulation_SPICE:VDC 5 1=VIN 2=GND
         R1 Device:R 1k 1=VIN 2=GND",
    );
    let ac = AnalysisConfig::AcSmallSignal {
        sweep: AcSweepKind::Decade,
        points: 10,
        f_start_hz: 10.0,
        f_stop_hz: 1e5,
    };
    if let Some(report) = review_with(&doc, &ac) {
        assert_eq!(report.verdict.level, VerdictLevel::Unknown);
        assert!(report.verdict.detail.contains("Run Transient"));
    }
}

#[test]
fn a_resistor_is_judged_by_its_average_power() {
    // 1 W at each peak, for a hundredth of the time.
    let doc = |duty: &str| {
        sheet(&format!(
            "V1 Simulation_SPICE:VPULSE PULSE(0_10_0_1u_1u_{duty}_1m) 1=VIN 2=GND
             R1 Device:R 100 1=VIN 2=GND field:Footprint=Resistor_SMD:R_1206_3216Metric"
        ))
    };
    let Some(short) = review(&doc("10u")) else {
        return;
    };
    assert!(found(&short, "stress").is_empty(), "{:?}", short.findings);
    let long = review(&doc("900u")).unwrap();
    assert_eq!(found(&long, "stress").len(), 1, "{:?}", long.findings);
}

/// A connector, a regulator 10 mm away, and a chip 100 mm further. Each pin has one pad.
fn long_board(width: f64) -> BoardCopper {
    let part = |name: &str, x: f64, pads: [&str; 3]| {
        let pads: Vec<String> = pads
            .iter()
            .enumerate()
            .filter(|(_, net)| !net.is_empty())
            .map(|(i, net)| {
                let y = [0.0, 5.0, 10.0][i];
                format!(
                    r#"(pad "{}" smd rect (at 0 {y}) (size 0.2 0.2) (layers "F.Cu") (net "{net}"))"#,
                    i + 1
                )
            })
            .collect();
        let pads = pads.concat();
        format!(
            r#"(footprint "f" (layer "F.Cu") (at {x} 0) (property "Reference" "{name}") {pads})"#
        )
    };
    let track = |x1: f64, x2: f64, y: f64, w: f64, net: &str| {
        format!(
            r#"(segment (start {x1} {y}) (end {x2} {y}) (width {w}) (layer "F.Cu") (net "{net}"))"#
        )
    };
    let source = format!(
        r#"(kicad_pcb (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) {} {} {} {} {} {})"#,
        part("J1", 0.0, ["+5V", "GND", ""]),
        part("U1", 10.0, ["+5V", "GND", "+3V3"]),
        part("U2", 110.0, ["", "GND", "+3V3"]),
        track(0.0, 10.0, 0.0, 2.0, "+5V"),
        track(0.0, 110.0, 5.0, 1.0, "GND"),
        track(10.0, 110.0, 10.0, width, "+3V3"),
    );
    BoardCopper::new(read_layout(&source).unwrap())
}

#[test]
fn copper_takes_its_share_of_a_supply() {
    let doc = sheet(
        "J1 Connector:Conn_01x02 CONN 1=+5V 2=GND
         #P1 power:+5V +5V 1:power_in=+5V
         #P2 power:+3V3 +3V3 1:power_in=+3V3
         U1 Regulator_Linear:AMS1117-3.3 AMS1117-3.3 VI:power_in=+5V GND:power_in=GND VO:power_out=+3V3 field:Footprint=Package_TO_SOT_SMD:SOT-223-3_TabPin2
         C1 Device:C 10u/10V 1=+3V3 2=GND
         U2 x:RADIO RADIO X:passive=x GND:power_in=GND VDD:power_in=+3V3",
    );
    let load = ChipLoad {
        part: "U2".to_string(),
        net: "+3V3".to_string(),
        amps: 0.5,
    };
    let op = AnalysisConfig::OperatingPoint;
    let run = |loads: &[ChipLoad], width| review_board(&doc, &op, loads, Some(&long_board(width)));

    // Without a load there is nothing to check, and the report asks for it.
    let Some(silent) = run(&[], 0.25) else { return };
    assert_eq!(silent.supplies.len(), 1, "{:?}", silent.supplies);
    assert_eq!(silent.supplies[0].amps, None);
    let asks = |r: &BoardReport| {
        r.coverage.iter().any(|c| {
            c.skipped
                .iter()
                .any(|s| s.starts_with("U2: the current drawn"))
        })
    };
    assert!(asks(&silent), "{:?}", silent.coverage);

    // 100 mm of 0.25 mm is 0.2 Ω, and of 1 mm for the ground 0.05 Ω: 125 mV at 0.5 A.
    let thin = run(std::slice::from_ref(&load), 0.25).unwrap();
    assert!(!asks(&thin));
    let drop = found(&thin, "copper-drop");
    assert_eq!(drop.len(), 1, "{:?} {:?}", thin.findings, thin.coverage);
    assert_eq!(drop[0].reference, "U2");
    assert!(
        drop[0]
            .explanation
            .starts_with("125 mV lost between U1 and U2: 100 mV in +3V3 and 25 mV in ground."),
        "{}",
        drop[0].explanation
    );
    assert!(
        drop[0]
            .explanation
            .contains("100 mm of 0.25 mm track on F.Cu"),
        "{}",
        drop[0].explanation
    );
    assert_eq!(drop[0].basis, Basis::Calculated);
    let wide = run(&[load], 2.0).unwrap();
    assert!(
        found(&wide, "copper-drop").is_empty(),
        "{:?}",
        wide.findings
    );
    assert!(found(&wide, "track-heat").is_empty(), "{:?}", wide.findings);
    // The load reaches the regulator in the simulation too.
    let heavy = ChipLoad {
        part: "U2".to_string(),
        net: "+3V3".to_string(),
        amps: 2.0,
    };
    let hot = run(&[heavy], 0.25).unwrap();
    assert_eq!(found(&hot, "track-heat").len(), 1, "{:?}", hot.findings);
    assert!(
        !found(&hot, "regulator-heat").is_empty(),
        "{:?}",
        hot.findings
    );
}

#[test]
fn short_bursts_warm_a_track_by_more_than_their_average() {
    // 6 A for a tenth of the time: 0.6 A on average, but 1.9 A of heat.
    let doc = sheet(
        "V1 Simulation_SPICE:VPULSE PULSE(0,6,0,1u,1u,100u,1m) 1=DRIVE 2=GND
         R1 Device:R 1 1=DRIVE 2=GND",
    );
    let part = |name: &str, x: f64| {
        format!(
            r#"(footprint "f" (layer "F.Cu") (at {x} 0) (property "Reference" "{name}")
            (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net "DRIVE"))
            (pad "2" smd rect (at 0 5) (size 1 1) (layers "F.Cu") (net "GND")))"#
        )
    };
    let copper = BoardCopper::new(
        read_layout(&format!(
            r#"(kicad_pcb (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) {} {}
            (segment (start 0 0) (end 50 0) (width 0.2) (layer "F.Cu") (net "DRIVE"))
            (segment (start 0 5) (end 50 5) (width 5) (layer "F.Cu") (net "GND")))"#,
            part("V1", 0.0),
            part("R1", 50.0)
        ))
        .unwrap(),
    );
    let Some(report) = review_board(&doc, &over(1e-5, 1e-2), &[], Some(&copper)) else {
        return;
    };
    let heat = found(&report, "track-heat");
    assert_eq!(heat.len(), 1, "{:?}", report.findings);
    assert!(heat[0].explanation.contains("(RMS)"), "{:?}", heat[0]);
    let amps: f64 = heat[0]
        .explanation
        .split(" A (RMS)")
        .next()
        .and_then(|s| s.rsplit(' ').next())
        .and_then(|s| s.parse().ok())
        .unwrap();
    assert!((amps - 1.9).abs() < 0.06, "{amps}");
}

#[test]
fn a_fast_signal_is_followed_over_its_ground() {
    let doc = sheet(
        "V1 Simulation_SPICE:VPULSE PULSE(0,3.3,0,2n,2n,500n,1u) 1=DRIVE 2=GND
         R1 Device:R 1k 1=DRIVE 2=GND",
    );
    let board = |ground: &[[f64; 4]], via: Option<[f64; 2]>| {
        let part = |name: &str, x: f64| {
            format!(
                r#"(footprint "f" (layer "F.Cu") (at {x} 0) (property "Reference" "{name}")
                (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net "DRIVE"))
                (pad "2" smd rect (at 0 3) (size 1 1) (layers "F.Cu") (net "GND")))"#
            )
        };
        let fills: Vec<String> = ground
            .iter()
            .map(|[x0, y0, x1, y1]| {
                format!("(filled_polygon (layer \"B.Cu\") (pts (xy {x0} {y0}) (xy {x1} {y0}) (xy {x1} {y1}) (xy {x0} {y1})))")
            })
            .collect();
        let via = via.map_or(String::new(), |[x, y]| {
            format!(
                r#"(via (at 40 0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "DRIVE"))
                (via (at {x} {y}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "GND"))"#
            )
        });
        BoardCopper::new(
            read_layout(&format!(
                r#"(kicad_pcb (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) {} {}
                (segment (start 0 0) (end 60 0) (width 0.3) (layer "F.Cu") (net "DRIVE")) {via}
                (zone (net "GND") (layer "B.Cu") {}))"#,
                part("V1", 0.0),
                part("R1", 60.0),
                fills.concat()
            ))
            .unwrap(),
        )
    };
    let run = |copper: &BoardCopper| review_board(&doc, &over(1e-9, 4e-6), &[], Some(copper));
    let Some(whole) = run(&board(&[[-5.0, -5.0, 65.0, 5.0]], Some([41.0, 1.0]))) else {
        return;
    };
    assert!(
        found(&whole, "return-gap").is_empty(),
        "{:?}",
        whole.findings
    );
    assert!(
        found(&whole, "lonely-via").is_empty(),
        "{:?}",
        whole.findings
    );
    // R1 takes 3.3 V at 1 kΩ for half the time.
    let heat = &whole.flows.heat;
    let r1 = heat.iter().find(|h| h.part == "R1").expect("heat of R1");
    assert!((r1.watts - 0.00546).abs() < 2e-4, "{}", r1.watts);

    let slit = board(
        &[[-5.0, -5.0, 20.0, 5.0], [28.0, -5.0, 65.0, 5.0]],
        Some([20.0, 3.0]),
    );
    let slit = run(&slit).unwrap();
    let gap = found(&slit, "return-gap");
    assert_eq!(gap.len(), 1, "{:?}", slit.findings);
    assert!(gap[0].headline.contains("runs 8 mm"), "{}", gap[0].headline);
    assert_eq!(gap[0].basis, Basis::Simulated);
    assert!(gap[0].place.is_some());
    assert_eq!(found(&slit, "lonely-via").len(), 1, "{:?}", slit.findings);
    assert_eq!(slit.verdict.level, VerdictLevel::Clear);
}

/// The answer to "why is this net at this voltage?", as one text per step.
fn why(doc: &SchematicDocument, net: &str) -> Option<Why> {
    let gen = build_spice_deck(
        doc,
        &over(1e-5, 2e-3),
        &DeckOptions {
            inject_ammeters: true,
            ..DeckOptions::default()
        },
    )
    .unwrap();
    let (db, _, _) = worker()?.run_deck(&gen.spice_deck, "why").unwrap();
    let plot = db.plots.into_iter().next().unwrap();
    let input = CheckInput {
        doc,
        edits: &HashMap::new(),
        plot: Some(&plot),
        ammeter_branches: &gen.ammeter_branches,
        model_notes: &gen.model_notes,
        rails: &gen.rails,
        stress: &[],
        mcu_specs: &gen.chips.mcus,
        chips: &probio_mcu::ChipStates::default(),
        loads: &[],
        copper: None,
    };
    let why = explain_net(&input, net).unwrap();
    for s in &why.steps {
        println!("{net}: {} {:.3} V | {}", s.net, s.volts, s.text);
    }
    println!("{net}: complete {} moves {:?}", why.complete, why.moves);
    Some(why)
}

#[test]
fn a_voltage_is_explained_back_to_its_source() {
    let doc = sheet(
        "V1 Simulation_SPICE:VDC 12 1=VIN 2=GND
         U1 Regulator_Linear:AMS1117-3.3 AMS1117-3.3 VI:power_in=VIN GND:power_in=GND VO:power_out=+3V3
         R1 Device:R 10k 1=+3V3 2=DIV
         R2 Device:R 20k 1=DIV 2=GND
         R3 Device:R 4k7 1=+3V3 2=PULLED
         Q1 Device:Q_NMOS_GDS 2N7002 G=GND D=PULLED S=GND
         R4 Device:R 1k 1=+3V3 2=LOW
         Q2 Device:Q_NMOS_GDS 2N7002 G=+3V3 D=LOW S=GND
         R5 Device:R 330 1=+3V3 2=ANODE
         D1 Device:D 1N4148 K=GND A=ANODE
         R6 Device:R 1k 1=VIN 2=CLAMP
         D2 Device:D_Zener BZX84C5V1 K=CLAMP A=GND
         C1 Device:C 100n 1=DIV 2=GND
         U2 Device:MYSTERY XYZ123 A:input=DIV B:output=OUT",
    );
    let Some(div) = why(&doc, "DIV") else { return };
    assert!(div.complete && div.moves.is_none());
    let nets: Vec<&str> = div.steps.iter().map(|s| s.net.as_str()).collect();
    assert_eq!(nets, ["DIV", "+3V3", "VIN"]);
    assert!(div.steps[0].text.starts_with("R1 and R2 divide +3V3"));
    assert_eq!(div.steps[0].parts, ["R1", "R2"]);
    assert!((div.steps[0].volts - 2.2).abs() < 0.03);

    let first = |net: &str| why(&doc, net).unwrap().steps[0].text.clone();
    assert!(
        first("PULLED").contains("No current flows here") && first("PULLED").contains("Q1 is off")
    );
    assert!(first("LOW").starts_with("Q2 is on"), "{}", first("LOW"));
    assert!(
        first("ANODE").starts_with("D1 conducts"),
        "{}",
        first("ANODE")
    );
    assert!(first("CLAMP").contains("backwards"), "{}", first("CLAMP"));
    let out = why(&doc, "OUT").unwrap();
    assert!(!out.complete && out.steps[0].text.contains("U2"), "{out:?}");
}

#[test]
fn a_signal_is_not_explained_as_if_it_stood_still() {
    let doc = sheet(
        "V1 Simulation_SPICE:VDC 5 1=+5V 2=GND
         V2 Simulation_SPICE:VPULSE PULSE(0_5_0_1u_1u_250u_500u) 1=GATE 2=GND
         R1 Device:R 1k 1=+5V 2=OUT
         Q1 Device:Q_NMOS_GDS 2N7002 G=GATE D=OUT S=GND
         R2 Device:R 10k 1=GATE 2=HALF
         R3 Device:R 10k 1=HALF 2=GND",
    );
    let Some(out) = why(&doc, "OUT") else { return };
    assert!(!out.complete && out.moves.is_some());
    assert!(out.steps[0].text.starts_with("Q1 switches"));
    // Resistors divide a moving voltage as well as a steady one.
    let half = why(&doc, "HALF").unwrap();
    assert!(half.complete && half.steps[1].text.starts_with("V2 drives it between"));
}

#[test]
fn an_amplifier_is_explained_by_its_inputs() {
    let doc = sheet(
        "V1 Simulation_SPICE:VDC 9 1=VCC 2=GND
         V2 Simulation_SPICE:VDC 1 1=SIG 2=GND
         U1 Amplifier_Operational:LM358 LM358 +=SIG -=FB V+:power_in=VCC V-:power_in=GND OUT:output=OUT
         R1 Device:R 20k 1=OUT 2=FB
         R2 Device:R 10k 1=FB 2=GND",
    );
    let Some(out) = why(&doc, "OUT") else { return };
    assert!((out.steps[0].volts - 3.0).abs() < 0.1, "{out:?}");
    assert!(out.steps[0].text.contains("inputs equal"), "{out:?}");
    assert_eq!(out.steps[1].net, "SIG");
    assert!(out.complete);
}

#[test]
fn supplies_are_listed_from_the_input_down() {
    let doc = sheet(
        "V1 Simulation_SPICE:VDC 12 1=VIN 2=GND
         D1 Device:D_Schottky 1N5819 K=VPROT A=VIN
         U1 Regulator_Linear:AMS1117-5.0 AMS1117-5.0 VI:power_in=VPROT GND:power_in=GND VO:power_out=+5V field:Footprint=Package_TO_SOT_SMD:SOT-223-3_TabPin2
         U2 Regulator_Linear:AMS1117-3.3 AMS1117-3.3 VI:power_in=+5V GND:power_in=GND VO:power_out=+3V3 field:Footprint=Package_TO_SOT_SMD:SOT-223-3_TabPin2
         R1 Device:R 100 1=+5V 2=GND
         R2 Device:R 33 1=+3V3 2=GND
         U3 MCU:CHIP CHIP VDD:power_in=+3V3 VSS:power_in=GND",
    );
    let Some(report) = review(&doc) else { return };
    let p = &report.power;
    for s in p {
        println!("{s:?}");
    }
    let at = |net: &str| p.iter().position(|s| s.net == net).unwrap();
    let (vin, prot, five, three) = (at("VIN"), at("VPROT"), at("+5V"), at("+3V3"));
    assert_eq!(p[vin].parent, None);
    assert_eq!(
        (p[prot].parent, p[prot].part.as_deref()),
        (Some(vin), Some("D1"))
    );
    assert_eq!((p[five].parent, p[three].parent), (Some(prot), Some(five)));
    assert!((p[three].amps - 0.1).abs() < 0.005 && (p[five].amps - 0.15).abs() < 0.008);
    assert!((p[vin].amps - 0.15).abs() < 0.01, "{}", p[vin].amps);
    // 6.6 V times 0.15 A, and 85 °C of room at 90 °C per watt.
    let (most, by) = p[five].limit.unwrap();
    assert!(
        by == LimitedBy::Heat && (most - 0.142).abs() < 0.01,
        "{most}"
    );
    assert!((p[five].heat.unwrap() - 1.0).abs() < 0.1);
    assert_eq!(p[three].takes[0].part, "R2");
    assert_eq!(p[three].unknown, ["U3"]);
}

#[test]
fn parts_are_ranked_by_how_far_their_tolerance_moves_a_net() {
    let doc = sheet(
        "V1 Simulation_SPICE:VDC 10 1=IN 2=GND
         R1 Device:R 1k 1=IN 2=OUT
         R2 Device:R 1k 1=OUT 2=GND field:Tolerance=5%
         R3 Device:R 1k 1=IN 2=GND",
    );
    let Some((bin, lib)) = worker_files() else {
        return;
    };
    let pool = WarmWorkerPool::spawn(&bin, Some(&lib), None, &[], Some(2)).unwrap();
    let done = AtomicUsize::new(0);
    let found = Bench {
        doc: &doc,
        opts: &DeckOptions::default(),
        analysis: &over(1e-5, 1e-3),
        pool: &pool,
        cancel: &AtomicBool::new(false),
    }
    .parts_that_matter("OUT", |_| {
        done.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();
    assert_eq!(done.into_inner(), 6, "two runs for each part");
    assert_eq!(found.measure, "average");
    assert!((found.nominal - 5.0).abs() < 1e-3, "{}", found.nominal);
    let order: Vec<_> = found.parts.iter().map(|p| &p.bar.reference[..]).collect();
    assert_eq!(order, ["R2", "R1", "R3"]);
    let spans: Vec<_> = found.parts.iter().map(|p| p.bar.span).collect();
    for (span, expected) in spans.iter().zip([0.2502, 0.05, 0.0]) {
        assert!((span - expected).abs() < 2e-3, "{spans:?}");
    }
    assert!((found.parts[0].tolerance_pct - 5.0).abs() < 1e-9);
}

/// What a finding proposes has to make that finding go away.
#[test]
fn proposed_values_settle_the_finding() {
    let cases = [
        ("regulator-setting", format!("{BUCK}\n R2 Device:R 33k 1=FB 2=GND")),
        (
            "led-current",
            "V1 Simulation_SPICE:VDC 12 1=VIN 2=GND
            R1 Device:R 100 1=VIN 2=A
            D1 Device:LED RED K=GND A=A"
                .to_string(),
        ),
        (
            "i2c-pull-up",
            format!(
                "{TWO_CHIPS}\n U2 x:HOST HOST VDD:power_in=+3V3 GND:power_in=GND SDA:bidirectional=SDA SCL:bidirectional=SCL
                R1 Device:R 470 1=SDA 2=+3V3
                R2 Device:R 4.7k 1=SCL 2=+3V3"
            ),
        ),
        (
            "crystal-load",
            "V1 Simulation_SPICE:VDC 5 1=VIN 2=GND
            Y1 Device:Crystal 16MHz_18pF 1=XI 2=XO
            C1 Device:C 10p 1=XI 2=GND
            C2 Device:C 10p 1=XO 2=GND"
                .to_string(),
        ),
    ];
    for (rule, lines) in cases {
        let Some(report) = review(&sheet(&lines)) else {
            return;
        };
        let before = found(&report, rule);
        assert_eq!(before.len(), 1, "{rule}: {:?}", report.findings);
        let remedy = &before[0].remedy;
        assert!(!remedy.is_empty(), "{rule} proposes nothing");
        let fixed: Vec<String> = lines
            .lines()
            .map(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                match remedy.iter().find(|c| words.first() == Some(&&c.part[..])) {
                    Some(c) => {
                        line.replacen(&format!(" {} ", words[2]), &format!(" {} ", c.value), 1)
                    }
                    None => line.to_string(),
                }
            })
            .collect();
        let after = review(&sheet(&fixed.join("\n"))).unwrap();
        assert!(
            found(&after, rule).is_empty(),
            "{rule} with {remedy:?}: {:?}",
            after.findings
        );
    }
}

fn goal(expression: &str, min: f64, max: f64) -> SpecAssertion {
    SpecAssertion {
        name: expression.to_string(),
        expression: expression.to_string(),
        min: Some(min),
        max: Some(max),
        unit: None,
        analysis: None,
    }
}

fn find(lines: &str, parts: &[&str], goals: &[SpecAssertion], fine: bool) -> Option<FoundValues> {
    let (bin, lib) = worker_files()?;
    let pool = WarmWorkerPool::spawn(&bin, Some(&lib), None, &[], Some(3)).unwrap();
    let parts: Vec<String> = parts.iter().map(ToString::to_string).collect();
    let found = Bench {
        doc: &sheet(lines),
        opts: &DeckOptions::default(),
        analysis: &over(1e-5, 1e-3),
        pool: &pool,
        cancel: &AtomicBool::new(false),
    }
    .find_values(
        &FindValues {
            parts: &parts,
            goals,
            fine_resistors: fine,
            ac: &AnalysisConfig::AcSmallSignal {
                sweep: AcSweepKind::Decade,
                points: 40,
                f_start_hz: 1.0,
                f_stop_hz: 1e7,
            },
        },
        |_| {},
    )
    .unwrap();
    Some(found)
}

const DIVIDER: &str = "V1 Simulation_SPICE:VDC 10 1=IN 2=GND
    R1 Device:R 10k 1=IN 2=OUT
    R2 Device:R 10k 1=OUT 2=GND
    C1 Device:C 1n 1=OUT 2=GND";

#[test]
fn values_are_found_for_one_part_and_for_several() {
    let Some(found) = find(
        DIVIDER,
        &["R1", "R2"],
        &[goal("avg(V(OUT))", 3.2, 3.4)],
        false,
    ) else {
        return;
    };
    let now = found.now.as_ref().unwrap();
    assert!(!now.meets && now.changes.is_empty(), "{now:?}");
    let watts = now.watts.unwrap();
    assert!((watts - 0.005).abs() < 1e-4, "{watts}");
    assert!(found.choices.iter().all(|c| c.meets), "{found:#?}");
    // One part is enough, and each of them could be it: 20k above, or 5.1k below.
    let single: Vec<_> = found
        .choices
        .iter()
        .take(2)
        .map(|c| format!("{} {}", c.changes[0].part, c.changes[0].value))
        .collect();
    assert!(single.contains(&"R1 20k".to_string()), "{single:?}");
    assert!(
        single.iter().any(|s| s == "R2 5.1k" || s == "R2 4.7k"),
        "{single:?}"
    );
    // Changing both leaves the current free, so there is something to choose from.
    let both: Vec<f64> = found
        .choices
        .iter()
        .filter(|c| c.changes.len() == 2)
        .filter_map(|c| c.watts)
        .collect();
    let (least, most) = both.iter().fold((f64::MAX, 0.0), |(a, b), w| {
        (f64::min(a, *w), f64::max(b, *w))
    });
    assert!(both.len() >= 2 && most > 3.0 * least, "{both:?}");
}

#[test]
fn several_goals_are_met_together() {
    // 2.5 V from 10 V, and a corner at 10 kHz.
    let goals = [
        goal("avg(V(OUT))", 2.45, 2.55),
        goal("bw(V(OUT))", 9_500.0, 10_500.0),
    ];
    let Some(found) = find(DIVIDER, &["R1", "R2", "C1"], &goals, true) else {
        return;
    };
    let best = &found.choices[0];
    assert!(best.meets, "{found:#?}");
    assert_eq!(best.results.len(), 2);
    assert!(found.runs < 400, "{} runs", found.runs);
}

#[test]
fn a_goal_out_of_reach_gives_the_closest_and_says_so() {
    let Some(found) = find(DIVIDER, &["R2"], &[goal("avg(V(OUT))", 11.0, 12.0)], false) else {
        return;
    };
    let best = &found.choices[0];
    assert!(!best.meets);
    let reached = best.results[0].measured.unwrap().max;
    assert!(reached > 9.8 && reached < 10.0, "{reached}");
}

/// Do something with a pool of simulators, if ngspice is here.
fn on_bench<T>(
    doc: &SchematicDocument,
    analysis: &AnalysisConfig,
    loads: &[ChipLoad],
    run: impl Fn(&Bench) -> Result<T, String>,
) -> Option<T> {
    let (bin, lib) = worker_files()?;
    let pool = WarmWorkerPool::spawn(&bin, Some(&lib), None, &[], Some(3)).unwrap();
    let opts = DeckOptions {
        virtual_bench: loads
            .iter()
            .cloned()
            .map(VirtualBenchElement::ChipLoad)
            .collect(),
        ..DeckOptions::default()
    };
    let bench = Bench {
        doc,
        opts: &opts,
        analysis,
        pool: &pool,
        cancel: &AtomicBool::new(false),
    };
    Some(run(&bench).unwrap())
}

fn load(part: &str, net: &str, amps: f64) -> ChipLoad {
    ChipLoad {
        part: part.to_string(),
        net: net.to_string(),
        amps,
    }
}

const BATTERY_BOARD: &str = "V1 Simulation_SPICE:VDC 5 1=VBAT 2=GND
    U1 Regulator_Linear:AMS1117-3.3 AMS1117-3.3 GND:power_in=GND VO:power_out=+3V3 VI:power_in=VBAT
    C1 Device:C 10u 1=VBAT 2=GND
    C2 Device:C 10u 1=+3V3 2=GND
    U2 MCU:Chip Chip VDD:power_in=+3V3 GND:power_in=GND
    U3 RF:Radio Radio VDD:power_in=+3V3 GND:power_in=GND";

#[test]
fn a_battery_lasts_as_long_as_its_modes_let_it() {
    let mode = |name: &str, seconds, loads: &[ChipLoad]| PowerMode {
        name: name.to_string(),
        seconds,
        loads: loads.to_vec(),
    };
    let modes = [
        mode("Sleep", 9.0, &[load("U2", "+3V3", 1e-3)]),
        mode(
            "Send",
            1.0,
            &[load("U2", "+3V3", 0.02), load("U3", "+3V3", 0.1)],
        ),
    ];
    // The radio draws 1 mA unless a mode says otherwise.
    let usual = [load("U2", "+3V3", 0.5), load("U3", "+3V3", 1e-3)];
    let Some(life) = on_bench(&sheet(BATTERY_BOARD), &over(1e-5, 1e-3), &usual, |b| {
        b.battery_life(&modes, 1.0, 0.0, None)
    }) else {
        return;
    };
    assert_eq!((&life.net[..], life.inputs.len()), ("VBAT", 1), "{life:#?}");
    let near = |a: f64, b: f64| (a - b).abs() < 0.03 * b;
    // The regulator takes 5 mA for itself.
    assert_eq!(life.regulators, [("U1".to_string(), Some(5e-3))]);
    assert!(near(life.modes[0].amps, 0.007), "{life:#?}");
    assert!(near(life.modes[1].amps, 0.125), "{life:#?}");
    assert!(near(life.modes[1].share, 0.665), "{life:#?}");
    assert!(near(life.hours, 1.0 / 0.0188), "{life:#?}");
}

#[test]
fn supplies_come_up_in_order() {
    let doc = sheet(
        "V1 Simulation_SPICE:VDC 5 1=VBUS 2=GND
        R1 Device:R 100 1=VBUS 2=VCORE
        C1 Device:C 1u 1=VCORE 2=GND
        U1 MCU:Chip Chip VDD:power_in=VBUS VCORE:power_in=VCORE GND:power_in=GND",
    );
    let Some(up) = on_bench(&doc, &over(2e-6, 2e-3), &[], |b| b.power_up(1e-4, 200)) else {
        return;
    };
    let ready: Vec<_> = up
        .supplies
        .iter()
        .map(|s| (&s.net[..], s.ready_s.unwrap()))
        .collect();
    assert_eq!([ready[0].0, ready[1].0], ["VBUS", "VCORE"], "{ready:?}");
    assert!((ready[0].1 - 9e-5).abs() < 1e-5, "{ready:?}");
    // One time constant is 100 us: 90 % takes 2.3 of them after the ramp's middle.
    assert!((ready[1].1 - 2.8e-4).abs() < 3e-5, "{ready:?}");
    assert_eq!(up.chips.len(), 1, "{:?}", up.chips);
    assert!(
        (up.chips[0].apart_s - 1.9e-4).abs() < 4e-5,
        "{:?}",
        up.chips
    );
    // The capacitor charges through 100 ohms, at under 50 mA.
    let peak = up.supplies[0].peak_amps.unwrap();
    assert!(peak > 0.02 && peak < 0.05, "{peak}");
    assert_eq!(up.x.len(), up.supplies[0].ys.len());
}

fn abused<'a>(all: &'a [AbuseResult], test: Abuse, net: &str) -> &'a AbuseResult {
    all.iter()
        .find(|r| r.test == test && r.net == net)
        .unwrap_or_else(|| panic!("{test:?} on {net}: {all:#?}"))
}

#[test]
fn a_bad_day_hurts_what_is_not_protected() {
    let bare = "V1 Simulation_SPICE:VDC 5 1=VIN 2=GND
        C1 Device:C 10u 1=VIN 2=GND
        U1 MCU:Chip Chip VDD:power_in=VIN GND:power_in=GND IO:bidirectional=IO1
        R9 Device:R 10k 1=IO1 2=GND
        J1 Connector:Conn_01x02 Conn 1=IO1 2=GND";
    let Some(all) = on_bench(&sheet(bare), &over(1e-5, 1e-3), &[], |b| b.abuse(|_, _| {})) else {
        return;
    };
    let reversed = abused(&all, Abuse::Reversed, "VIN");
    assert_eq!(reversed.outcome, AbuseOutcome::Hurt, "{reversed:#?}");
    assert!(reversed
        .details
        .iter()
        .any(|(p, _)| p.as_deref() == Some("U1")));
    let stat = abused(&all, Abuse::Static, "IO1");
    assert_eq!(stat.outcome, AbuseOutcome::Hurt, "{stat:#?}");
    abused(&all, Abuse::PluggedIn, "VIN");

    // A diode in the way of a reversed supply, and a capacitor that swallows the static.
    let safe = "V1 Simulation_SPICE:VDC 5 1=VIN 2=GND
        D1 Device:D 1N5819 K=VSAFE A=VIN
        C1 Device:C 10u 1=VSAFE 2=GND
        U1 MCU:Chip Chip VDD:power_in=VSAFE GND:power_in=GND IO:bidirectional=IO1
        R9 Device:R 10k 1=IO1 2=GND
        C9 Device:C 100n 1=IO1 2=GND
        J1 Connector:Conn_01x02 Conn 1=IO1 2=GND";
    let all = on_bench(
        &sheet(safe),
        &over(1e-5, 1e-3),
        &[load("U1", "VSAFE", 0.01)],
        |b| b.abuse(|_, _| {}),
    )
    .unwrap();
    let reversed = abused(&all, Abuse::Reversed, "VIN");
    assert_eq!(reversed.outcome, AbuseOutcome::Fine, "{reversed:#?}");
    let stat = abused(&all, Abuse::Static, "IO1");
    assert_eq!(stat.outcome, AbuseOutcome::Fine, "{stat:#?}");

    // A surge protector is not simulated, which is no reason to call its net unprotected.
    let guarded = format!("{bare}\nD5 Device:D_TVS SMAJ5.0A 1=IO1 2=GND");
    let all = on_bench(&sheet(&guarded), &over(1e-5, 1e-3), &[], |b| {
        b.abuse(|_, _| {})
    })
    .unwrap();
    let stat = abused(&all, Abuse::Static, "IO1");
    assert_eq!(stat.outcome, AbuseOutcome::Fine, "{stat:#?}");
    assert_eq!(stat.details[0].0.as_deref(), Some("D5"), "{stat:#?}");

    let all = on_bench(&sheet(BATTERY_BOARD), &over(1e-5, 1e-3), &[], |b| {
        b.abuse(|_, _| {})
    })
    .unwrap();
    let short = abused(&all, Abuse::Shorted, "+3V3");
    assert!(
        short.details.iter().any(|(_, t)| t.contains("stay up")),
        "{short:#?}"
    );
}

const ROUGH_DIVIDER: &str = "V1 Simulation_SPICE:VDC 10 1=IN 2=GND
     R1 Device:R 1k 1=IN 2=OUT
     R2 Device:R 1k 1=OUT 2=GND field:Tolerance=5%
     R3 Device:R 1k 1=IN 2=GND";

fn yield_of(lines: &str, q: &YieldQuestion) -> Option<(YieldReport, Vec<YieldStep>)> {
    let steps = std::sync::Mutex::new(Vec::new());
    let report = on_bench(&sheet(lines), &over(1e-5, 1e-3), &[], |b| {
        b.yield_of(q, |s| steps.lock().unwrap().push(s))
    })?;
    Some((report, steps.into_inner().unwrap()))
}

#[test]
fn the_yield_of_a_divider_is_what_its_formula_says() {
    // Brute force over the formula, with the same parts.
    let mut rng = probio_sim::DeterministicRng::new(7);
    let mut part = || loop {
        let z = rng.next_normal();
        if z.abs() <= 3.0 {
            break z / 3.0;
        }
    };
    let n = 400_000_u32;
    let out = |a: f64, b: f64| 10.0 * (1.0 + 0.05 * b) / (2.0 + 0.01 * a + 0.05 * b);
    let fails = (0..n)
        .filter(|_| (out(part(), part()) - 5.0).abs() > 0.1)
        .count();
    let want = f64::from(u32::try_from(fails).unwrap()) / f64::from(n);

    let ask = |tolerances: &[(&str, f64)]| YieldQuestion {
        net: "OUT".into(),
        measure: Measure::Avg,
        allow_pct: Some(2.0),
        tolerances: tolerances
            .iter()
            .map(|(k, v)| ((*k).to_string(), *v))
            .collect(),
        ..YieldQuestion::default()
    };
    let Some((r, steps)) = yield_of(ROUGH_DIVIDER, &ask(&[])) else {
        return;
    };
    let s = &r.study;
    println!(
        "{want}: {:?} {} {} {}",
        s.odds, s.headline, s.because, s.todo
    );
    assert!((s.nominal - 5.0).abs() < 1e-6 && s.explained > 0.999 && s.unsolved == 0);
    assert!(s.odds.low <= want && want <= s.odds.high);
    assert!((s.odds.likely / want).ln().abs() < 0.5);
    assert!(s.blame[0].reference == "R2" && (s.blame[0].share - 25.0 / 26.0).abs() < 0.01);
    assert!((s.worst[0] - out(1.0, -1.0)).abs() < 1e-6);
    assert!((s.worst[1] - out(-1.0, 1.0)).abs() < 1e-6);
    assert_eq!(s.idle, ["R3"]);
    assert_eq!(r.assumed, ["R1", "R3"]);
    assert_eq!(s.fixes.last().unwrap().parts, [("R2".to_string(), 0.01)]);
    // Every run is reported once, and only production boards show their result.
    assert_eq!(steps.len(), s.runs);
    assert_eq!(steps.iter().filter(|p| p.sample.is_some()).count(), 36);
    assert!(r.waves.len() == 24 && r.waves.iter().all(|w| w.len() == r.waves_x.len()));

    // Trying what it suggests keeps the promise.
    let (tried, _) = yield_of(ROUGH_DIVIDER, &ask(&[("R2", 1.0)])).unwrap();
    assert_eq!(tried.study.headline, "No board fails");
    assert_eq!(tried.study.verdict, LoopVerdict::Good);

    // One limit, and the other side is free.
    let one = YieldQuestion {
        net: "OUT".into(),
        measure: Measure::Avg,
        low: Some(4.9),
        ..YieldQuestion::default()
    };
    let (half, _) = yield_of(ROUGH_DIVIDER, &one).unwrap();
    let odds = half.study.odds;
    assert!((odds.likely / want * 2.0).ln().abs() < 0.6, "{odds:?}");
    let json = serde_json::to_value(&half).unwrap();
    assert!(json["limits"]["high"].is_null() && json["limits"]["low"] == 4.9);
}

#[test]
fn questions_about_yield_that_make_no_sense_are_refused() {
    let base = YieldQuestion {
        net: "OUT".into(),
        ..YieldQuestion::default()
    };
    let refused = |q: YieldQuestion| {
        let doc = sheet(ROUGH_DIVIDER);
        let (bin, lib) = worker_files()?;
        let pool = WarmWorkerPool::spawn(&bin, Some(&lib), None, &[], Some(2)).unwrap();
        Bench {
            doc: &doc,
            opts: &DeckOptions::default(),
            analysis: &over(1e-5, 1e-3),
            pool: &pool,
            cancel: &AtomicBool::new(false),
        }
        .yield_of(&q, |_| {})
        .err()
    };
    if worker_files().is_none() {
        return;
    }
    for (q, says) in [
        (
            YieldQuestion {
                net: "NOWHERE".into(),
                ..base.clone()
            },
            "no net called NOWHERE",
        ),
        (
            YieldQuestion {
                net: "GND".into(),
                ..base.clone()
            },
            "GND was not simulated",
        ),
        (
            YieldQuestion {
                low: Some(5.0),
                high: Some(4.0),
                ..base.clone()
            },
            "below the highest",
        ),
        (
            YieldQuestion {
                allow_pct: Some(-1.0),
                ..base.clone()
            },
            "more than 0 %",
        ),
        (
            YieldQuestion {
                tolerances: [("R99".to_string(), 1.0)].into(),
                ..base.clone()
            },
            "R99 is not a part",
        ),
        (
            YieldQuestion {
                tolerances: [("R1".to_string(), 200.0)].into(),
                ..base
            },
            "from 0 to 90 %",
        ),
    ] {
        let e = refused(q).unwrap();
        assert!(e.contains(says), "{e}");
    }
}
