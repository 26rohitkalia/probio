//! How warm the open board gets with what the last run sends through it, and what would cool it.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use probio_sim::checks::BoardFlows;
use probio_sim::copper::cooling::{BoardHeat, HeatFix, Pulse, Surroundings};
use tauri::{AppHandle, Emitter, State};

use super::assumptions;
use crate::state::{board_facts, emit_progress, AppRuntimeState, STOPPED};

const JOB: &str = "Board Temperature";

/// Solve the board in the surroundings that the project's assumptions say. The answer goes out as the event `board-heat` as soon as it is
/// known, how it warms in time as `board-heat-time`, and what would cool the hottest place is returned once that was solved too.
#[tauri::command]
pub async fn run_board_heat(
    app: AppHandle,
    state: State<'_, AppRuntimeState>,
    pulse: Pulse,
) -> Result<Vec<HeatFix>, String> {
    let pulse = pulse.checked()?;
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel = Arc::clone(&state.cancel_flag);
    let (doc, run, given) = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        (
            rt.doc.clone().ok_or("no schematic loaded")?,
            rt.last_flows.clone(),
            assumptions::read(&rt)?,
        )
    };
    // Without a run, there is still what the user says.
    let (copper, flows) = match run {
        Some(run) => (run.copper, run.flows),
        None => (
            board_facts(&state.rt)
                .copper
                .ok_or("The project has no board")?,
            Arc::new(BoardFlows::default()),
        ),
    };
    let mut around = Surroundings::given(&given);
    let parts = &copper.layout.footprints;
    around
        .watts
        .retain(|p, _| parts.iter().any(|f| f.reference == *p));
    let around = around.checked()?;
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
        if tell(0.1, "Following the board in time…") {
            app.emit("board-heat-time", solved.in_time(pulse))
                .map_err(|e| e.to_string())?;
        }
        let found = solved
            .improve(&mut |share| tell(0.3 + 0.7 * share, "Evaluating cooling options…"))
            .ok_or_else(|| STOPPED.to_string());
        let end = if found.is_ok() { "Done" } else { STOPPED };
        emit_progress(&app, JOB, 100, 100, end, true);
        found
    })
    .await
    .map_err(|e| e.to_string())?
}
