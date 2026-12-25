//! The pairs of the open board that carry USB, Ethernet and the like.

use probio_sim::copper::pairs::{judge, PairQuestion, PairReport};
use tauri::State;

use super::assumptions;
use crate::state::{board_facts, AppRuntimeState};

/// Judge a pair, or find the one that is worst off.
#[tauri::command]
pub async fn judge_pairs(
    mut question: PairQuestion,
    state: State<'_, AppRuntimeState>,
) -> Result<PairReport, String> {
    let copper = board_facts(&state.rt)
        .copper
        .ok_or("There is no board yet")?;
    let doc = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        question.given = assumptions::read(&rt)?;
        rt.doc.clone().ok_or("no schematic loaded")?
    };
    tauri::async_runtime::spawn_blocking(move || judge(&doc, &copper, &question))
        .await
        .map_err(|e| e.to_string())?
}
