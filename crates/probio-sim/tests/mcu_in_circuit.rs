//! Firmware from real compilers in a circuit solved by ngspice, on each kind of chip. The programs
//! are those of `probio-mcu/tests/firmware`.

#![allow(clippy::cast_precision_loss, clippy::format_push_string)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use probio_core::dsp::{decode_pwm_analog, decode_uart_analog};
use probio_core::signal::PlotData;
use probio_kicad::parse_kicad_sch_str;
use probio_mcu::{ChipStates, McuTelemetry, McuWatch};
use probio_sim::{
    build_spice_deck, check_board, discover_environment, AnalysisConfig, CheckInput, DeckOptions,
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

struct Chip {
    value: &'static str,
    firmware: &'static str,
    volts: f64,
    /// ADC input, PWM output, serial output.
    pins: [&'static str; 3],
}

const CHIPS: [Chip; 5] = [
    Chip {
        value: "ATmega328P",
        firmware: "interrupts-avr.elf",
        volts: 5.0,
        pins: ["PC0", "PB3", "PD1"],
    },
    Chip {
        value: "STM32F030F4",
        firmware: "interrupts-arm.elf",
        volts: 3.3,
        pins: ["PA1", "PA6", "PA9"],
    },
    Chip {
        value: "STM32F103C8T6",
        firmware: "interrupts-m3.elf",
        volts: 3.3,
        pins: ["PA1", "PA6", "PA9"],
    },
    Chip {
        value: "STM32F407VGT6",
        firmware: "interrupts-m4.elf",
        volts: 3.3,
        pins: ["PA1", "PA6", "PA9"],
    },
    Chip {
        value: "RV32IMAC",
        firmware: "interrupts-riscv.elf",
        volts: 3.3,
        pins: ["GPIO0", "GPIO6", "GPIO9"],
    },
];

/// The chip with a divider at its ADC, and a filter behind its PWM.
fn schematic(chip: &Chip) -> String {
    let mut out = String::from("(kicad_sch (version 20231120)\n(lib_symbols\n");
    let pin = |name: &str, number: usize, y: f64| {
        format!(
            "(pin passive line (at 0 {y} 0) (length 0) (name \"{name}\") (number \"{number}\"))"
        )
    };
    let [adc, pwm, tx] = chip.pins;
    let names = ["VCC", "GND", adc, pwm, tx];
    let pins: String = (0..5)
        .map(|k| pin(names[k], k + 1, -5.08 * k as f64))
        .collect();
    out += &format!("(symbol \"X:U\" (symbol \"U_1_1\" {pins}))\n");
    let two = pin("1", 1, 0.0) + &pin("2", 2, -5.08);
    for lib in ["Device:R", "Device:C", "Simulation_SPICE:VDC"] {
        let short = lib.rsplit(':').next().unwrap();
        out += &format!("(symbol \"{lib}\" (symbol \"{short}_1_1\" {two}))\n");
    }
    out += ")\n";
    let volts = chip.volts.to_string();
    let parts = [
        (
            "X:U",
            "U1",
            chip.value,
            &["vcc", "GND", "vadc", "vpwm", "vtx"][..],
        ),
        ("Simulation_SPICE:VDC", "V1", &volts, &["vcc", "GND"]),
        ("Device:R", "R1", "10k", &["vcc", "vadc"]),
        ("Device:R", "R2", "30k", &["vadc", "GND"]),
        ("Device:R", "R3", "10k", &["vpwm", "vout"]),
        ("Device:C", "C1", "1u", &["vout", "GND"]),
        ("Device:R", "R4", "100k", &["vtx", "GND"]),
    ];
    for (n, (lib, reference, value, nets)) in parts.into_iter().enumerate() {
        let x = 25.4 * (n + 1) as f64;
        out += &format!(
            "(symbol (lib_id \"{lib}\") (at {x} 50.8 0) (unit 1) (uuid \"u{n}\") \
             (property \"Reference\" \"{reference}\") (property \"Value\" \"{value}\")"
        );
        if reference == "U1" {
            out += &format!("(property \"Sim.Firmware\" \"{}\")", chip.firmware);
        }
        out += ")\n";
        for (k, net) in nets.iter().enumerate() {
            let y = 50.8 + 5.08 * k as f64;
            out += &format!("(global_label \"{net}\" (at {x} {y} 0) (uuid \"l{n}{k}\"))\n");
        }
    }
    out + ")"
}

fn deck(chip: &Chip, watch: Option<McuWatch>) -> GeneratedDeck {
    deck_of(&schematic(chip), watch)
}

fn deck_of(text: &str, watch: Option<McuWatch>) -> GeneratedDeck {
    let doc = parse_kicad_sch_str(text, Path::new("chip.kicad_sch")).unwrap();
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../probio-mcu/tests/firmware");
    let id = doc
        .components
        .iter()
        .find(|c| c.reference == "U1")
        .unwrap()
        .id;
    let deck = build_spice_deck(
        &doc,
        &AnalysisConfig::Transient {
            step_s: 2e-6,
            stop_s: 22e-3,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        },
        &DeckOptions {
            mcu_watch: watch
                .map(|w| (id, w))
                .into_iter()
                .collect::<HashMap<_, _>>(),
            sanitize_policy: SanitizePolicy {
                allowed_roots: vec![folder.clone()],
                project_dir: Some(folder),
                ..SanitizePolicy::default()
            },
            ..DeckOptions::default()
        },
    )
    .unwrap();
    let notes: Vec<_> = deck
        .model_notes
        .iter()
        .filter(|n| n.reference == "U1")
        .collect();
    assert!(notes.is_empty(), "{notes:?}");
    deck
}

#[test]
fn compiled_firmware_drives_a_real_circuit() {
    let Some(mut worker) = worker() else {
        return;
    };
    for chip in &CHIPS {
        let watch = McuWatch {
            net: "vpwm".into(),
            level_v: chip.volts / 2.0,
            rising: true,
        };
        let deck = deck(chip, Some(watch));
        let started = std::time::Instant::now();
        let (db, _, _, told) = worker
            .run_deck_with_chips(&deck.spice_deck, &deck.chips, chip.value)
            .unwrap();
        let told: &McuTelemetry = &told.mcus[0];
        let plot = &db.plots[0];
        println!(
            "{}: {} points in {:?}",
            chip.value,
            plot.x.len(),
            started.elapsed()
        );
        assert_eq!(told.fault, None);
        let printed: String = told.uart_tx.chars().filter(|c| *c == 't').collect();
        assert_eq!(printed, "tt", "{}: {}", chip.value, told.uart_tx);

        // The wire says the same as the chip, but for a letter that is still on its way.
        let vtx = plot.trace_real("vtx").unwrap();
        let heard: String = decode_uart_analog(&plot.x, &vtx, Some(115_200.0), None)
            .iter()
            .map(|p| p.label.trim_matches('\''))
            .collect();
        let late = told.uart_tx.strip_prefix(&heard).map(str::len);
        assert!(matches!(late, Some(0 | 1)), "{} {heard}", chip.value);

        // No pin goes beyond the supply: nothing in this circuit could take it there.
        for net in ["vtx", "vpwm"] {
            let volts = plot.trace_real(net).unwrap();
            let far = |v: &&f64| **v < -0.01 || **v > chip.volts + 0.01;
            assert_eq!(volts.iter().find(far), None, "{} {net}", chip.value);
        }

        // Each PWM period is right, and not only their average.
        let vpwm = plot.trace_real("vpwm").unwrap();
        let periods = decode_pwm_analog(&plot.x, &vpwm, None);
        assert!(periods.len() >= 8, "{}: {}", chip.value, periods.len());
        for p in &periods[2..] {
            let duty: f64 = p.label.trim_end_matches('%').parse().unwrap();
            assert!((duty - 25.0).abs() <= 0.5, "{}: {duty}", chip.value);
        }

        // Every look at the chip shows the pin as it has just switched on.
        assert!(told.moments.len() >= 8);
        for moment in &told.moments {
            assert_eq!(moment.pin_states[chip.pins[1]], "PWM·H", "{moment:?}");
            assert!(moment.pc_symbol.is_some(), "{moment:?}");
        }
    }
}

/// A crash is a problem of the board, not a detail to be found in the inspector.
#[test]
fn a_pin_that_comes_out_twice_is_one_and_a_lone_one_needs_no_load() {
    let text = schematic(&Chip {
        value: "Arduino Uno R3",
        firmware: "interrupts-avr.elf",
        volts: 5.0,
        pins: ["A4", "SDA/A4", "D7"],
    });
    // R4 goes elsewhere, which leaves D7 alone on its net.
    let label = |net: &str| format!("(global_label \"{net}\" (at {} ", 25.4 * 7.0);
    assert!(text.contains(&label("vtx")));
    let deck = deck_of(&text.replace(&label("vtx"), &label("elsewhere")), None);
    let elements = |start: &str| {
        let lines = deck.spice_deck.lines().filter(|l| l.starts_with(start));
        lines.map(ToString::to_string).collect::<Vec<_>>()
    };
    assert_eq!(elements("B_MCU_").len(), 1, "{}", deck.spice_deck);
    assert_eq!(elements("R_MCU_U1_PC4"), ["R_MCU_U1_PC4_vpwm vadc vpwm 1m"]);
    assert_eq!(
        elements("V_MCU_V_U1_PD7"),
        ["V_MCU_V_U1_PD7 vtx 0 dc 0 external"]
    );
}

#[test]
fn a_crash_is_in_the_verdict() {
    let doc = parse_kicad_sch_str(&schematic(&CHIPS[1]), Path::new("chip.kicad_sch")).unwrap();
    let mut core = probio_mcu::ArmM0Mcu::from_flash_bytes(
        probio_mcu::McuVariant::Stm32F0,
        8e6,
        0x0800_0000,
        vec![0, 0x10, 0, 0x20, 9, 0, 0, 8, 0, 0xDE],
    );
    core.advance_to_time(1e-3);
    let mut told = core.telemetry("U1", &[]);
    told.not_simulated.push("DMA".to_string());
    told.mistakes.push("TIM3 has no clock".to_string());
    let plot = PlotData {
        title: String::new(),
        plot_name: "tran1".into(),
        is_complex: false,
        x_name: "time".into(),
        x_unit: probio_core::Unit::Second,
        x: vec![0.0, 1e-3],
        traces: Vec::new(),
    };
    let report = check_board(&CheckInput {
        doc: &doc,
        edits: &HashMap::new(),
        plot: Some(&plot),
        ammeter_branches: &HashMap::new(),
        model_notes: &[],
        rails: &[],
        stress: &[],
        mcu_specs: &[],
        chips: &ChipStates {
            mcus: vec![told],
            devices: Vec::new(),
        },
        loads: &[],
        copper: None,
    });
    let crash = report
        .findings
        .iter()
        .find(|f| f.rule == "firmware-crash")
        .unwrap();
    assert!(crash.explanation.contains("0x8000008"), "{crash:?}");
    let setup = report.findings.iter().find(|f| f.rule == "firmware-setup");
    assert!(setup.unwrap().explanation.contains("TIM3"));
    let cover = report
        .coverage
        .iter()
        .find(|c| c.title == "Firmware")
        .unwrap();
    assert_eq!(cover.skipped, ["U1: not simulated: DMA"]);
}

#[test]
fn a_chip_without_a_program_is_blank_and_an_unknown_one_is_left_out() {
    let run = AnalysisConfig::Transient {
        step_s: 1e-6,
        stop_s: 1e-4,
        start_s: 0.0,
        max_step_s: None,
        uic: false,
    };
    let of = |value: &str, options: &DeckOptions| {
        let text = schematic(&CHIPS[0]).replace("ATmega328P", value);
        let doc = parse_kicad_sch_str(&text, Path::new("t.kicad_sch")).unwrap();
        let chip = doc.components.iter().find(|c| c.reference == "U1").unwrap();
        (build_spice_deck(&doc, &run, options).unwrap(), chip.id)
    };
    let (blank, id) = of("ATmega328P", &DeckOptions::default());
    assert!(blank.chips.mcus.is_empty());
    let note = blank
        .model_notes
        .iter()
        .find(|n| n.reference == "U1")
        .unwrap();
    assert!(
        note.left_out && note.reason.contains("do nothing"),
        "{note:?}"
    );

    // It never runs as some other chip, not even with a program.
    let mut options = DeckOptions::default();
    options
        .mcu_firmware_overrides
        .insert(id, probio_mcu::builtin_avr_adc_pwm_hex());
    assert_eq!(of("ATmega328P", &options).0.chips.mcus.len(), 1);
    let (other, _) = of("ESP32-WROOM-32", &options);
    assert!(other.chips.mcus.is_empty());
    let note = other
        .model_notes
        .iter()
        .find(|n| n.reference == "U1")
        .unwrap();
    assert!(
        note.left_out && note.reason.contains("can't run programs"),
        "{note:?}"
    );
}
