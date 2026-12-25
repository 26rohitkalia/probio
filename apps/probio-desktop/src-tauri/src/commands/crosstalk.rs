//! What neighbouring tracks do to a net of the open board.

use probio_sim::copper::crosstalk::{judge, CrosstalkQuestion, CrosstalkReport};
use tauri::State;

use super::assumptions;
use crate::state::{board_facts, AppRuntimeState};

/// Judge a net, or find the one that suffers most, with the swings and edges of the last run.
#[tauri::command]
pub async fn judge_crosstalk(
    mut question: CrosstalkQuestion,
    state: State<'_, AppRuntimeState>,
) -> Result<CrosstalkReport, String> {
    let copper = board_facts(&state.rt)
        .copper
        .ok_or("There is no board yet")?;
    let (doc, plot) = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        question.given = assumptions::read(&rt)?;
        let doc = rt.doc.clone().ok_or("no schematic loaded")?;
        (doc, rt.last_plot.clone())
    };
    tauri::async_runtime::spawn_blocking(move || judge(&doc, &copper, plot.as_ref(), &question))
        .await
        .map_err(|e| e.to_string())?
}
