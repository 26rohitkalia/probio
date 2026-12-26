//! The impedance of a net along its tracks, and the width that would be right.

use probio_sim::copper::impedance::{
    choices, edge_on, judge, ImpedanceQuestion, ImpedanceReport, NetChoice,
};
use tauri::State;

use super::assumptions;
use crate::state::{board_facts, AppRuntimeState};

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
