//! The switching loops of the open board: how large they are, how far they may ring, and what
//! would make them smaller.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use probio_kicad::SchematicDocument;
use probio_sim::copper::switching::{
    improve, inspect, rail_volts, stages, Fix, Given, LoopReport, StageKind,
};
use probio_sim::BoardCopper;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::state::{board_facts, emit_progress, AppRuntimeState, STOPPED};

const JOB: &str = "Switching Loop";

#[derive(Debug, Serialize)]
pub struct StageChoice {
    name: String,
    kind: StageKind,
    rail: String,
    /// Voltage of the rail, if the schematic says.
    volts: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct DescribedFix {
    #[serde(flatten)]
    fix: Fix,
    text: String,
}

/// Every regulator and half bridge of the open schematic.
#[tauri::command]
pub fn switching_stages(state: State<'_, AppRuntimeState>) -> Result<Vec<StageChoice>, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt.doc.as_ref().ok_or("no schematic loaded")?;
    let choice = |s: &probio_sim::copper::switching::Stage| StageChoice {
        name: s.name.clone(),
        kind: s.kind,
        rail: doc
            .nets
            .get(s.rail.0 as usize)
            .map_or_else(String::new, |n| n.name.clone()),
        volts: rail_volts(doc, s),
    };
    Ok(stages(doc).iter().map(choice).collect())
}

/// Solve one loop. The answer goes out as the event `switching-loop` as soon as it is known, and
/// the changes that would help are returned once each of them was solved too.
#[tauri::command]
pub async fn run_switching_loop(
    stage: String,
    volts: Option<f64>,
    edge_ns: Option<f64>,
    node_pf: Option<f64>,
    app: AppHandle,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<DescribedFix>, String> {
    let given = Given {
        rail_volts: volts,
        edge_ns,
        node_pf,
    }
    .checked()?;
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel = Arc::clone(&state.cancel_flag);
    let doc = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?
        .doc
        .clone()
        .ok_or("no schematic loaded")?;
    let copper = board_facts(&state.rt).copper;
    tauri::async_runtime::spawn_blocking(move || {
        let found = work(&app, &doc, copper.as_deref(), &stage, &given, &cancel);
        let end = if found.is_ok() { "Done" } else { STOPPED };
        emit_progress(&app, JOB, 100, 100, end, true);
        found
    })
    .await
    .map_err(|e| e.to_string())?
}

fn work(
    app: &AppHandle,
    doc: &SchematicDocument,
    copper: Option<&BoardCopper>,
    stage: &str,
    given: &Given,
    cancel: &AtomicBool,
) -> Result<Vec<DescribedFix>, String> {
    let stage = stages(doc)
        .into_iter()
        .find(|s| s.name == stage)
        .ok_or("This stage is no longer on the schematic")?;
    let tell = |from: f64, to: f64, doing: &'static str| {
        move |share: f64| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let step = (from + share.clamp(0.0, 1.0) * (to - from)) as usize;
            emit_progress(app, JOB, step.clamp(1, 99), 100, doing, false);
            !cancel.load(Ordering::SeqCst)
        }
    };
    let report: LoopReport = inspect(
        doc,
        copper,
        &stage,
        given,
        &mut tell(0.0, 40.0, "Solving the loop…"),
    )
    .ok_or(STOPPED)?;
    app.emit("switching-loop", &report)
        .map_err(|e| e.to_string())?;
    let Some(copper) = copper else {
        return Ok(Vec::new());
    };
    let mut trying = tell(40.0, 100.0, "Trying changes to the layout…");
    let fixes = improve(doc, copper, &report, given, &mut trying).ok_or(STOPPED)?;
    let described = |fix: Fix| DescribedFix {
        text: fix.describe(),
        fix,
    };
    Ok(fixes.into_iter().map(described).collect())
}
