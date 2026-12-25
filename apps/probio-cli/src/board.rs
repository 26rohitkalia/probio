//! What the copper of a board adds to the circuit on it, on the command line and over MCP.

use std::path::Path;

use probio_kicad::SchematicDocument;
use probio_sim::copper::wiring::{Effort, NetReport, Wiring, WiringReport};
use probio_sim::BoardCopper;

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
