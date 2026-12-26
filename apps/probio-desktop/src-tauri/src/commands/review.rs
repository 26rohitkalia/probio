//! Design Review: what each tool says about the layout without being asked anything.

use std::sync::atomic::{AtomicU64, Ordering};

use probio_kicad::accepted::{accept, standing, Accepted, Finding, Standing};
use probio_kicad::ProbioConfig;
use probio_sim::copper::insulation;
use probio_sim::copper::review::{review, Area, AreaReview, Reviewed, Tried};
use serde::Serialize;
use tauri::State;

use super::analyses::limits_file;
use super::assumptions;
use crate::state::{board_facts, AppRuntimeState, DesktopRuntime, STOPPED};

/// The last one that was asked for. A newer one ends it.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// Judge one area with what the last run sent through the board.
#[tauri::command]
pub async fn review_layout(
    area: Area,
    tried: Option<Tried>,
    state: State<'_, AppRuntimeState>,
) -> Result<AreaReview, String> {
    let tried = tried.unwrap_or_default();
    let mine = ASKED.fetch_add(1, Ordering::SeqCst) + 1;
    let now = board_facts(&state.rt)
        .copper
        .ok_or("The project has no board")?;
    let (doc, plot, run, given) = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        (
            rt.doc.clone().ok_or("no schematic loaded")?,
            rt.last_plot.clone(),
            rt.last_flows.clone(),
            assumptions::read(&rt)?,
        )
    };
    tauri::async_runtime::spawn_blocking(move || {
        // Currents belong to the copper they were solved on.
        let copper = run.as_ref().map_or(&now, |r| &r.copper);
        let of = Reviewed {
            doc: &doc,
            copper: if area == Area::Heat { copper } else { &now },
            flows: run.as_ref().map(|r| &*r.flows),
            plot: plot.as_ref(),
            given: &given,
            tried: &tried,
        };
        review(area, of, &mut || ASKED.load(Ordering::Relaxed) == mine).ok_or(STOPPED.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Write the distances that the project asks for to the rules of its board. Gives what to tell.
#[tauri::command]
pub async fn write_distance_rules(state: State<'_, AppRuntimeState>) -> Result<String, String> {
    let copper = board_facts(&state.rt)
        .copper
        .ok_or("The project has no board")?;
    let board = copper.file.clone().ok_or("The board has no file")?.0;
    let (doc, plot, given) = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        (
            rt.doc.clone().ok_or("no schematic loaded")?,
            rt.last_plot.clone(),
            assumptions::read(&rt)?,
        )
    };
    tauri::async_runtime::spawn_blocking(move || {
        let found = insulation::judge_while(&doc, &copper, plot.as_ref(), &given, &mut || true)
            .ok_or(STOPPED)?;
        insulation::write_rules(&board.with_extension("kicad_dru"), &found)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// End the work of the tool in view.
#[tauri::command]
pub fn stop_tool(state: State<'_, AppRuntimeState>) {
    state.cancel_flag.store(true, Ordering::SeqCst);
    ASKED.fetch_add(1, Ordering::SeqCst);
}

fn accepted(rt: &DesktopRuntime) -> Result<Vec<Accepted>, String> {
    match limits_file(rt) {
        Some(file) if file.is_file() => ProbioConfig::load(&file)
            .map(|c| c.accepted)
            .map_err(|e| format!("{} can't be read: {e}", file.display())),
        Some(_) => Ok(Vec::new()),
        None => Ok(rt.accepted.clone()),
    }
}

/// Whether a finding was accepted. `changed` if it is no longer what was accepted.
#[derive(Debug, Serialize)]
pub struct Stands {
    reason: String,
    changed: bool,
}

/// For each finding, how it stands. Null if it was never accepted.
#[tauri::command]
pub fn finding_standings(
    findings: Vec<Finding>,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<Option<Stands>>, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let all = accepted(&rt)?;
    let stands = |f: &Finding| match standing(&all, f) {
        Standing::New => None,
        Standing::Accepted(a) => Some((a, false)),
        Standing::Changed(a) => Some((a, true)),
    };
    Ok(findings
        .iter()
        .map(|f| {
            stands(f).map(|(a, changed)| Stands {
                reason: a.reason.clone(),
                changed,
            })
        })
        .collect())
}

/// Accept a finding for a reason, or withdraw that with an empty one.
#[tauri::command]
pub fn accept_finding(
    finding: Finding,
    reason: String,
    state: State<'_, AppRuntimeState>,
) -> Result<(), String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let mut all = accepted(&rt)?;
    accept(&mut all, finding, &reason);
    if let Some(file) = limits_file(&rt) {
        ProbioConfig::save_accepted(&file, &all)
            .map_err(|e| format!("{} can't be written: {e}", file.display()))?;
    }
    rt.accepted = all;
    Ok(())
}
