//! The loop gain of averaged converters, against curves that their makers measured and against the
//! same converter switched on and off.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::format_push_string,
    clippy::many_single_char_names,
    clippy::too_many_arguments
)]

use probio_kicad::{parse_kicad_sch_str, SchematicDocument};
use probio_sim::capacitors::CapacitorModel;
use probio_sim::converters::{Control, ConverterGiven};
use probio_sim::{
    converter_loops, discover_environment, run_loop_gain, DeckOptions, LoopGainResult,
    WarmWorkerClient,
};

/// `reference value 1=NET 2=NET …`, one part a line. `C6 47u@1210 …` gives a case.
fn sheet(text: &str) -> SchematicDocument {
    let (mut libs, mut placed) = (String::new(), String::new());
    for (i, line) in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .enumerate()
    {
        let mut words = line.split_whitespace();
        let (name, value) = (words.next().unwrap(), words.next().unwrap());
        let (value, case) = value.split_once('@').unwrap_or((value, ""));
        let (case, ohm) = case.split_once('~').unwrap_or((case, ""));
        let lib = match name.chars().next().unwrap() {
            'U' => "Regulator_Switching:X",
            'V' => "Simulation_SPICE:VDC",
            'R' => "Device:R",
            'C' => "Device:C",
            'L' => "Device:L",
            _ => "Device:D_Schottky",
        };
        let x = 100 + i * 50;
        let mut pins = String::new();
        for (k, pin) in words.enumerate() {
            let (pin, net) = pin.split_once('=').unwrap();
            pins += &format!(
                "(pin passive line (at 0 -{} 0) (length 0) (name \"{pin}\") (number \"{}\"))",
                k * 10,
                k + 1
            );
            placed += &format!(
                "(label \"{net}\" (at {x} {} 0) (uuid \"l{i}_{k}\"))",
                100 + k * 10
            );
        }
        libs += &format!("(symbol \"{lib}_{i}\" (symbol \"s_1_1\" {pins}))");
        placed += &format!("(symbol (lib_id \"{lib}_{i}\") (at {x} 100 0) (unit 1) (uuid \"u{i}\") (property \"Reference\" \"{name}\") (property \"Value\" \"{value}\") (property \"Footprint\" \"Capacitor_SMD:C_{case}_x\") (property \"Sim.Params\" \"esr={ohm}\"))");
    }
    let text = format!("(kicad_sch (version 20231120) (lib_symbols {libs}) {placed})");
    parse_kicad_sch_str(&text, std::path::Path::new("t.kicad_sch")).unwrap()
}

fn worker() -> Option<WarmWorkerClient> {
    let env = discover_environment();
    let (Some(bin), Some(lib)) = (env.worker_bin_path, env.libngspice_path) else {
        eprintln!("skipped: ngspice or the worker binary is not available");
        return None;
    };
    Some(WarmWorkerClient::spawn(bin, Some(lib)).unwrap())
}

fn solve(
    w: &mut WarmWorkerClient,
    doc: &SchematicDocument,
    given: &ConverterGiven,
) -> Result<LoopGainResult, String> {
    let at = converter_loops(doc).remove(0);
    let opts = DeckOptions::default();
    run_loop_gain(
        w,
        doc,
        &opts,
        at.component,
        &at.pin,
        given,
        (100.0, 1e6),
        None,
    )
}

/// A step-down converter: chip, input volts, coil, output capacitors, divider, `COMP` network of a
/// resistor with a capacitor in series and one beside them, and the resistor at the clock pin.
struct Board {
    chip: &'static str,
    coil: &'static str,
    capacitors: u32,
    divider: [&'static str; 2],
    ahead: &'static str,
    network: [&'static str; 3],
    clock: &'static str,
    amps: f64,
}

impl Board {
    fn sheet(&self) -> SchematicDocument {
        let mut t = format!(
            "U1 {} VIN=VIN GND=0 SW=SW FB=FB COMP=COMP RT/CLK=RT\n V1 12 +=VIN -=0\n D1 B560 K=SW A=0\n L1 {} 1=SW 2=OUT\n R1 {} 1=OUT 2=FB\n R2 {} 1=FB 2=0\n R3 {} 1=COMP 2=Z\n C1 {} 1=Z 2=0\n R4 {} 1=RT 2=0\n",
            self.chip, self.coil, self.divider[0], self.divider[1], self.network[0], self.network[1], self.clock
        );
        for k in 0..self.capacitors {
            t += &format!("C1{k} 47u@1210 1=OUT 2=0\n");
        }
        if !self.ahead.is_empty() {
            t += &format!("C3 {} 1=OUT 2=FB\n", self.ahead);
        }
        if !self.network[2].is_empty() {
            t += &format!("C2 {} 1=COMP 2=0\n", self.network[2]);
        }
        sheet(&t)
    }
}

#[rustfmt::skip]
const fn board(chip: &'static str, coil: &'static str, capacitors: u32, divider: [&'static str; 2], ahead: &'static str, network: [&'static str; 3], clock: &'static str, amps: f64) -> Board {
    Board { chip, coil, capacitors, divider, ahead, network, clock, amps }
}

/// The boards that Texas Instruments measured for its data sheets, with the crossover in kHz and
/// the phase margin that can be read from the plot or that the text says.
#[rustfmt::skip]
const MEASURED: [(Board, f64, f64); 8] = [
    (board("TPS54331", "6.8u", 2, ["10.2k", "3.24k"], "", ["29.4k", "1n", "47p"], "1k", 1.5), 25.0, 55.0),
    (board("TPS54360", "8.2u", 2, ["53.6k", "10.2k"], "", ["13k", "6.8n", "39p"], "162k", 3.5), 26.0, 77.0),
    (board("TPS54620", "3.3u", 1, ["31.6k", "10k"], "", ["1.69k", "8.2n", ""], "100k", 6.0), 45.0, 45.0),
    (board("TPS54320", "6.8u", 1, ["31.6k", "10k"], "100p", ["1.78k", "15n", "330p"], "100k", 3.0), 31.0, 80.0),
    (board("TPS54620", "3.3u", 1, ["10k", "3.24k"], "150p", ["4.02k", "10n", ""], "80.6k", 6.0), 118.0, 57.5),
    (board("TPS54560", "7.2u", 3, ["53.6k", "10.2k"], "", ["16.9k", "4.7n", "47p"], "243k", 5.0), 21.0, 45.0),
    (board("TPS54160", "10u", 1, ["31.6k", "10k"], "", ["76.8k", "2.7n", "6.8p"], "90.9k", 1.5), 38.0, 62.0),
    (board("TPS54260", "10u", 2, ["31.6k", "10k"], "", ["20k", "4.7n", ""], "412k", 2.5), 33.0, 65.0),
];

#[test]
fn measured_loops() {
    let Some(mut w) = worker() else { return };
    let (mut inside, mut reached) = (0, 0);
    for (b, khz, margin) in &MEASURED {
        let given = ConverterGiven {
            load_amps: Some(b.amps),
            ..ConverterGiven::default()
        };
        let r = solve(&mut w, &b.sheet(), &given).unwrap();
        let c = r.converter.unwrap();
        let (f, m) = (
            r.stability.gain_crossover_hz.unwrap() / 1e3,
            r.stability.phase_margin_deg.unwrap(),
        );
        let (fs, ms) = (c.crossover_hz.unwrap(), c.margin_deg.unwrap());
        println!(
            "{} at {:.0} kHz: {f:.0} kHz {m:.0}°, range {:.0} to {:.0} kHz, {:.0} to {:.0}°, measured {khz} kHz {margin}°",
            b.chip, c.model.clock_hz / 1e3, fs[0] / 1e3, fs[1] / 1e3, ms[0], ms[1]
        );
        assert!((f / khz).ln().abs() < 0.55 && (m - margin).abs() < 20.0);
        inside += u32::from(ms[0] < *margin && *margin < ms[1]);
        reached += u32::from(fs[0] / 1.1 < khz * 1e3 && khz * 1e3 < fs[1] * 1.1);
    }
    println!("{inside} margins and {reached} crossovers of 8 in the range");
    assert!(inside >= 7 && reached >= 7);
}

/// The converter of `b` with its switches opened and closed, 400 steps a period. A sine is put
/// between its output and the divider, and what comes back is compared with it.
fn switched(
    b: &Board,
    farads: f64,
    ohm: f64,
    c: &probio_sim::converters::Converter,
    hz: f64,
) -> (f64, f64) {
    let Control::Current {
        amp_siemens: gm,
        amp_gain,
        power_siemens,
    } = c.control
    else {
        panic!("not a current-mode converter")
    };
    let value = |t: &str| {
        probio_core::value::parse_kicad_component_value(t, true)
            .unwrap()
            .value
    };
    let [up, low] = b.divider.map(value);
    let [rz, cz] = [b.network[0], b.network[1]].map(value);
    let cp = value(b.network[2]) + gm / (std::f64::consts::TAU * 2.6e6);
    let (load, vin) = (c.output_volts / c.load_amps, 12.0);
    let steps = 400;
    let dt = 1.0 / c.clock_hz / f64::from(steps);
    // Whole periods of the sine, after the circuit has settled.
    let periods = (c.clock_hz / hz).round();
    let hz = c.clock_hz / periods;
    let ramp = c.rated_amps / f64::from(steps);
    let duty = c.output_volts / vin;
    let ripple = c.output_volts * (1.0 - duty) / (c.henry * c.clock_hz);
    let (mut i, mut v) = (c.load_amps - ripple / 2.0, c.output_volts);
    let mut comp = (c.load_amps + ripple / 2.0 + c.rated_amps * duty) / power_siemens;
    let mut stored = comp;
    let settle = (periods * 12.0) as usize;
    let measure = (periods * 6.0) as usize;
    let (mut back, mut sent) = ([0.0; 2], [0.0; 2]);
    let mut t = 0.0;
    for cycle in 0..settle + measure {
        let mut on = true;
        for k in 0..steps {
            let out = (v + ohm * i) / (1.0 + ohm / load);
            let wave = (std::f64::consts::TAU * hz * t).sin_cos();
            let at = out + 5e-3 * wave.0;
            if cycle >= settle {
                back = [out.mul_add(wave.1, back[0]), out.mul_add(-wave.0, back[1])];
                sent = [at.mul_add(wave.1, sent[0]), at.mul_add(-wave.0, sent[1])];
            }
            // The share of this step that the upper switch is on.
            let left = power_siemens.mul_add(comp, -i - ramp * f64::from(k));
            let share = if on {
                let step = (vin - out) / c.henry * dt + ramp;
                (left / step).clamp(0.0, 1.0)
            } else {
                0.0
            };
            on = share >= 1.0;
            let error = 0.8 - at * low / (up + low);
            let through = (comp - stored) / rz;
            comp += dt * (gm * error - comp * gm / amp_gain - through) / cp;
            stored += dt * through / cz;
            v += dt * (i - out / load) / farads;
            i += dt * (vin * share - out) / c.henry;
            t += dt;
        }
    }
    let size = |z: [f64; 2]| z[0].hypot(z[1]);
    let angle = |z: [f64; 2]| z[1].atan2(z[0]).to_degrees();
    let phase = (180.0 + angle(back) - angle(sent)).rem_euclid(360.0);
    (
        20.0 * (size(back) / size(sent)).log10(),
        if phase > 180.0 { phase - 360.0 } else { phase },
    )
}

#[test]
fn averaged_and_switched() {
    let Some(mut w) = worker() else { return };
    let b = board(
        "TPS54320",
        "6.8u",
        1,
        ["31.6k", "10k"],
        "",
        ["1.78k", "15n", "330p"],
        "100k",
        3.0,
    );
    let doc = b.sheet();
    let given = ConverterGiven {
        load_amps: Some(3.0),
        ..ConverterGiven::default()
    };
    let r = solve(&mut w, &doc, &given).unwrap();
    let c = &r.converter.as_ref().unwrap().model;
    let part = doc
        .components
        .iter()
        .find(|c| c.reference == "C10")
        .unwrap();
    let m = CapacitorModel::new(part, Some(c.output_volts)).unwrap();
    let farads = (0.8 * m.farads[0] + 1.2 * m.farads[1]) / 2.0;
    for hz in [5e3, 25e3, 50e3, 100e3] {
        let (db, phase) = switched(&b, farads, m.ohm, c, hz);
        let k = r
            .freqs_hz
            .partition_point(|f| *f < hz)
            .min(r.freqs_hz.len() - 1);
        println!(
            "{hz:.0} Hz: averaged {:.2} dB {:.1}°, switched {db:.2} dB {phase:.1}°",
            r.mag_db[k], r.phase_deg[k]
        );
        assert!((r.mag_db[k] - db).abs() < 1.0 && (r.phase_deg[k] - phase).abs() < 5.0);
    }
}

/// The power stage of a voltage-mode converter of 19 V to 5 V, 2 A, 10 µH and 227.5 µF of 20 mΩ,
/// as measured in “Loop compensation: buck converter design and measurements” by Rohde & Schwarz
/// and Würth Elektronik. The gain is against that at low frequency.
const POWER_STAGE: [(f64, f64, f64); 5] = [
    (1e3, 0.0, -18.0),
    (10e3, -17.5, -147.0),
    (20e3, -31.0, -152.0),
    (50e3, -44.5, -141.0),
    (100e3, -55.0, -115.0),
];

#[test]
fn voltage_mode() {
    let Some(mut w) = worker() else { return };
    let doc = sheet(
        "U1 TPS5430 VIN=VIN GND=0 PH=SW VSENSE=FB
         V1 19 +=VIN -=0
         D1 B560 K=SW A=0
         L1 10u 1=SW 2=OUT
         C1 227.5u@1210~20m 1=OUT 2=0
         R1 30.9k 1=OUT 2=FB
         R2 10k 1=FB 2=0",
    );
    let given = ConverterGiven {
        load_amps: Some(2.0),
        ..ConverterGiven::default()
    };
    let r = solve(&mut w, &doc, &given).unwrap();
    for (hz, db, phase) in POWER_STAGE {
        // Take the network of the data sheet, the modulator and the divider out of the loop gain.
        let at = |f: f64| (1.0 + (hz / f).powi(2)).log10() * 10.0;
        let turn = |f: f64| (hz / f).atan().to_degrees();
        let network = at(2170.0) + at(2590.0)
            - at(24e3)
            - at(54e3)
            - at(440e3)
            - 20.0 * (hz / 2165.0).log10();
        let turned = turn(2170.0) + turn(2590.0) - turn(24e3) - turn(54e3) - turn(440e3) - 90.0;
        let rest = 20.0 * (25.0 * 10.0 / 40.9_f64).log10();
        let k = r.freqs_hz.partition_point(|f| *f < hz * 0.999);
        let (g, p) = (r.mag_db[k] - network - rest, r.phase_deg[k] - turned);
        println!("{hz:.0} Hz: {g:.1} dB {p:.0}°, measured {db} dB {phase}°");
        if hz < 30e3 {
            assert!((g - db).abs() < 2.0 && (p - phase).abs() < 10.0);
        }
    }
}

#[test]
fn what_is_missing_is_said() {
    let Some(mut w) = worker() else { return };
    let buck = |chip: &str, supply: &str, rt: &str| {
        sheet(&format!(
            "U1 {chip} VIN=VIN GND=0 SW=SW FB=FB COMP=COMP RT/CLK=RT\n {supply}\n D1 B560 K=SW A=0\n L1 10u 1=SW 2=OUT\n C1 47u@1210 1=OUT 2=0\n R1 31.6k 1=OUT 2=FB\n R2 10k 1=FB 2=0\n R3 20k 1=COMP 2=Z\n C2 4.7n 1=Z 2=0\n {rt}"
        ))
    };
    let (supply, clock) = ("V1 12 +=VIN -=0", "R4 200k 1=RT 2=0");
    let none = ConverterGiven::default();
    let ask = |w: &mut WarmWorkerClient, doc: &SchematicDocument, given: &ConverterGiven| {
        solve(w, doc, given).map(|r| r.converter.unwrap().model)
    };
    let known = buck("TPS54260", supply, clock);
    let c = ask(&mut w, &known, &none).unwrap();
    assert!(
        (c.clock_hz / 581e3 - 1.0).abs() < 0.02,
        "its data sheet says 581 kHz"
    );
    let error = ask(&mut w, &buck("TPS54260", supply, ""), &none).unwrap_err();
    assert!(error.contains("switching frequency"), "{error}");
    let error = ask(&mut w, &buck("TPS54260", "", clock), &none).unwrap_err();
    assert!(error.contains("feeds the input"), "{error}");

    let other = buck("MP1584", supply, "");
    assert_eq!(converter_loops(&other)[0].converter, Some(false));
    let error = ask(&mut w, &other, &none).unwrap_err();
    assert!(error.contains("transconductance"), "{error}");
    let entered = ConverterGiven {
        clock_hz: Some(500e3),
        amp_siemens: Some(60e-6),
        power_siemens: Some(9.0),
        load_amps: Some(1.0),
    };
    assert!(ask(&mut w, &other, &entered).is_ok());
    let wrong = ConverterGiven {
        load_amps: Some(-1.0),
        ..entered
    };
    assert!(ask(&mut w, &other, &wrong).is_err());
}

#[test]
fn light_load_with_a_diode() {
    // The coil's current runs out in every period, which leaves one slow pole and more margin.
    let Some(mut w) = worker() else { return };
    let (b, ..) = &MEASURED[1];
    let given = ConverterGiven {
        load_amps: Some(0.05),
        ..ConverterGiven::default()
    };
    let r = solve(&mut w, &b.sheet(), &given).unwrap();
    let s = r.stability;
    assert!(
        s.gain_crossover_hz.unwrap() < 10e3 && s.phase_margin_deg.unwrap() > 45.0,
        "{s:?}"
    );
}
