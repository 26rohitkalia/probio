//! How warm the open board gets with what the last run sends through it, and what would cool it.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use probio_sim::checks::BoardFlows;
use probio_sim::copper::cooling::{BoardHeat, HeatFix, Surroundings};
use tauri::{AppHandle, Emitter, State};

use crate::state::{board_facts, emit_progress, AppRuntimeState, STOPPED};

const JOB: &str = "Board Temperature";

/// Solve the board with air of so many °C around it. `watts` is the heat of parts by name, in place
/// of what the simulation gives. The answer goes out as the event `board-heat` as soon as it is
/// known, and what would cool the hottest place is returned once that was solved too.
#[tauri::command]
pub async fn run_board_heat(
    air_c: f64,
    limit_c: f64,
    watts: BTreeMap<String, f64>,
    app: AppHandle,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<HeatFix>, String> {
    let around = Surroundings {
        air_c,
        limit_c,
        watts,
    }
    .checked()?;
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel = Arc::clone(&state.cancel_flag);
    let (doc, run) = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        (
            rt.doc.clone().ok_or("no schematic loaded")?,
            rt.last_flows.clone(),
        )
    };
    // Without a run, there is still what the user says.
    let (copper, flows) = match run {
        Some(run) => (run.copper, run.flows),
        None => (
            board_facts(&state.rt)
                .copper
                .ok_or("There is no board yet")?,
            Arc::new(BoardFlows::default()),
        ),
    };
    tauri::async_runtime::spawn_blocking(move || {
        let tell = |share: f64, doing: &str| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let step = (share.clamp(0.0, 1.0) * 100.0) as usize;
            emit_progress(&app, JOB, step.clamp(1, 99), 100, doing, false);
            !cancel.load(Ordering::SeqCst)
        };
        tell(0.0, "Solving the board…");
        let solved = BoardHeat::new(&doc, &copper, &flows, around);
        app.emit("board-heat", &solved.report)
            .map_err(|e| e.to_string())?;
        let found = solved
            .improve(&mut |share| tell(0.3 + 0.7 * share, "Trying what would cool it…"))
            .ok_or_else(|| STOPPED.to_string());
        let end = if found.is_ok() { "Done" } else { STOPPED };
        emit_progress(&app, JOB, 100, 100, end, true);
        found
    })
    .await
    .map_err(|e| e.to_string())?
}
