//! What neighbouring tracks do to a net of the open board.

use probio_sim::copper::crosstalk::{judge_while, CrosstalkQuestion, CrosstalkReport};
use tauri::{AppHandle, State};

use super::assumptions;
use crate::state::{begin, board_facts, with_progress, AppRuntimeState};

/// Judge a net, or find the one that suffers most, with the swings and edges of the last run.
#[tauri::command]
pub async fn judge_crosstalk(
    app: AppHandle,
    mut question: CrosstalkQuestion,
    state: State<'_, AppRuntimeState>,
) -> Result<CrosstalkReport, String> {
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
    let cancel = begin(&state);
    tauri::async_runtime::spawn_blocking(move || {
        with_progress(&app, "Crosstalk", &cancel, |go_on| {
            judge_while(&doc, &copper, plot.as_ref(), &question, go_on)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
