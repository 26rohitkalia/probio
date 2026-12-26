//! The pairs of the open board that carry USB, Ethernet and the like.

use probio_sim::copper::pairs::{judge_while, PairQuestion, PairReport};
use tauri::{AppHandle, State};

use super::assumptions;
use crate::state::{begin, board_facts, with_progress, AppRuntimeState};

/// Judge a pair, or find the one that is worst off.
#[tauri::command]
pub async fn judge_pairs(
    app: AppHandle,
    mut question: PairQuestion,
    state: State<'_, AppRuntimeState>,
) -> Result<PairReport, String> {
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
        with_progress(&app, "Differential Pairs", &cancel, |go_on| {
            judge_while(&doc, &copper, &question, go_on)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
