//! What a proposed fix does elsewhere, for the one that somebody looks at.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use probio_sim::checks::effects::{effects_of, Design, Effects, Proposal};
use tauri::{AppHandle, State};

use super::assumptions;
use super::sweeps::{bench_of, over_time};
use crate::state::{board_facts, emit_progress, AppRuntimeState, STOPPED};
use crate::worker_pool::spawn_worker_pool_for;

const JOB: &str = "Side Effects";
/// Runs at the same time: the circuit with and without the change.
const RUNS: usize = 2;

/// The last one that was asked for. A newer one ends it.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// Run the checks that a change can reach, before and after it.
#[tauri::command]
pub async fn fix_effects(
    proposal: Proposal,
    app: AppHandle,
    state: State<'_, AppRuntimeState>,
) -> Result<Effects, String> {
    let mine = ASKED.fetch_add(1, Ordering::SeqCst) + 1;
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel = Arc::clone(&state.cancel_flag);
    let (doc, opts, path, stop) = bench_of(&state)?;
    let copper = board_facts(&state.rt).copper;
    let (plot, run, limits, given) = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        (
            rt.last_plot.clone(),
            rt.last_flows.clone(),
            rt.limits.clone(),
            assumptions::read(&rt)?,
        )
    };
    tauri::async_runtime::spawn_blocking(move || {
        let flows = run.as_ref().map(|r| &*r.flows);
        let mut step = 0;
        let found = effects_of(
            &Design {
                doc: &doc,
                copper: copper.as_deref(),
                flows,
                plot: plot.as_ref(),
                given: &given,
                limits: &limits,
                opts: &opts,
                analysis: &over_time(stop),
                pool: &|| spawn_worker_pool_for(path.as_deref(), RUNS),
                cancel: &cancel,
            },
            &proposal,
            &mut |doing| {
                // How many steps there are is not known, so it only gets closer to the end.
                step += 1;
                emit_progress(&app, JOB, 100 * step / (step + 20), 100, doing, false);
                ASKED.load(Ordering::Relaxed) == mine && !cancel.load(Ordering::SeqCst)
            },
        );
        let end = if found.is_ok() { "Done" } else { STOPPED };
        emit_progress(&app, JOB, 100, 100, end, true);
        found
    })
    .await
    .map_err(|e| e.to_string())?
}
