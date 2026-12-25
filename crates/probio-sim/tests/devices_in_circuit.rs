//! Firmware from real compilers that talks to sensors, memories and displays through a circuit
//! solved by ngspice. The program is `probio-mcu/tests/firmware/buses.c`.

#![allow(
    clippy::cast_precision_loss,
    clippy::format_collect,
    clippy::format_push_string
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use probio_kicad::parse_kicad_sch_str;
use probio_kicad::SchematicDocument;
use probio_mcu::{ChipStates, DeviceState};
use probio_sim::{
    build_spice_deck, check_board, discover_environment, AnalysisConfig, BoardReport, CheckInput,
    DeckOptions, GeneratedDeck, SanitizePolicy, WarmWorkerClient,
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

/// Reference, value, `PIN=net` for each pin, and further properties.
type Part<'a> = (&'a str, &'a str, &'a str, &'a [(&'a str, &'a str)]);

fn schematic(parts: &[Part]) -> SchematicDocument {
    let (mut library, mut placed) = (String::new(), String::new());
    for (n, (reference, value, pins, more)) in parts.iter().enumerate() {
        let x = 25.4 * (n + 1) as f64;
        let lib = match reference.trim_end_matches(char::is_numeric) {
            "R" => "Device:R".to_string(),
            "C" => "Device:C".to_string(),
            "V" => "Simulation_SPICE:VDC".to_string(),
            _ => format!("X:{reference}"),
        };
        let short = lib.rsplit(':').next().unwrap();
        let mut drawn = String::new();
        let props: String = [("Reference", *reference), ("Value", *value)]
            .iter()
            .chain(*more)
            .map(|(k, v)| format!("(property \"{k}\" \"{v}\")"))
            .collect();
        placed += &format!(
            "(symbol (lib_id \"{lib}\") (at {x} 50.8 0) (unit 1) (uuid \"u{n}\") {props})\n"
        );
        for (k, pin) in pins.split_whitespace().enumerate() {
            let (name, net) = pin.rsplit_once('=').expect("PIN=net");
            let (y, number) = (5.08 * k as f64, k + 1);
            drawn += &format!(
                "(pin passive line (at 0 -{y} 0) (length 0) (name \"{name}\") (number \"{number}\"))"
            );
            let y = 50.8 + y;
            placed += &format!("(global_label \"{net}\" (at {x} {y} 0) (uuid \"l{n}-{k}\"))\n");
        }
        if !library.contains(&format!("\"{lib}\"")) {
            library += &format!("(symbol \"{lib}\" (symbol \"{short}_1_1\" {drawn}))\n");
        }
    }
    let text = format!("(kicad_sch (version 20231120)\n(lib_symbols\n{library})\n{placed})");
    parse_kicad_sch_str(&text, Path::new("board.kicad_sch")).unwrap()
}

fn deck_of(doc: &SchematicDocument, stop_s: f64) -> GeneratedDeck {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../probio-mcu/tests/firmware");
    let analysis = AnalysisConfig::Transient {
        step_s: 2e-6,
        stop_s,
        start_s: 0.0,
        max_step_s: None,
        uic: false,
    };
    let options = DeckOptions {
        sanitize_policy: SanitizePolicy {
            allowed_roots: vec![folder.clone()],
            project_dir: Some(folder),
            ..SanitizePolicy::default()
        },
        ..DeckOptions::default()
    };
    build_spice_deck(doc, &analysis, &options).unwrap()
}

fn run(worker: &mut WarmWorkerClient, parts: &[Part], stop_s: f64) -> (ChipStates, BoardReport) {
    let doc = schematic(parts);
    let deck = deck_of(&doc, stop_s);
    assert!(
        deck.model_notes.iter().all(|n| !n.left_out),
        "{:?}",
        deck.model_notes
    );
    let (db, log, _, chips) = worker
        .run_deck_with_chips(&deck.spice_deck, &deck.chips, "devices")
        .unwrap_or_else(|e| panic!("{e}\n{}", deck.spice_deck));
    assert!(!db.plots.is_empty(), "{log}");
    let report = check_board(&CheckInput {
        doc: &doc,
        edits: &HashMap::new(),
        plot: db.plots.first(),
        ammeter_branches: &deck.ammeter_branches,
        model_notes: &deck.model_notes,
        rails: &deck.rails,
        stress: &[],
        mcu_specs: &deck.chips.mcus,
        chips: &chips,
        loads: &[],
        copper: None,
    });
    (chips, report)
}

fn device<'a>(chips: &'a ChipStates, reference: &str) -> &'a DeviceState {
    let found = chips.devices.iter().find(|d| d.reference == reference);
    found.unwrap_or_else(|| panic!("{reference} in {:?}", chips.devices))
}

struct Chip {
    value: &'static str,
    firmware: &'static str,
    supply: &'static str,
    pins: &'static str,
    /// What input 5 of the converter reads for a third of the supply.
    reading: &'static str,
}

const CHIPS: [Chip; 6] = [
    Chip {
        value: "ATmega328P",
        firmware: "buses-avr.elf",
        supply: "5",
        pins: "VCC=vcc GND=GND PC4=sda PC5=scl PB3=mosi PB4=miso PB5=sck PB1=latch PB2=cs PD1=tx",
        reading: "155",
    },
    Chip {
        value: "STM32F030K6",
        firmware: "buses-arm.elf",
        supply: "3.3",
        pins: "VCC=vcc GND=GND PB7=sda PB6=scl PA7=mosi PA6=miso PA5=sck PA3=latch PA4=cs PA9=tx",
        reading: "155",
    },
    Chip {
        value: "STM32F103C8T6",
        firmware: "buses-m3.elf",
        supply: "3.3",
        pins: "VDD=vcc VSS=GND PB7=sda PB6=scl PA7=mosi PA6=miso PA5=sck PA3=latch PA4=cs PA9=tx",
        reading: "155",
    },
    Chip {
        value: "STM32F407VGT6",
        firmware: "buses-m4.elf",
        supply: "3.3",
        pins: "VDD=vcc VSS=GND PB7=sda PB6=scl PA7=mosi PA6=miso PA5=sck PA3=latch PA4=cs PA9=tx",
        reading: "155",
    },
    Chip {
        value: "RV32IMAC",
        firmware: "buses-riscv.elf",
        supply: "3.3",
        pins: "VCC=vcc GND=GND GPIO14=sda GPIO15=scl GPIO7=mosi GPIO4=miso GPIO5=sck GPIO2=latch GPIO3=cs GPIO9=tx",
        reading: "155",
    },
    Chip {
        value: "RP2040",
        firmware: "pico.elf",
        supply: "3.3",
        pins: "IOVDD=vcc GND=GND GPIO4=sda GPIO5=scl GPIO19=mosi GPIO16=miso GPIO18=sck GPIO20=latch GPIO17=cs GPIO0=tx GPIO2=led GPIO26=third RUN=vcc",
        // Its pull-down is still on: the program makes the pin an input of its converter later.
        reading: "133",
    },
];

#[test]
fn firmware_talks_to_the_chips_around_it() {
    let Some(mut worker) = worker() else {
        return;
    };
    for chip in &CHIPS {
        let started = std::time::Instant::now();
        let firmware = [("Sim.Firmware", chip.firmware)];
        let parts: Vec<Part> = vec![
            ("U1", chip.value, chip.pins, &firmware),
            ("V1", chip.supply, "+=vcc -=GND", &[]),
            ("R1", "4.7k", "1=vcc 2=sda", &[]),
            ("R2", "4.7k", "1=vcc 2=scl", &[]),
            ("R3", "20k", "1=vcc 2=third", &[]),
            ("R4", "10k", "1=third 2=GND", &[]),
            ("R5", "1k", "1=qa 2=GND", &[]),
            (
                "U2",
                "LM75B",
                "SDA=sda SCL=scl O.S.=os GND=GND A2=GND A1=GND A0=GND +Vs=vcc",
                &[("Sim.Params", "temp=-12.5")],
            ),
            ("U3", "24LC02", "A0=GND A1=GND A2=GND GND=GND SDA=sda SCL=scl WP=GND VCC=vcc", &[]),
            ("U4", "SSD1306", "GND=GND VCC=vcc SCL=scl SDA=sda", &[]),
            (
                "U5",
                "MCP3008",
                "CH5=third DGND=GND ~{CS}/SHDN=cs Din=mosi Dout=miso CLK=sck AGND=GND Vref=vcc Vdd=vcc",
                &[],
            ),
            (
                "U6",
                "74HC595",
                "QA=qa QB=qb QH=qh GND=GND ~{SRCLR}=vcc SRCLK=sck RCLK=latch ~{OE}=GND SER=mosi VCC=vcc",
                &[],
            ),
        ];
        let pico = chip.value == "RP2040";
        let mut parts = parts;
        if pico {
            let lights = "VDD=vcc DOUT=next VSS=GND DIN=led";
            parts.push(("D1", "WS2812B", lights, &[]));
        }
        let (chips, report) = run(&mut worker, &parts, if pico { 16e-3 } else { 9e-3 });
        println!("{}: {:.1} s", chip.value, started.elapsed().as_secs_f64());
        let mut expected = format!("nTf380E5ac301A{}", chip.reading);
        if pico {
            expected += "\r\nV1.10 D4950 C210 F1.4142 0.841471 I4 P1";
            let color = &device(&chips, "D1").facts[0].1;
            assert_eq!(color, "red 64, green 32, blue 96");
        }
        expected += ".";
        assert_eq!(
            chips.mcus[0].uart_tx, expected,
            "{} {:?}",
            chip.value, chips.devices
        );
        assert_eq!(device(&chips, "U6").facts[0].1, "10100101");
        let screen = device(&chips, "U4").screen.as_ref().expect("a picture");
        assert_eq!(&screen.dots[..2], "F0");
        assert_eq!(&screen.dots[32..34], "90");
        let silent: Vec<&str> = report
            .findings
            .iter()
            .filter(|f| f.rule == "i2c-address")
            .map(|f| f.headline.as_str())
            .collect();
        assert_eq!(
            silent,
            ["Nobody answers at I²C address 0x3D"],
            "{}",
            chip.value
        );
    }
}

#[test]
fn logic_runs_without_a_program() {
    let Some(mut worker) = worker() else {
        return;
    };
    let outs = "VDD=vcc VSS=GND CLK=clk CKEN=GND Reset=GND Q0=q0 Q1=q1 Q2=q2 Q3=q3 Q4=q4 Cout=c";
    let parts: Vec<Part> = vec![
        ("V1", "5", "+=vcc -=GND", &[]),
        (
            "V2",
            "PULSE",
            "+=clk -=GND",
            &[
                ("Sim.Device", "V"),
                ("Sim.Type", "PULSE"),
                ("Sim.Params", "y1=0 y2=5 td=1m tr=1u tf=1u tw=0.5m per=1m"),
            ],
        ),
        ("U1", "4017", outs, &[]),
        ("R1", "1k", "1=q3 2=GND", &[]),
    ];
    let (chips, _) = run(&mut worker, &parts, 13.7e-3);
    assert_eq!(device(&chips, "U1").facts[0].1, "3");
}

#[test]
fn two_chips_at_one_address_are_a_problem() {
    let Some(mut worker) = worker() else {
        return;
    };
    let pins = "SDA=sda SCL=scl GND=GND VCC=vcc A0=GND A1=GND A2=GND WP=GND";
    let parts: Vec<Part> = vec![
        ("V1", "5", "+=vcc -=GND", &[]),
        ("R1", "4.7k", "1=vcc 2=sda", &[]),
        ("R2", "4.7k", "1=vcc 2=scl", &[]),
        ("U1", "24LC256", pins, &[]),
        ("U2", "24LC64", pins, &[]),
    ];
    let (_, report) = run(&mut worker, &parts, 1e-3);
    let found = report.findings.iter().find(|f| f.rule == "i2c-address");
    assert_eq!(
        found.unwrap().headline,
        "U1 and U2 have the same I²C address"
    );
}

/// Live solves one short piece after another. A program must not begin again with each.
#[test]
fn chips_go_on_where_the_last_run_ended() {
    let Some(mut worker) = worker() else {
        return;
    };
    let chip = &CHIPS[0];
    let firmware = [("Sim.Firmware", chip.firmware)];
    let doc = schematic(&[
        ("U1", chip.value, chip.pins, &firmware),
        ("V1", "5", "+=vcc -=GND", &[]),
        ("R1", "4.7k", "1=vcc 2=sda", &[]),
        ("R2", "4.7k", "1=vcc 2=scl", &[]),
        (
            "U2",
            "LM75B",
            "SDA=sda SCL=scl GND=GND A2=GND A1=GND A0=GND +Vs=vcc",
            &[],
        ),
    ]);
    let mut deck = deck_of(&doc, 0.1e-3);
    let mut printed = Vec::new();
    for piece in 0..8 {
        deck.chips.resume = piece > 0;
        let (_, _, _, chips) = worker
            .run_deck_with_chips(&deck.spice_deck, &deck.chips, "live")
            .unwrap();
        printed.push(chips.mcus[0].uart_tx.clone());
        let cycles = 1600 * (piece + 1);
        let ran = chips.mcus[0].cycles_executed;
        assert!(ran.abs_diff(cycles) < 5, "{ran} of {cycles}");
    }
    assert_eq!(printed[0], "n");
    assert!(printed[7].starts_with("nT1900"), "{printed:?}");
}
