//! What the best fix of each answer does elsewhere, for the command line and over MCP.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use probio_kicad::{load_hierarchical_schematic, SchematicDocument};
use probio_sim::checks::effects::{effects_of, Design, Effects, Proposal};
use probio_sim::{
    discover_environment, AnalysisConfig, BoardCopper, DeckOptions, SanitizePolicy,
    VirtualBenchElement, WarmWorkerPool,
};
use serde_json::{json, Value};

/// Where the fixes of an answer are, however deep.
fn lists<'a>(answer: &'a mut Value, out: &mut Vec<&'a mut Vec<Value>>) {
    match answer {
        Value::Object(all) => {
            for (key, value) in all.iter_mut() {
                if key != "fixes" {
                    lists(value, out);
                } else if let Value::Array(fixes) = value {
                    out.push(fixes);
                }
            }
        }
        Value::Array(all) => all.iter_mut().for_each(|v| lists(v, out)),
        _ => {}
    }
}

/// Solve again what the first fix of each list can reach, and write it beside that fix. The change
/// itself is taken out of the answer: it only helps the program that makes it.
pub fn settle(sch: &Path, answer: &mut Value) -> Result<(), String> {
    let mut found = Vec::new();
    lists(answer, &mut found);
    let mut design: Option<(SchematicDocument, Option<BoardCopper>)> = None;
    for fixes in found {
        let first = fixes
            .iter()
            .position(|f| f["proposal"].is_object() && f["blocked_by"].is_null());
        for (k, fix) in fixes.iter_mut().enumerate() {
            let proposal = fix.as_object_mut().and_then(|f| f.remove("proposal"));
            let Some(proposal) = proposal.filter(|_| Some(k) == first) else {
                continue;
            };
            let proposal: Proposal = serde_json::from_value(proposal).map_err(|e| e.to_string())?;
            if design.is_none() {
                let doc = load_hierarchical_schematic(sch).map_err(|e| e.to_string())?;
                design = Some((doc, crate::board_facts(sch)?.1));
            }
            let Some((doc, copper)) = &design else {
                continue;
            };
            fix["side_effects"] = match solve(sch, doc, copper.as_ref(), &proposal) {
                Ok(e) => json!(e),
                Err(e) => json!({ "error": e }),
            };
        }
    }
    Ok(())
}

fn solve(
    sch: &Path,
    doc: &SchematicDocument,
    copper: Option<&BoardCopper>,
    proposal: &Proposal,
) -> Result<Effects, String> {
    let folder = sch.parent().map(Path::to_path_buf);
    let roots: Vec<_> = folder.iter().cloned().collect();
    let opts = DeckOptions {
        virtual_bench: crate::board_facts(sch)?
            .0
            .into_iter()
            .map(VirtualBenchElement::ChipLoad)
            .collect(),
        sanitize_policy: SanitizePolicy {
            allowed_roots: roots.clone(),
            project_dir: folder.clone(),
            allow_osdi: false,
        },
        ..DeckOptions::default()
    };
    let design = Design {
        doc,
        copper,
        flows: None,
        plot: None,
        given: &crate::assumptions(sch)?,
        limits: &[],
        opts: &opts,
        analysis: &AnalysisConfig::OperatingPoint,
        pool: &|| {
            let env = discover_environment();
            let worker = env
                .worker_bin_path
                .ok_or("probio-sim-worker binary not found (run `probio doctor`)")?;
            let library = env.libngspice_path.as_deref();
            WarmWorkerPool::spawn(&worker, library, folder.as_deref(), &roots, Some(2))
                .map_err(|e| e.to_string())
        },
        cancel: &AtomicBool::new(false),
    };
    effects_of(&design, proposal, &mut |_| true)
}

/// A line for each fix that was solved, and one for each thing it costs.
pub fn print(answer: &mut Value) {
    let mut found = Vec::new();
    lists(answer, &mut found);
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    for fix in found.into_iter().flatten() {
        let e = &fix["side_effects"];
        if e.is_null() {
            continue;
        }
        let name = [&fix["text"], &fix["do"]].map(text).concat();
        println!(
            "  Side effects of “{name}”: {}",
            [&e["headline"], &e["error"]].map(text).concat()
        );
        for f in e["effects"].as_array().into_iter().flatten() {
            let [check, what, was, will] = ["check", "what", "was", "will"].map(|k| text(&f[k]));
            println!("    {check}, {what}: {was} → {will}");
        }
        for n in e["not_checked"].as_array().into_iter().flatten() {
            println!("    Not checked: {}", text(n));
        }
    }
}
