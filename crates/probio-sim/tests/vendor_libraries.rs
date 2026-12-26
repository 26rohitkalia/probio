//! Model libraries in the dialects of other simulators, translated and solved by ngspice. The
//! expected values come from the definitions in reference manuals, not from a simulator.

#![allow(clippy::cast_precision_loss, clippy::format_push_string)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use probio_core::signal::SignalDatabase;
use probio_kicad::parse_kicad_sch_str;
use probio_sim::vendor::{Library, LibraryError};
use probio_sim::{
    build_spice_deck, discover_environment, sanitize_spice_deck, AnalysisConfig, DeckOptions,
    GeneratedDeck, SanitizePolicy, WarmWorkerClient,
};

fn worker() -> Option<WarmWorkerClient> {
    let lib = discover_environment().libngspice_path?;
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let name = format!("probio-sim-worker{}", std::env::consts::EXE_SUFFIX);
    let binary = ["debug", "release"]
        .map(|p| target.join(p).join(&name))
        .into_iter()
        .find(|p| p.is_file())?;
    WarmWorkerClient::spawn(binary, Some(lib)).ok()
}

/// A folder of its own, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("probio-lib-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, text: impl AsRef<[u8]>) {
        std::fs::write(self.0.join(name), text).unwrap();
    }

    fn policy(&self) -> SanitizePolicy {
        SanitizePolicy {
            allowed_roots: vec![self.0.clone()],
            project_dir: Some(self.0.clone()),
            allow_osdi: false,
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Solves a circuit with one library, as a deck that includes it.
fn solve(
    worker: &mut WarmWorkerClient,
    name: &str,
    library: &str,
    circuit: &str,
) -> SignalDatabase {
    let folder = Folder::new(name);
    folder.write("parts.lib", library);
    let deck = format!("* {name}\n.include \"parts.lib\"\n{circuit}\n.end\n");
    let clean = sanitize_spice_deck(&deck, &folder.policy()).unwrap_or_else(|e| panic!("{e}"));
    assert!(!clean.contains(".include"), "{clean}");
    worker
        .run_deck(&clean, name)
        .unwrap_or_else(|e| panic!("{e}\n{clean}"))
        .0
}

fn last(db: &SignalDatabase, node: &str) -> f64 {
    *db.plots[0].trace_real(node).unwrap().last().unwrap()
}

fn at(db: &SignalDatabase, node: &str, time: f64) -> f64 {
    let plot = &db.plots[0];
    let y = plot.trace_real(node).unwrap();
    let i = plot.x.partition_point(|t| *t < time).clamp(1, y.len() - 1);
    let share = (time - plot.x[i - 1]) / (plot.x[i] - plot.x[i - 1]);
    y[i - 1] + (y[i] - y[i - 1]) * share
}

/// Times at which a signal passes a level upwards or downwards.
fn crossings(db: &SignalDatabase, node: &str, level: f64, up: bool) -> Vec<f64> {
    let plot = &db.plots[0];
    let y = plot.trace_real(node).unwrap();
    (1..y.len())
        .filter(|&i| {
            if up {
                y[i - 1] < level && y[i] >= level
            } else {
                y[i - 1] > level && y[i] <= level
            }
        })
        .map(|i| {
            let share = (level - y[i - 1]) / (y[i] - y[i - 1]);
            plot.x[i - 1] + (plot.x[i] - plot.x[i - 1]) * share
        })
        .collect()
}

#[test]
fn functions_have_the_value_that_the_manual_gives_them() {
    let Some(mut worker) = worker() else { return };
    let cases: [(&str, f64); 30] = [
        ("LIMIT(8,0,6)", 6.0),
        ("LIMIT(-8,0,6)", 0.0),
        ("PWR(-2,3)", 8.0),
        ("PWRS(-2,3)", -8.0),
        ("PWR(-2,2)", 4.0),
        ("(-2)**3", -8.0),
        ("2**0.5", std::f64::consts::SQRT_2),
        ("STP(1)", 1.0),
        ("STP(-1)", 0.0),
        ("LOG(10)", std::f64::consts::LN_10),
        ("LOG10(100)", 2.0),
        ("EXP(1)", std::f64::consts::E),
        ("ARCTAN(1)", std::f64::consts::FRAC_PI_4),
        ("ATAN(1)", std::f64::consts::FRAC_PI_4),
        ("ATAN2(1,-1)", 3.0 * std::f64::consts::FRAC_PI_4),
        ("SGN(-3)", -1.0),
        ("ABS(-2)", 2.0),
        ("SQRT(4)", 2.0),
        ("MIN(1,2)", 1.0),
        ("MAX(1,2)", 2.0),
        ("IF(1>0,2,3)", 2.0),
        ("IF(1>2,2,3)", 3.0),
        ("IF(1>0 & 2<1,2,3)", 3.0),
        ("IF(1>0 | 2<1,2,3)", 2.0),
        ("TABLE(1.5,1,10,2,20)", 15.0),
        ("TABLE(9,1,10,2,20)", 20.0),
        ("TABLE(-9,1,10,2,20)", 10.0),
        ("TANH(1)", 0.761_594_155_955_764_9),
        ("1.5kohm/1k", 1.5),
        ("1MEG*1M", 1000.0),
    ];
    let (mut library, mut circuit) = (String::new(), String::new());
    for (i, (expression, _)) in cases.iter().enumerate() {
        library += &format!(
            ".SUBCKT F{i} P S\n.PARAM Q={{{expression}}}\nV1 P 0 {{Q}}\nE1 S 0 VALUE={{{expression}}}\n.ENDS\n"
        );
        circuit += &format!("X{i} p{i} s{i} F{i}\nRP{i} p{i} 0 1k\nRS{i} s{i} 0 1k\n");
    }
    circuit += ".op";
    let db = solve(&mut worker, "functions", &library, &circuit);
    for (i, (expression, expected)) in cases.iter().enumerate() {
        for (node, place) in [(format!("p{i}"), "parameter"), (format!("s{i}"), "source")] {
            let found = last(&db, &node);
            assert!(
                (found - expected).abs() <= 1e-4 * expected.abs().max(1.0),
                "{expression} as a {place}: {found}, not {expected}"
            );
        }
    }
}

#[test]
fn elements_of_the_dialect_work() {
    let Some(mut worker) = worker() else { return };
    let library = "\
.SUBCKT SENSE A OUT PARAMS: GAIN=2
R1 A M 1k
R2 M 0 1k
E1 OUT 0 VALUE = { GAIN*V(M) + 1k*I(V9) }
V9 M N 0
R3 N 0 1k
.ENDS
.SUBCKT TAB IN OUT
E1 OUT 0 TABLE {V(IN)} = (0,0) (1,10) (2,12)
.ENDS
.SUBCKT POLYS IN OUT
E1 OUT 0 POLY(1) (IN,0) 1 2 3
.ENDS
.SUBCKT SWI C OUT
V1 S 0 5
S1 S OUT C 0 SMOD
.MODEL SMOD VSWITCH(RON=1 ROFF=1E9 VON=2 VOFF=1)
.ENDS
.MODEL BASE NPN(IS=1E-15 BF=200)
.MODEL WEAK AKO:BASE NPN(BF=50)
.SUBCKT STAGE C B
Q1 C B 0 WEAK
.ENDS
";
    let circuit = "\
V1 one 0 1
V2 half 0 0.5
V3 three 0 3
V5 five 0 5
X1 one sense SENSE PARAMS: GAIN=4
X2 half tab TAB
X3 three tab2 TAB
X4 three poly POLYS
X5 three on SWI
X6 half off SWI
R5 on 0 1k
R6 off 0 1k
RB five b 1MEG
RC five c 10k
X7 c b STAGE
RL1 sense 0 1k
RL2 tab 0 1k
RL3 tab2 0 1k
RL4 poly 0 1k
.op";
    let db = solve(&mut worker, "elements", library, circuit);
    // 1 k into two times 1 k in parallel: a third of a volt, and a third of a milliampere.
    assert!((last(&db, "sense") - (4.0 / 3.0 + 1.0 / 3.0)).abs() < 1e-3);
    assert!((last(&db, "tab") - 5.0).abs() < 1e-3);
    assert!((last(&db, "tab2") - 12.0).abs() < 1e-3, "held at its end");
    assert!((last(&db, "poly") - 34.0).abs() < 1e-3);
    assert!((last(&db, "on") - 5.0 * 1000.0 / 1001.0).abs() < 1e-3);
    assert!(last(&db, "off").abs() < 1e-3);
    // 4.4 uA into the base, 50 times that in the collector.
    let beta = (5.0 - last(&db, "c")) / 10e3 / ((5.0 - last(&db, "b")) / 1e6);
    assert!((beta - 50.0).abs() < 0.5, "current gain {beta}");
}

#[test]
fn a_transfer_function_filters() {
    let Some(mut worker) = worker() else { return };
    let library = ".SUBCKT LP IN OUT\nE1 OUT 0 LAPLACE {V(IN)} = {1/(1+159.155U*S)}\n.ENDS\n";
    let circuit = "V1 in 0 dc 0 ac 1\nX1 in out LP\nR1 out 0 1k\n.ac dec 10 100 100k";
    let db = solve(&mut worker, "laplace", library, circuit);
    let (x, y) = (&db.plots[0].x, db.plots[0].trace_real("out").unwrap());
    let corner = x.iter().position(|f| (f - 1000.0).abs() < 1.0).unwrap();
    assert!(
        (y[corner] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-3,
        "{}",
        y[corner]
    );
}

const GATES: &str = "\
.SUBCKT 7400 A B Y
+ OPTIONAL: DPWR=$G_DPWR DGND=$G_DGND
+ PARAMS: MNTYMXDLY=0 IO_LEVEL=0
U1 NAND(2) DPWR DGND
+ A B Y
+ DLY IO_STD MNTYMXDLY={MNTYMXDLY} IO_LEVEL={IO_LEVEL}
.MODEL DLY UGATE (TPLHTY=11NS TPLHMX=22NS TPHLTY=7NS TPHLMX=15NS)
.ENDS
.SUBCKT HC04 A Y
+ OPTIONAL: DPWR=$G_DPWR DGND=$G_DGND
+ PARAMS: MNTYMXDLY=0 IO_LEVEL=0
U1 INV DPWR DGND A Y DHC IO_HC MNTYMXDLY={MNTYMXDLY} IO_LEVEL={IO_LEVEL}
.MODEL DHC UGATE (TPLHTY=20NS TPHLTY=20NS)
.ENDS
.SUBCKT HC74 PREBAR CLRBAR CLK D Q QBAR
+ OPTIONAL: DPWR=$G_DPWR DGND=$G_DGND
U1 DFF(1) DPWR DGND PREBAR CLRBAR CLK D Q QBAR DFFD IO_HC
.MODEL DFFD UEFF (TPCLKQLHTY=30NS TPCLKQHLTY=30NS TPPCQLHTY=30NS TPPCQHLTY=30NS)
.ENDS
.SUBCKT MUX A B S Y
+ OPTIONAL: DPWR=$G_DPWR DGND=$G_DGND
U1 LOGICEXP(3,1) DPWR DGND
+ A B S Y0
+ D0_GATE IO_HC
+ LOGIC:
+  Y0 = { (A & ~S) | (B & S) }
U2 PINDLY(1,0,0) DPWR DGND
+ Y0 Y IO_HC
+ PINDLY:
+  Y = { DELAY(-1,40NS,-1) }
.MODEL D0_GATE UGATE ()
.ENDS
";

#[test]
fn a_nand_follows_its_truth_table_and_delays() {
    let Some(mut worker) = worker() else { return };
    let circuit = "\
V1 a 0 PULSE(0 4 1u 1n 1n 1u 2u)
V2 b 0 PULSE(0 4 2u 1n 1n 2u 4u)
X1 a b y 7400
R1 y 0 100k
.tran 1n 4.9u";
    let db = solve(&mut worker, "nand", GATES, circuit);
    // a: high in 1-2, 3-4. b: high in 2-4.
    for (time, high) in [
        (0.8e-6, true),
        (1.5e-6, true),
        (2.5e-6, true),
        (3.5e-6, false),
        (4.5e-6, true),
    ] {
        let y = at(&db, "y", time);
        assert!(if high { y > 3.0 } else { y < 0.5 }, "{y} V at {time}");
    }
    let falls = crossings(&db, "y", 1.4, false);
    let fall = falls.iter().find(|t| **t > 3e-6).unwrap() - 3e-6;
    let rise = crossings(&db, "y", 1.4, true)
        .iter()
        .find(|t| **t > 4e-6)
        .unwrap()
        - 4e-6;
    assert!((5e-9..14e-9).contains(&fall), "fell after {fall}");
    assert!((9e-9..19e-9).contains(&rise), "rose after {rise}");
}

#[test]
fn parts_with_different_supplies_share_a_circuit() {
    let Some(mut worker) = worker() else { return };
    let circuit = "\
V5 vcc 0 5
V3 vdd 0 3.3
V1 in 0 2.2
X1 in y5 vcc 0 HC04_allpins
X2 in y3 vdd 0 HC04_allpins
R1 y5 0 1MEG
R2 y3 0 1MEG
.tran 10n 1u";
    let db = solve(&mut worker, "supplies", GATES, circuit);
    // 2.2 V is below half of 5 V and above half of 3.3 V.
    assert!((last(&db, "y5") - 5.0).abs() < 0.05, "{}", last(&db, "y5"));
    assert!(last(&db, "y3").abs() < 0.05, "{}", last(&db, "y3"));
}

#[test]
fn a_flip_flop_halves_its_clock_and_keeps_its_state() {
    let Some(mut worker) = worker() else { return };
    let circuit = "\
V5 vcc 0 5
VR clr 0 PULSE(0 5 200n 1n 1n 1)
VC clk 0 PULSE(0 5 1u 1n 1n 500n 1u)
X1 vcc clr clk qb q qb vcc 0 HC74_allpins
R1 q 0 1MEG
.tran 5n 8.9u";
    let db = solve(&mut worker, "divider", GATES, circuit);
    assert!(at(&db, "q", 0.9e-6) < 0.1, "cleared at the start");
    for (n, high) in [true, false, true, false, true, false, true]
        .into_iter()
        .enumerate()
    {
        let q = at(&db, "q", (1.6 + n as f64) * 1e-6);
        assert!(if high { q > 4.9 } else { q < 0.1 }, "clock {n}: {q}");
    }
}

#[test]
fn an_odd_ring_of_gates_oscillates_with_its_delays() {
    let Some(mut worker) = worker() else { return };
    let circuit = "\
VS vcc 0 PULSE(0 5 10n 1n 1n 1)
VE en 0 PULSE(0 5 300n 1n 1n 1)
X0 en c a vcc 0 7400_allpins
X1 a b vcc 0 HC04_allpins
X2 b c vcc 0 HC04_allpins
.tran 1n 3u";
    let db = solve(&mut worker, "ring", GATES, circuit);
    let rises = crossings(&db, "c", 2.5, true);
    let rises: Vec<f64> = rises.into_iter().filter(|t| *t > 1e-6).collect();
    assert!(rises.len() > 5, "{rises:?}");
    let period = (rises[5] - rises[0]) / 5.0;
    // Once around with each edge: 11 + 7 + 4 * 20 ns, and the edges themselves.
    assert!((98e-9..140e-9).contains(&period), "{period}");
}

#[test]
fn logic_expressions_and_pin_delays_work() {
    let Some(mut worker) = worker() else { return };
    let circuit = "\
VA a 0 5
VB b 0 0
VS s 0 PULSE(0 5 1u 1n 1n 1u)
X1 a b s y MUX
R1 y 0 1MEG
.tran 1n 3u";
    let db = solve(&mut worker, "mux", GATES, circuit);
    assert!(at(&db, "y", 0.9e-6) > 4.9);
    assert!(at(&db, "y", 1.9e-6) < 0.1);
    assert!(at(&db, "y", 2.9e-6) > 4.9);
    let fall = crossings(&db, "y", 2.5, false)[0] - 1e-6;
    assert!((38e-9..48e-9).contains(&fall), "{fall}");
}

#[test]
fn commands_in_a_library_never_run() {
    let folder = Folder::new("hostile");
    let mark = folder.0.join("ran");
    let library = format!(
        ".control\nshell touch {0}\n.endc\n.SUBCKT H A B\nR1 A B 1k\n.control\nshell touch {0}\n.endc\n.ENDS\n",
        mark.display()
    );
    folder.write("parts.lib", &library);
    let deck = "* h\nV1 a 0 1\nX1 a 0 H\n.include \"parts.lib\"\n.op\n.end\n";
    if let Ok(clean) = sanitize_spice_deck(deck, &folder.policy()) {
        for word in [".control", "shell", ".include"] {
            assert!(!clean.contains(word), "{clean}");
        }
    }
    if let Some(mut worker) = worker() {
        worker.set_include_policy(Some(folder.0.clone()), vec![folder.0.clone()]);
        let _ = worker.run_deck(deck, "hostile");
    }
    assert!(!mark.exists(), "a library ran a command");
}

#[test]
fn a_library_reads_only_files_it_may() {
    let (folder, outside) = (Folder::new("inside"), Folder::new("outside"));
    outside.write("secret.lib", ".SUBCKT SECRET A\nR1 A 0 1\n.ENDS\n");
    folder.write(
        "parts.lib",
        format!(".include \"{}\"\n", outside.0.join("secret.lib").display()),
    );
    folder.write(
        "loop.lib",
        ".include \"loop.lib\"\n.SUBCKT A B\nR1 B 0 1\n.ENDS\n",
    );
    for file in ["parts.lib", "loop.lib"] {
        let deck = format!("* t\nX1 a SECRET\n.include \"{file}\"\n.op\n.end\n");
        assert!(
            sanitize_spice_deck(&deck, &folder.policy()).is_err(),
            "{file}"
        );
    }
}

fn open(folder: &Folder, text: impl AsRef<[u8]>) -> Result<Library, LibraryError> {
    folder.write("parts.lib", text);
    Library::open(&folder.0.join("parts.lib"), None, &|_| true)
}

#[test]
fn what_cannot_be_simulated_is_refused_with_its_line() {
    let folder = Folder::new("refused");
    let encrypted = open(
        &folder,
        "* TPS\n$CDNENCSTART\n8a7f6d5c4b3a29180716253443526170\n$CDNENCFINISH\n",
    );
    assert!(
        matches!(encrypted, Err(LibraryError::Encrypted { .. })),
        "{encrypted:?}"
    );

    let library = open(
        &folder,
        "\
.SUBCKT MEM A B
U1 RAM(8,8) DPWR DGND A B DM IO_STD
.ENDS
.SUBCKT NEEDS A
R1 A 0 {VCC*2}
.ENDS
.SUBCKT OUTER A PARAMS: X=1
X1 A INNER
.ENDS
.SUBCKT GOOD A B
R1 A B 1k
.ENDS
",
    )
    .unwrap();
    let memory = library.part("MEM").unwrap_err().to_string();
    assert!(memory.contains("RAM") && memory.contains('2'), "{memory}");
    let unset = library.part("NEEDS").unwrap_err().to_string();
    assert!(unset.contains("`VCC`"), "{unset}");
    let inner = library.part("OUTER").unwrap_err().to_string();
    assert!(inner.contains("INNER"), "{inner}");
    assert!(
        library.part("GOOD").is_ok(),
        "one bad part does not spoil the others"
    );
}

/// Name and net of each pin of a symbol.
type Pins<'a> = &'a [(&'a str, &'a str)];

/// A divider from `VIN` with a part of `parts.lib` from its middle to ground.
fn board(symbol_pins: Pins, fields: &str) -> String {
    let (mut pins, mut labels) = (String::new(), String::new());
    for (k, (name, net)) in symbol_pins.iter().enumerate() {
        let (y, number) = (5.08 * k as f64, k + 1);
        pins += &format!(
            "(pin passive line (at 0 -{y} 0) (length 0) (name \"{name}\") (number \"{number}\"))"
        );
        labels += &format!(
            "(global_label \"{net}\" (at 101.6 {} 0) (uuid \"u{k}\"))\n",
            50.8 + y
        );
    }
    format!(
        r#"(kicad_sch (version 20231120)
(lib_symbols
(symbol "Device:R" (symbol "R_1_1" (pin passive line (at 0 0 0) (length 0) (name "~") (number "1")) (pin passive line (at 0 -5.08 0) (length 0) (name "~") (number "2"))))
(symbol "Simulation_SPICE:VDC" (symbol "VDC_1_1" (pin passive line (at 0 0 0) (length 0) (name "+") (number "1")) (pin passive line (at 0 -5.08 0) (length 0) (name "-") (number "2"))))
(symbol "X:U" (symbol "U_1_1" {pins})))
(symbol (lib_id "Simulation_SPICE:VDC") (at 25.4 50.8 0) (unit 1) (uuid "a") (property "Reference" "V1") (property "Value" "10"))
(global_label "VIN" (at 25.4 50.8 0) (uuid "a1")) (global_label "GND" (at 25.4 55.88 0) (uuid "a2"))
(symbol (lib_id "Device:R") (at 50.8 50.8 0) (unit 1) (uuid "b") (property "Reference" "R1") (property "Value" "1k"))
(global_label "VIN" (at 50.8 50.8 0) (uuid "b1")) (global_label "MID" (at 50.8 55.88 0) (uuid "b2"))
(symbol (lib_id "X:U") (at 101.6 50.8 0) (unit 1) (uuid "c") (property "Reference" "U1") (property "Value" "PART") {fields})
{labels})"#
    )
}

fn deck_with(folder: &Folder, sheet: &str) -> GeneratedDeck {
    let doc = parse_kicad_sch_str(sheet, &folder.0.join("board.kicad_sch")).unwrap();
    let options = DeckOptions {
        sanitize_policy: folder.policy(),
        ..DeckOptions::default()
    };
    build_spice_deck(&doc, &AnalysisConfig::OperatingPoint, &options).unwrap()
}

#[test]
fn a_symbol_uses_its_library_by_its_pin_assignment() {
    let folder = Folder::new("symbol");
    // From TOP to LOW 1 k by default; the pin AUX only leads to TOP through 1 M.
    folder.write(
        "parts.lib",
        ".SUBCKT PART LOW AUX TOP PARAMS: OHMS=1k\nR1 TOP LOW {OHMS}\nR2 AUX TOP 1MEG\n.ENDS\n",
    );
    let file = r#"(property "Sim.Library" "parts.lib") (property "Sim.Name" "PART") (property "Sim.Device" "SUBCKT")"#;
    let nets = [("A", "MID"), ("B", "GND"), ("C", "GND")];
    let by_name = [("TOP", "MID"), ("LOW", "GND"), ("AUX", "GND")];
    let assigned = format!(r#"{file} (property "Sim.Pins" "1=TOP 2=LOW 3=AUX")"#);
    let by_place = format!(r#"{file} (property "Sim.Pins" "1=3 2=1 3=2")"#);
    let with_value = format!(r#"{assigned} (property "Sim.Params" "OHMS=4k")"#);
    let cases: [(Pins, &str, f64); 4] = [
        (&nets, &assigned, 5.0),
        (&nets, &by_place, 5.0),
        (&nets, &with_value, 8.0),
        (&by_name, file, 5.0),
    ];
    let mut worker = worker();
    for (pins, fields, volts) in cases {
        let deck = deck_with(&folder, &board(pins, fields));
        assert!(deck.model_notes.is_empty(), "{:?}", deck.model_notes);
        let Some(worker) = worker.as_mut() else {
            continue;
        };
        let (db, ..) = worker.run_deck(&deck.spice_deck, "symbol").unwrap();
        let mid = last(&db, &deck.net_map["MID"]);
        assert!(
            (mid - volts).abs() < 0.02,
            "{fields}: {mid} V\n{}",
            deck.spice_deck
        );
    }
}

#[test]
fn a_gate_on_a_sheet_takes_its_supply_from_its_pins() {
    let folder = Folder::new("gate");
    folder.write("parts.lib", GATES);
    let fields = r#"(property "Sim.Library" "parts.lib") (property "Sim.Name" "HC04") (property "Sim.Device" "SUBCKT") (property "Sim.Pins" "1=A 2=Y 3=DPWR 4=DGND")"#;
    // Its input is low, so its output is at its supply of 10 V, and no current flows in R1.
    let pins = [("I", "GND"), ("O", "MID"), ("VCC", "VIN"), ("GND", "GND")];
    let deck = deck_with(&folder, &board(&pins, fields));
    assert!(deck.model_notes.is_empty(), "{:?}", deck.model_notes);
    let Some(mut worker) = worker() else { return };
    let (db, ..) = worker.run_deck(&deck.spice_deck, "gate").unwrap();
    let mid = last(&db, &deck.net_map["MID"]);
    assert!((mid - 10.0).abs() < 0.01, "{mid}");
    let low = [("I", "VIN"), ("O", "MID"), ("VCC", "VIN"), ("GND", "GND")];
    let deck = deck_with(&folder, &board(&low, fields));
    let (db, ..) = worker.run_deck(&deck.spice_deck, "gate").unwrap();
    // 40 ohms against 1 k from 10 V.
    let mid = last(&db, &deck.net_map["MID"]);
    assert!((mid - 10.0 * 40.0 / 1040.0).abs() < 0.02, "{mid}");
}

#[test]
fn a_part_that_cannot_be_translated_is_left_out_with_the_reason() {
    let folder = Folder::new("left-out");
    folder.write(
        "parts.lib",
        ".SUBCKT PART A B\nU1 RAM(8,8) DPWR DGND A B DM IO_STD\n.ENDS\n",
    );
    let nets = [("A", "MID"), ("B", "GND")];
    for (name, reason) in [("PART", "RAM"), ("OTHER", "not in parts.lib")] {
        let fields = format!(
            r#"(property "Sim.Library" "parts.lib") (property "Sim.Name" "{name}") (property "Sim.Device" "SUBCKT")"#
        );
        let deck = deck_with(&folder, &board(&nets, &fields));
        assert!(
            deck.model_notes
                .iter()
                .any(|n| n.left_out && format!("{n:?}").contains(reason)),
            "{:?}",
            deck.model_notes
        );
    }
}

#[test]
fn a_library_is_read_again_only_when_it_changed() {
    let folder = Folder::new("shared");
    let path = folder.0.join("parts.lib");
    let read = || Library::shared(&path, None, &|_| true).unwrap();
    folder.write("parts.lib", ".SUBCKT ONE A\nR1 A 0 1\n.ENDS\n");
    let first = read();
    assert!(Arc::ptr_eq(&first, &read()));
    folder.write("parts.lib", ".SUBCKT TWO A B\nR1 A B 1\n.ENDS\n");
    assert!(read().has("TWO"));
}

#[test]
fn a_library_says_what_is_in_it_and_what_works() {
    let folder = Folder::new("catalogue");
    let library = open(
        &folder,
        "\
* Low power amplifier
* Connections: IN+ IN- OUT
.SUBCKT AMP 1 2 3
E1 3 0 1 2 100
.ENDS
.SUBCKT GATE A Y
+ OPTIONAL: DPWR=$G_DPWR DGND=$G_DGND
U1 INV DPWR DGND A Y D0 IO_HC
.MODEL D0 UGATE ()
.ENDS
.MODEL FAST D(IS=1N IBVL=1U)
.MODEL POWER VDMOS(VTO=3 KP=10)
.SUBCKT BROKEN A
U1 ROM(1,1) DPWR DGND A A DM IO_STD
.ENDS
",
    )
    .unwrap();
    let parts = library.catalogue();
    let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["AMP", "GATE", "FAST", "POWER", "BROKEN"]);
    assert!(parts[0].about.contains("IN+ IN- OUT"), "{:?}", parts[0]);
    assert_eq!(parts[1].pins, ["A", "Y"]);
    assert_eq!(parts[1].optional, ["DPWR", "DGND"]);
    assert_eq!(parts[2].pins, ["A", "K"]);
    assert_eq!((parts[3].kind.as_str(), parts[3].pins.len()), ("VDMOS", 3));
    let mut worker = worker();
    for part in &parts {
        let check = library.check(&part.name, worker.as_mut());
        assert_eq!(check.problem.is_some(), part.name == "BROKEN", "{check:?}");
        assert!(!check.unsettled, "{check:?}");
        assert_eq!(check.ignored.len(), usize::from(part.name == "FAST"));
    }
}
