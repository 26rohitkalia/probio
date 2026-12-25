//! Design Review: what each tool says about the layout without being asked anything.

use std::sync::atomic::{AtomicU64, Ordering};

use probio_sim::copper::review::{review, Area, AreaReview, Reviewed};
use tauri::State;

use super::assumptions;
use crate::state::{board_facts, AppRuntimeState, STOPPED};

/// The last one that was asked for. A newer one ends it.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// Judge one area with what the last run sent through the board.
#[tauri::command]
pub async fn review_layout(
    area: Area,
    state: State<'_, AppRuntimeState>,
) -> Result<AreaReview, String> {
    let mine = ASKED.fetch_add(1, Ordering::SeqCst) + 1;
    let now = board_facts(&state.rt)
        .copper
        .ok_or("There is no board yet")?;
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
        };
        review(area, of, &mut || ASKED.load(Ordering::Relaxed) == mine).ok_or(STOPPED.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
