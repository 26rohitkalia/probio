//! The impedance of a net along its tracks, and the width that would be right.

use probio_sim::copper::impedance::{
    choices, edge_on, judge, ImpedanceQuestion, ImpedanceReport, NetChoice,
};
use probio_sim::copper::memory::{self, MemoryQuestion, MemoryReport};
use probio_sim::copper::waveform::{self, WaveQuestion, WaveReport};
use tauri::{AppHandle, State};

use super::assumptions;
use super::kicad::{pick_file, stored_path};
use crate::state::{begin, board_facts, with_progress, AppRuntimeState};

/// Judge a net of the open board with the widths being tried, and list the nets there are.
#[tauri::command]
pub async fn judge_impedance(
    mut question: ImpedanceQuestion,
    state: State<'_, AppRuntimeState>,
) -> Result<(ImpedanceReport, Vec<NetChoice>), String> {
    let copper = board_facts(&state.rt)
        .copper
        .ok_or("The project has no board")?;
    let (doc, plot) = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        question.given = assumptions::read(&rt)?;
        let doc = rt.doc.clone().ok_or("no schematic loaded")?;
        (doc, rt.last_plot.clone())
    };
    tauri::async_runtime::spawn_blocking(move || {
        let nets = choices(&doc, &copper);
        let net = question
            .net
            .as_deref()
            .or(nets.first().map(|n| n.net.as_str()));
        if let (Some(plot), Some(net)) = (&plot, net) {
            question.measured_edge_s = edge_on(plot, net);
        }
        Ok((
            judge(&doc, &copper, &question)?.with_path(&doc, &copper),
            nets,
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The IBIS file of a chip, as it is written into `probio.toml`.
#[tauri::command]
pub async fn pick_ibis_file(
    app: AppHandle,
    state: State<'_, AppRuntimeState>,
) -> Result<Option<String>, String> {
    let title = "IBIS file of the chip";
    let Some(path) = pick_file(app, title, "IBIS", &["ibs"]).await? else {
        return Ok(None);
    };
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    Ok(Some(stored_path(&rt, std::path::Path::new(&path)).0))
}

/// The waveform of a net at its receivers.
#[tauri::command]
pub async fn judge_waveform(
    app: AppHandle,
    mut question: WaveQuestion,
    state: State<'_, AppRuntimeState>,
) -> Result<WaveReport, String> {
    let copper = board_facts(&state.rt)
        .copper
        .ok_or("The project has no board")?;
    let doc = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        question.given = assumptions::read(&rt)?;
        rt.doc.clone().ok_or("no schematic loaded")?
    };
    let cancel = begin(&state);
    tauri::async_runtime::spawn_blocking(move || {
        with_progress(&app, "Waveform", &cancel, |go_on| {
            waveform::judge_while(&doc, &copper, &question, go_on)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The nets between a controller and its memory.
#[tauri::command]
pub async fn judge_memory(
    app: AppHandle,
    mut question: MemoryQuestion,
    state: State<'_, AppRuntimeState>,
) -> Result<MemoryReport, String> {
    let copper = board_facts(&state.rt)
        .copper
        .ok_or("The project has no board")?;
    let doc = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        question.given = assumptions::read(&rt)?;
        rt.doc.clone().ok_or("no schematic loaded")?
    };
    let cancel = begin(&state);
    tauri::async_runtime::spawn_blocking(move || {
        with_progress(&app, "Memory", &cancel, |go_on| {
            memory::judge_while(&doc, &copper, &question, go_on)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
