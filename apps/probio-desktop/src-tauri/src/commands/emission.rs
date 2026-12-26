//! The most the open board can radiate with its cables, and the net to blame.

use probio_sim::copper::emission::{signals_of, EmissionQuestion, EmissionReport, EmissionStudy};
use tauri::State;

use super::assumptions;
use crate::state::{board_facts, AppRuntimeState};

/// Judge the open board, with the signals of the last run and what the user says about others.
#[tauri::command]
pub async fn study_emissions(
    mut question: EmissionQuestion,
    state: State<'_, AppRuntimeState>,
) -> Result<EmissionReport, String> {
    let copper = board_facts(&state.rt)
        .copper
        .ok_or("The project has no board")?;
    let (doc, found) = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let doc = rt.doc.clone().ok_or("no schematic loaded")?;
        question = question.with(&assumptions::read(&rt)?, &doc);
        let found = signals_of(&doc, rt.last_plot.as_ref(), &question.signals);
        (doc, found)
    };
    tauri::async_runtime::spawn_blocking(move || {
        let study = EmissionStudy::with_signals(&doc, &copper, found, &question)?;
        Ok(study.report(&question.tried))
    })
    .await
    .map_err(|e| e.to_string())?
}
