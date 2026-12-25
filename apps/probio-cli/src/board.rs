//! What the copper of a board adds to the circuit on it, on the command line and over MCP.

use std::path::Path;

use probio_kicad::SchematicDocument;
use probio_sim::copper::switching::{improve, inspect, rail_volts, stages, Given};
use probio_sim::copper::wiring::{Effort, NetReport, Wiring, WiringReport};
use probio_sim::BoardCopper;
use serde_json::{json, Value};

/// The board next to a schematic, as part of its circuit.
pub fn wiring(
    sch: &Path,
    doc: &SchematicDocument,
    copper: Option<&BoardCopper>,
) -> Result<Wiring, String> {
    let copper = copper.ok_or_else(|| {
        format!(
            "there is no readable {} next to the schematic",
            sch.with_extension("kicad_pcb").display()
        )
    })?;
    if !copper.layout.unfilled.is_empty() {
        let nets: Vec<&str> = copper
            .layout
            .unfilled
            .iter()
            .filter_map(|n| copper.layout.nets.get(*n).map(String::as_str))
            .collect();
        eprintln!(
            "warning: zones without a fill are left out ({}). Fill them in KiCad (B) and save.",
            nets.join(", ")
        );
    }
    Wiring::of(doc, copper, Effort::default(), &mut |_| true)
        .ok_or_else(|| "the copper could not be put on a grid".to_string())
}

/// The report, or only one net of it.
pub fn report(wiring: &Wiring, net: Option<&str>) -> Result<WiringReport, String> {
    let mut report = wiring.report();
    if let Some(net) = net {
        report.nets.retain(|n| n.net == net);
        if report.nets.is_empty() {
            return Err(format!("no copper joins two parts on `{net}`"));
        }
    }
    Ok(report)
}

pub fn print(report: &WiringReport) {
    if !report.stackup_from_board {
        println!("The board has no stackup: 1 oz copper at equal distances in FR-4 was assumed.");
    }
    println!(
        "Fast edges, on a grid of {:.2} mm. Every line is from the first part of its net.",
        report.grid_mm
    );
    for NetReport {
        net,
        from,
        places,
        picofarads,
    } in &report.nets
    {
        let pf = picofarads.map_or(String::new(), |c| format!(", {c:.1} pF to ground"));
        println!("{net} from {from}{pf}");
        for p in places {
            let nh = p
                .nanohenries
                .map_or(String::new(), |l| format!("  {l:8.2} nH"));
            println!("  {:<10} {:9.3} mΩ{nh}", p.part, p.milliohms);
        }
    }
    for net in &report.not_routed {
        println!("not routed yet, taken as ideal: {net}");
    }
}

/// Every power stage of a circuit, or only `stage`: its switching loop on the board, how far that
/// may ring, and with `fixes`, what would make it smaller.
pub fn switching(
    doc: &SchematicDocument,
    copper: Option<&BoardCopper>,
    stage: Option<&str>,
    given: &Given,
    fixes: bool,
) -> Result<Vec<Value>, String> {
    let found = stages(doc);
    let names: Vec<String> = found.iter().map(|s| s.name.clone()).collect();
    let mut out = Vec::new();
    for s in found.iter().filter(|s| stage.map_or(true, |n| n == s.name)) {
        let given = Given {
            rail_volts: given.rail_volts.or_else(|| rail_volts(doc, s)),
            ..*given
        };
        let report = inspect(doc, copper, s, &given, &mut |_| true).ok_or("stopped")?;
        let tried = copper
            .filter(|_| fixes)
            .and_then(|c| improve(doc, c, &report, &given, &mut |_| true))
            .unwrap_or_default();
        let net = |id: usize| doc.nets.get(id).map(|n| n.name.as_str());
        let fixes: Vec<Value> = tried
            .iter()
            .map(|f| {
                json!({
                    "do": f.describe(), "nanohenries": f.nanohenries,
                    "ringing": f.ringing, "verdict": f.verdict,
                })
            })
            .collect();
        out.push(json!({
            "stage": s.name, "kind": s.kind, "upper": s.upper, "lower": s.lower,
            "rail": net(s.rail.0 as usize), "switch_net": net(s.switch.0 as usize),
            "verdict": report.verdict, "headline": report.headline,
            "because": report.because, "todo": report.todo,
            "target_nh": report.target_nh,
            "copper": report.copper.as_ref().map(|c| json!({
                "nanohenries": c.nanohenries, "in_vias_nh": c.in_vias,
                "milliohms": c.milliohms, "by_net": c.pieces,
                "capacitors": c.capacitors, "middle_mm": c.middle,
            })),
            "ringing_estimate": report.ringing,
            "assumed": {
                "edge_ns": report.switches.edge_ns, "edge_is_a_guess": report.switches.edge_assumed,
                "node_pf": report.switches.node_pf, "node_is_a_guess": report.switches.node_assumed,
                "leads_nh": report.switches.bodies_nh,
            },
            "rating": report.rating,
            "snubber": report.snubber.map(|(ohm, farad)| json!({ "ohm": ohm, "farad": farad })),
            "fixes": fixes,
        }));
    }
    match (stage, out.is_empty()) {
        (Some(s), true) => Err(format!(
            "there is no power stage `{s}`. Found: {}",
            if names.is_empty() {
                "none".to_string()
            } else {
                names.join(", ")
            }
        )),
        _ => Ok(out),
    }
}

pub fn print_switching(loops: &[Value]) {
    if loops.is_empty() {
        println!("No switching regulator or half bridge was found.");
    }
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    for l in loops {
        println!("{}: {}", text(&l["stage"]), text(&l["headline"]));
        for key in ["because", "todo"] {
            if !text(&l[key]).is_empty() {
                println!("  {}", text(&l[key]));
            }
        }
        for f in l["fixes"].as_array().into_iter().flatten() {
            let nh = f["nanohenries"].as_f64().unwrap_or_default();
            println!("  → {}: {nh:.1} nH", text(&f["do"]));
        }
    }
}
