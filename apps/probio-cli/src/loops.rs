//! Loop gain from the command line and over MCP.

use std::path::Path;

use probio_kicad::load_hierarchical_schematic;
use probio_sim::converters::ConverterGiven;
use probio_sim::{
    converter_loops, discover_environment, loop_break_points, run_loop_gain, DeckOptions,
    LoopGainResult, SanitizePolicy, VirtualBenchElement, WarmWorkerClient,
};
use serde_json::{json, Value};

/// The loop at `part`, or that of every step-down converter. One that can't be solved says why.
pub fn loops(sch: &Path, part: Option<&str>, given: &ConverterGiven) -> Result<Vec<Value>, String> {
    let doc = load_hierarchical_schematic(sch).map_err(|e| e.to_string())?;
    let points = match part {
        Some(part) => {
            let found = loop_break_points(&doc)
                .into_iter()
                .find(|p| p.reference.eq_ignore_ascii_case(part));
            vec![found.ok_or_else(|| format!("{part} has no feedback pin to open a loop at"))?]
        }
        None => converter_loops(&doc),
    };
    if points.is_empty() {
        return Err(
            "no step-down converter with feedback resistors. Name another part, such as an op-amp"
                .to_string(),
        );
    }
    let env = discover_environment();
    let worker = env
        .worker_bin_path
        .ok_or("probio-sim-worker binary not found (run `probio doctor`)")?;
    let mut client = WarmWorkerClient::spawn(worker, env.libngspice_path)
        .map_err(|e| format!("failed to spawn worker: {e}"))?;
    let folder = sch.parent().map(Path::to_path_buf);
    let roots: Vec<_> = folder.iter().cloned().collect();
    client.set_include_policy(folder.clone(), roots.clone());
    let opts = DeckOptions {
        virtual_bench: crate::board_facts(sch)?
            .0
            .into_iter()
            .map(VirtualBenchElement::ChipLoad)
            .collect(),
        sanitize_policy: SanitizePolicy {
            allowed_roots: roots,
            project_dir: folder,
            allow_osdi: false,
        },
        ..DeckOptions::default()
    };
    Ok(points
        .into_iter()
        .map(|p| {
            let range = (10.0, 1e7);
            let answer = run_loop_gain(
                &mut client,
                &doc,
                &opts,
                p.component,
                &p.pin,
                given,
                range,
                None,
            );
            match answer {
                Ok(r) => describe(&p.reference, &p.net, &r),
                Err(e) => json!({ "part": p.reference, "net": p.net, "error": e }),
            }
        })
        .collect())
}

fn describe(part: &str, net: &str, r: &LoopGainResult) -> Value {
    let mut out = json!({
        "part": part,
        "net": net,
        "crossover_hz": r.stability.gain_crossover_hz,
        "phase_margin_deg": r.stability.phase_margin_deg,
        "gain_margin_db": r.stability.gain_margin_db,
    });
    if let Some(c) = &r.converter {
        out["crossover_range_hz"] = json!(c.crossover_hz);
        out["phase_margin_range_deg"] = json!(c.margin_deg);
        out["clock_hz"] = json!(c.model.clock_hz);
        out["load_amps"] = json!(c.model.load_amps);
        out["note"] = json!("Averaged over a period. The range covers the slope compensation, which is not published, and the output capacitors. Against eight measured loops the margin is within 18 degrees and the crossover within 45 %");
    }
    out
}

pub fn print_loops(found: &[Value]) {
    let pair = |v: &Value, by: f64| {
        let of = |k: usize| v[k].as_f64().map(|x| format!("{:.0}", x / by));
        match (of(0), of(1)) {
            (Some(a), Some(b)) => format!(" ({a} to {b})"),
            _ => String::new(),
        }
    };
    for l in found {
        let part = l["part"].as_str().unwrap_or("?");
        if let Some(e) = l["error"].as_str() {
            println!("{part}: not solved. {e}");
            continue;
        }
        let (Some(margin), Some(hz)) = (l["phase_margin_deg"].as_f64(), l["crossover_hz"].as_f64())
        else {
            println!("{part}: the loop gain does not cross 0 dB");
            continue;
        };
        println!(
            "{part}: {margin:.0}°{} of phase margin, crossover {:.1} kHz{}",
            pair(&l["phase_margin_range_deg"], 1.0),
            hz / 1e3,
            pair(&l["crossover_range_hz"], 1e3)
        );
        if let (Some(clock), Some(load)) = (l["clock_hz"].as_f64(), l["load_amps"].as_f64()) {
            println!("  switching at {:.0} kHz with {load:.2} A", clock / 1e3);
        }
        if let Some(note) = l["note"].as_str() {
            println!("  {note}");
        }
    }
}
