//! Print a shared result for a schematic, with made-up waveforms. `ui-tests/webkit/run.sh` uses it
//! to check that page.

use std::path::Path;

use probio_app_core::share::{page, Shared};
use probio_core::signal::{PlotData, Trace, TraceValues};
use probio_core::{TraceId, Unit};
use serde_json::json;

#[allow(clippy::cast_precision_loss)]
fn main() {
    let arg = std::env::args().nth(1).expect(".kicad_sch path");
    let doc = probio_kicad::load_hierarchical_schematic(Path::new(&arg)).expect("schematic loads");
    let x: Vec<f64> = (0..=1000).map(|i| f64::from(i) * 1e-6).collect();
    let traces = doc
        .nets
        .iter()
        .take(40)
        .enumerate()
        .map(|(i, net)| Trace {
            id: TraceId(u32::try_from(i).unwrap_or(0)),
            name: net.name.clone(),
            unit: Unit::Volt,
            values: TraceValues::Real(x.iter().map(|t| i as f64 + (t * 1e4).sin()).collect()),
        })
        .collect();
    let plot = PlotData {
        title: String::new(),
        plot_name: "tran1".to_string(),
        is_complex: false,
        x_name: "time".to_string(),
        x_unit: Unit::Second,
        x,
        traces,
    };
    let part = &doc.components[0].reference;
    let shared = Shared {
        title: "A </script> board".to_string(),
        made: 1_700_000_000_000,
        checks: json!({
            "verdict": { "level": "problem", "headline": "1 problem to fix", "detail": "" },
            "coverage": [], "power": [],
            "findings": [{
                "severity": "ERROR", "rule": "stress", "reference": part, "headline": "Too hot",
                "explanation": "It gets too hot", "fix": "Use a bigger one",
                "remedy": [{ "part": part, "value": "1k" }],
            }],
        }),
        stand_ins: vec!["U1: left out".to_string()],
        notes: "Measured on <Monday>".to_string(),
        ..Shared::default()
    };
    println!("{}", page(&shared, &doc, Some(&plot)));
}
