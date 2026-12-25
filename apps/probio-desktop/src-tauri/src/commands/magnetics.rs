//! What the current of the last run does to the core and the winding of an inductor.

use probio_core::Unit;
use probio_sim::magnetics::{loaded_inductors, CoreReport, Question};
use tauri::State;

use crate::state::AppRuntimeState;

/// Judge one inductor. Without a name, the hardest worked one.
#[tauri::command]
pub async fn judge_inductor(
    question: Question,
    state: State<'_, AppRuntimeState>,
) -> Result<CoreReport, String> {
    let found = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let doc = rt.doc.as_ref().ok_or("no schematic loaded")?;
        let plot = rt
            .last_plot
            .as_ref()
            .filter(|p| p.x_unit == Unit::Second && !p.is_complex)
            .ok_or("Run a transient simulation first")?;
        loaded_inductors(doc, plot, &rt.ammeter_branches)
    };
    tauri::async_runtime::spawn_blocking(move || question.answer(&found))
        .await
        .map_err(|e| e.to_string())?
}
