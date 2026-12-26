//! Drivers from IBIS files against ones whose insides are known, on loads that the file does not have, on
//! lines with closed answers, and in ngspice.

#![allow(clippy::format_push_string, clippy::cast_precision_loss)]

use std::path::Path;

use probio_kicad::layout::read_layout;
use probio_kicad::{figure, parse_kicad_sch_str, About, Figure, SchematicDocument};
use probio_sim::copper::switching::LoopVerdict;
use probio_sim::copper::waveform::{judge, WaveQuestion, WaveReport};
use probio_sim::copper::BoardCopper;
use probio_sim::ibis::{Buffer, Corner, Drive, Fixture, Ibis};

const VCC: f64 = 3.3;
const C: f64 = 4e-12;

/// Drain current of a transistor with this much across it.
fn transistor(v: f64) -> f64 {
    0.09 * (v / 0.9).tanh() + 0.004 * v
}

/// Clamp to ground, as a function of the voltage at the pin.
fn diode(v: f64) -> f64 {
    if v < -0.6 {
        (v + 0.6) / 8.0
    } else {
        0.0
    }
}

/// How far the upper and the lower transistor are on. They overlap a little.
fn on(t: f64, is_rising: bool) -> [f64; 2] {
    let s = |x: f64| {
        let x = x.clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    };
    let (open, close) = (s((t - 0.35e-9) / 0.8e-9), 1.0 - s((t - 0.2e-9) / 0.6e-9));
    if is_rising {
        [open, close]
    } else {
        [close, open]
    }
}

/// The truth, by small steps.
fn truth(load: Fixture, is_rising: bool, times: &[f64]) -> Vec<f64> {
    let into = |v: f64, t: f64| {
        let [up, down] = on(t, is_rising);
        -up * transistor(VCC - v) + down * transistor(v) + diode(v) + (v - load.volts) / load.ohm
    };
    let mut v = load.volts;
    let dt = 2e-13;
    for _ in 0..200_000 {
        v -= dt / C * into(v, 0.0);
    }
    let mut t = 0.0;
    times
        .iter()
        .map(|&until| {
            while t < until {
                v -= dt / C * into(v, t);
                t += dt;
            }
            v
        })
        .collect()
}

fn file(edges: usize) -> String {
    let mut text = format!(
        "[IBIS Ver] 4.2\n[Component] Test\n[Manufacturer] None\n[Package]\n| variable typ min max\nR_pkg 0 NA NA\nL_pkg 0 NA NA\nC_pkg 0 NA NA\n\
         [Pin] signal_name model_name R_pin L_pin C_pin\n1 OUT buffer\n2 IN buffer 100m 2nH 0.5pF\n\
         [Model] buffer\nModel_type I/O\nVinl = 0.8V\nVinh = 2.0V\nC_comp {}pF NA NA\n[Voltage Range] {VCC} NA NA\n",
        C * 1e12
    );
    let volts: Vec<f64> = (0..=198).map(|i| -VCC + 0.05 * f64::from(i)).collect();
    let mut table = |name: &str, amps: &dyn Fn(f64) -> f64| {
        text += &format!("[{name}]\n");
        for v in &volts {
            text += &format!("{v:.4} {:.6}mA NA NA\n", 1e3 * amps(*v));
        }
    };
    table("Pullup", &|v| -transistor(v));
    table("Pulldown", &transistor);
    table("GND Clamp", &diode);
    text += "[Ramp]\ndV/dt_r 1.0/0.4n NA NA\ndV/dt_f 1.0/0.4n NA NA\n";
    let times: Vec<f64> = (0..=80).map(|i| f64::from(i) * 0.04e-9).collect();
    for (name, is_rising) in [("Rising", true), ("Falling", false)] {
        for volts in [0.0, VCC].iter().take(edges) {
            let load = Fixture {
                ohm: 50.0,
                volts: *volts,
            };
            text += &format!("[{name} Waveform]\nR_fixture = 50\nV_fixture = {volts}\n");
            for (t, v) in times.iter().zip(truth(load, is_rising, &times)) {
                text += &format!("{:.3}ns {v:.6} NA NA\n", t * 1e9);
            }
        }
    }
    text + "[End]\n"
}

fn buffer(edges: usize) -> Buffer {
    let ibis = Ibis::read(&file(edges)).unwrap();
    let model = ibis.model("buffer").unwrap();
    let b = Buffer::new(model, Corner::Typical).unwrap();
    let off = b.error(model, Corner::Typical).unwrap();
    println!("{:?}: own edges within {:.3} %", b.drive, 100.0 * off);
    assert!(off < 0.01);
    b
}

/// Largest difference from the truth on a load, as a share of the supply. The file leaves out the time
/// before anything moves.
fn off(b: &Buffer, load: Fixture, is_rising: bool) -> f64 {
    let step = 2e-12;
    let got = b.on_fixture(load, is_rising, step, 1500);
    // Loads differ, and so does the moment at which 1 % is reached: the file starts at the first.
    (0..12)
        .map(|k| {
            let times: Vec<f64> = (0..=1500)
                .map(|i| f64::from(i) * step + f64::from(k) * 0.04e-9)
                .collect();
            let want = truth(load, is_rising, &times);
            got.iter()
                .zip(&want)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f64::max)
                / VCC
        })
        .fold(f64::INFINITY, f64::min)
}

#[test]
fn a_driver_is_found_from_its_edges_and_holds_on_other_loads() {
    let two = buffer(2);
    assert_eq!(two.drive, Drive::TwoEdges);
    let one = buffer(1);
    assert_eq!(one.drive, Drive::OneEdge);
    for (ohm, volts) in [(25.0, 0.0), (50.0, 1.65), (120.0, VCC), (1000.0, 0.0)] {
        for is_rising in [true, false] {
            let load = Fixture { ohm, volts };
            let (a, b) = (off(&two, load, is_rising), off(&one, load, is_rising));
            println!(
                "{ohm} Ω to {volts} V: {:.2} %, from one edge {:.2} %",
                100.0 * a,
                100.0 * b
            );
            assert!(a < 0.02, "{a}");
        }
    }
}

#[test]
fn files_that_make_no_sense_are_refused() {
    assert!(Ibis::read("hello")
        .unwrap_err()
        .contains("not an IBIS file"));
    let refused = |text: &str| {
        let i = Ibis::read(text).unwrap();
        Buffer::new(&i.models[0], Corner::Typical).unwrap_err()
    };
    let good = file(2);
    assert!(
        refused(&good.replace("Model_type I/O", "Model_type Output_ECL")).contains("not supported")
    );
    assert!(
        refused(&good.replace("[Voltage Range]", "[Driver Schedule]\n[Voltage Range]"))
            .contains("steps")
    );
    assert!(refused(&good.replace("[Pullup]", "[Something]")).contains("no table"));
    let broken = good.replacen("[Pulldown]\n", "[Pulldown]\nabc def\n", 1);
    assert!(Ibis::read(&broken).unwrap_err().starts_with("Line "));
    assert!(refused(&good.replace("[Voltage Range]", "[Something]")).contains("no supply"));
    // Some makers only give the reference of the upper table.
    let other = Ibis::read(&good.replace("[Voltage Range]", "[Pullup Reference]")).unwrap();
    let b = Buffer::new(&other.models[0], Corner::Typical).unwrap();
    assert!(
        (b.supply - VCC).abs() < 1e-9 && b.error(&other.models[0], Corner::Typical).unwrap() < 0.01
    );
    // Any text at all is read or refused.
    for cut in (0..good.len()).step_by(997) {
        if let Ok(i) = Ibis::read(&good[..cut]) {
            for m in &i.models {
                let _ = Buffer::new(m, Corner::Slow);
            }
        }
    }
}

/// `U1` drives `U2` over a net named `CLK`, with a plane 0.2 mm below.
fn schematic(parts: &[&str]) -> SchematicDocument {
    let mut text = String::from(
        r#"(kicad_sch (version 20231120) (lib_symbols (symbol "Chip:IO" (symbol "s_1_1" (pin bidirectional line (at 0 0 0) (length 0) (name "A") (number "1"))(pin bidirectional line (at 0 -10 0) (length 0) (name "B") (number "2")))))"#,
    );
    for (k, part) in parts.iter().enumerate() {
        let x = 100 + 100 * k;
        // The first drives with pin 1, the others listen with pin 1 as well.
        text += &format!(
            r#"(symbol (lib_id "Chip:IO") (at {x} 100 0) (unit 1) (uuid "{part}") (property "Reference" "{part}") (property "Value" "X")) (label "CLK" (at {x} 100 0) (uuid "{part}a")) (label "GND" (at {x} 110 0) (uuid "{part}g"))"#
        );
    }
    parse_kicad_sch_str(&(text + ")"), Path::new("t.kicad_sch")).unwrap()
}

/// A straight track of this width from `U1`, and pads at these places on it.
fn board(width: f64, pads: &[(&str, f64)]) -> BoardCopper {
    let end = pads.iter().map(|p| p.1).fold(0.0, f64::max);
    let mut copper = format!(
        r#"(segment (start 10 30) (end {} 30) (width {width}) (layer "F.Cu") (net "CLK"))"#,
        10.0 + end
    );
    for (part, x) in pads {
        copper += &format!(
            r#"(footprint "p" (layer "F.Cu") (at {} 30) (property "Reference" "{part}") (pad "1" smd rect (at 0 0) (size 0.2 0.2) (layers "F.Cu") (net "CLK")))"#,
            10.0 + x
        );
    }
    let text = format!(
        r#"(kicad_pcb (general (thickness 0.27)) (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
        (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035)) (layer "dielectric 1" (type "core") (thickness 0.2) (epsilon_r 4.3) (loss_tangent 0.001)) (layer "B.Cu" (type "copper") (thickness 0.035))))
        (gr_rect (start 0 0) (end 400 60) (layer "Edge.Cuts")) {copper}
        (zone (net "GND") (net_name "GND") (layer "B.Cu") (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 400 0) (xy 400 60) (xy 0 60)))))"#
    );
    BoardCopper::new(read_layout(&text).unwrap())
}

fn ask(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    with_file: &[&str],
    q: WaveQuestion,
) -> WaveReport {
    let folder = std::env::temp_dir().join(format!("probio-ibis-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("driver.ibs");
    if !path.exists() {
        std::fs::write(&path, file(2)).unwrap();
    }
    let mut q = q;
    for part in with_file {
        let value = Figure::Text(path.to_string_lossy().into_owned());
        q.given
            .set(About::Part(part), figure::IBIS_FILE, Some(value));
    }
    let r = judge(doc, copper, &q).unwrap();
    println!(
        "{:?} {}\n  {} {}\n  {:?} rise {:.3} ns, {:?} Ω, fix {:?}",
        r.verdict, r.headline, r.because, r.todo, r.drive, r.rise_ns, r.driver_ohm, r.fix
    );
    for x in &r.receivers {
        println!(
            "  {} {:?} {} over {:.3} under {:.3} back {:.3} after {:.3} ns ({:?})",
            x.at.part, x.verdict, x.finding, x.over_v, x.under_v, x.back_v, x.delay_ns, x.corner
        );
    }
    for n in &r.notes {
        println!("  {n}");
    }
    r
}

#[test]
fn a_mismatched_line_follows_its_lattice_diagram() {
    let doc = schematic(&["U1", "J1"]);
    // Without a file: 30 Ω and 1 ns, into a line with an open end.
    let r = ask(
        &doc,
        &board(0.37, &[("U1", 0.0), ("J1", 300.0)]),
        &[],
        WaveQuestion::default(),
    );
    assert_eq!(r.verdict, LoopVerdict::Open);
    assert!(r.todo.contains("U1") && r.receivers.len() == 1);
    // The first wave stands at the end until the echo has been there and back.
    let trace = &r.traces[0].points;
    let peak = trace.iter().map(|p| p[1]).fold(0.0, f64::max);
    let line = judge_line(&doc, &board(0.37, &[("U1", 0.0), ("J1", 300.0)]))[0];
    let first = 2.0 * VCC * line / (line + 30.0);
    println!("peak {peak:.3}, by hand {first:.3}");
    assert!((peak - first).abs() < 0.06 * first);
    let delay = r.receivers[0].delay_ns;
    // The end reaches half of the supply at two fifths of the edge.
    let flight = judge_line(&doc, &board(0.37, &[("U1", 0.0), ("J1", 300.0)]))[1];
    assert!((delay - flight).abs() < 0.2, "{delay} and {flight}");
}

/// The same driver and line in ngspice, with the transistors as sources that follow their tables.
fn in_ngspice(ohm: f64, delay_ns: f64, times: &[f64]) -> Option<Vec<f64>> {
    let env = probio_sim::discover_environment();
    let (Some(bin), Some(lib)) = (env.worker_bin_path, env.libngspice_path) else {
        eprintln!("skipped: ngspice or the worker binary is not available");
        return None;
    };
    let table = |f: &dyn Fn(f64) -> f64, of: &str| {
        let rows: Vec<String> = (0..=198)
            .map(|i| -VCC + 0.05 * f64::from(i))
            .map(|v| format!("{v:.4},{:.9}", f(v)))
            .collect();
        format!("pwl({of},{})", rows.join(","))
    };
    let time = |k: usize| {
        let rows: Vec<String> = (0..=60)
            .map(|i| f64::from(i) * 0.02e-9)
            .map(|t| format!("{:.4e} {:.6}", t + 1e-12, on(t, true)[k]))
            .collect();
        format!("pwl(0 {:.6} {})", on(0.0, true)[k], rows.join(" "))
    };
    let deck = format!(
        "* driver\nvup up 0 {}\nvdn dn 0 {}\nbu 0 a i=v(up)*{}\nbd a 0 i=v(dn)*{}\nbc a 0 i={}\nca a 0 {C}\n\
         t1 a 0 b 0 z0={ohm} td={delay_ns}n\ncb b 0 4p\nbe b 0 i={}\n.tran 2p {:.3}n 0 2p\n.end\n",
        time(0),
        time(1),
        table(&transistor, &format!("{VCC}-v(a)")),
        table(&transistor, "v(a)"),
        table(&diode, "v(a)"),
        table(&diode, "v(b)"),
        times.last()? * 1e9,
    );
    let mut worker = probio_sim::WarmWorkerClient::spawn(bin, Some(lib)).unwrap();
    let plots = worker.run_deck(&deck, "ibis").unwrap().0.plots;
    let v = plots[0].find_trace("b").unwrap().values.as_real();
    let x = &plots[0].x;
    Some(
        times
            .iter()
            .map(|t| {
                let i = x.partition_point(|x| x <= t).clamp(1, x.len() - 1);
                (v[i] - v[i - 1]).mul_add((t - x[i - 1]) / (x[i] - x[i - 1]).max(1e-18), v[i - 1])
            })
            .collect(),
    )
}

#[test]
fn a_driver_on_a_line_agrees_with_ngspice() {
    let doc = schematic(&["U1", "U2"]);
    let copper = board(0.37, &[("U1", 0.0), ("U2", 120.0)]);
    let r = ask(&doc, &copper, &["U1", "U2"], WaveQuestion::default());
    // A strong driver on an open line: it rings, and the clamp of the receiver catches what falls below ground.
    assert!(r.drive == Drive::TwoEdges && r.verdict != LoopVerdict::Open);
    assert_eq!(r.receivers[0].thresholds, [0.8, 2.0]);
    assert!(r.receivers[0].over_v > 0.5);
    let fix = r.fix.as_ref().unwrap();
    assert!(fix.verdict == LoopVerdict::Good && (20.0..60.0).contains(&fix.ohm));
    let line = judge_line(&doc, &copper);
    let points = &r.traces[0].points;
    let rise: Vec<[f64; 2]> = points.iter().copied().take_while(|p| p[0] < 9.0).collect();
    // The file starts where the first edge does, a little after the driver is told to. The line of ngspice is
    // ideal, and copper that has loss is a little slower.
    let fine: Vec<f64> = (0..5000).map(|i| f64::from(i) * 2e-12).collect();
    let mut best = (f64::INFINITY, 0.0, 0.0);
    for slower in [1.0, 1.01, 1.02, 1.03] {
        let Some(spice) = in_ngspice(line[0], line[1] * slower, &fine) else {
            return;
        };
        for k in 0..60 {
            let late = f64::from(k) * 0.01;
            let worst = rise
                .iter()
                .map(|p| {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let at = ((p[0] + late) / 2e-3).round() as usize;
                    (p[1] - spice[at.min(4999)]).abs()
                })
                .fold(0.0, f64::max);
            if worst < best.0 {
                best = (worst, late, slower);
            }
        }
    }
    println!(
        "against ngspice: {:.0} mV of {VCC} V, {} ns later, line {} as slow",
        1e3 * best.0,
        best.1,
        best.2
    );
    assert!(best.0 < 0.04 * VCC);
}

/// Impedance and delay of the line as the board has it.
fn judge_line(doc: &SchematicDocument, copper: &BoardCopper) -> [f64; 2] {
    let q = probio_sim::copper::impedance::ImpedanceQuestion {
        net: Some("CLK".into()),
        ..Default::default()
    };
    let r = probio_sim::copper::impedance::judge(doc, copper, &q).unwrap();
    [r.ohm.unwrap()[0], r.picoseconds * 1e-3]
}
