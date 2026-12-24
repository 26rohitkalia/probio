//! Instruments about the supplies: battery life, power-up, and what happens on a bad day.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use probio_app_core::substitute::{self, Substitute, SubstituteReport};
use probio_kicad::{Battery, PowerMode, ProbioConfig};
use probio_sim::{AbuseResult, AnalysisConfig, BatteryLife, Bench, PowerUp};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use super::analyses::limits_file;
use super::sweeps::{bench_of, over_time};
use crate::state::{emit_progress, AppRuntimeState};
use crate::worker_pool::spawn_worker_pool_for;

/// Work on the open circuit away from the window's thread.
async fn on_bench<T: Send + 'static>(
    state: &AppRuntimeState,
    over: Option<f64>,
    runs: usize,
    work: impl FnOnce(&Bench) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel = Arc::clone(&state.cancel_flag);
    let (doc, opts, path, stop) = bench_of(state)?;
    let analysis = over.map_or_else(
        || over_time(stop),
        |stop_s| AnalysisConfig::Transient {
            step_s: stop_s / 2000.0,
            stop_s,
            start_s: 0.0,
            max_step_s: Some(stop_s / 1000.0),
            uic: false,
        },
    );
    tauri::async_runtime::spawn_blocking(move || {
        work(&Bench {
            doc: &doc,
            opts: &opts,
            analysis: &analysis,
            pool: &spawn_worker_pool_for(path.as_deref(), runs)?,
            cancel: cancel.as_ref(),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatterySetup {
    pub battery: Option<Battery>,
    pub modes: Vec<PowerMode>,
}

/// The battery and the modes, from the project's `probio.toml`.
#[tauri::command]
pub fn load_battery(state: State<'_, AppRuntimeState>) -> Result<BatterySetup, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    match limits_file(&rt) {
        Some(file) if file.is_file() => ProbioConfig::load(&file)
            .map(|c| BatterySetup {
                battery: c.battery,
                modes: c.modes,
            })
            .map_err(|e| format!("{} can't be read: {e}", file.display())),
        Some(_) => Ok(BatterySetup::default()),
        None => Ok(rt.battery.clone()),
    }
}

/// How long the battery lasts. What was asked is kept with the project.
#[tauri::command]
pub async fn run_battery_life(
    battery: Battery,
    modes: Vec<PowerMode>,
    state: State<'_, AppRuntimeState>,
) -> Result<BatteryLife, String> {
    let runs = modes.len();
    let (asked, asked_modes) = (battery.clone(), modes.clone());
    let life = on_bench(&state, None, runs, move |bench| {
        bench.battery_life(
            &asked_modes,
            asked.amp_hours,
            asked.always_amps,
            asked.net.as_deref(),
        )
    })
    .await?;
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    if let Some(file) = limits_file(&rt) {
        ProbioConfig::save_battery(&file, &battery, &modes)
            .map_err(|e| format!("{} can't be written: {e}", file.display()))?;
    }
    rt.battery = BatterySetup {
        battery: Some(battery),
        modes,
    };
    Ok(life)
}

/// When each supply comes up if everything from outside rises in `rise_s`.
#[tauri::command]
pub async fn run_power_up(
    rise_s: f64,
    stop_s: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<PowerUp, String> {
    if !(stop_s > rise_s && stop_s.is_finite()) {
        return Err("Watch for longer than the supply takes to rise".to_string());
    }
    on_bench(&state, Some(stop_s), 2, move |bench| {
        bench.power_up(rise_s, 1200)
    })
    .await
}

/// Reversed, plugged in live, shorted, and hit by static.
#[tauri::command]
pub async fn run_abuse(
    app: AppHandle,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<AbuseResult>, String> {
    const JOB: &str = "Abuse Tests";
    on_bench(&state, None, 16, move |bench| {
        let results = bench.abuse(|done, total| {
            let doing = format!("{done} of {total} tests");
            emit_progress(&app, JOB, done, total, &doing, false);
        })?;
        emit_progress(&app, JOB, results.len(), results.len(), "Done", true);
        Ok(results)
    })
    .await
}

/// Run the board with another part in the place of one, and say what that changes.
#[tauri::command]
pub async fn try_substitute(
    substitute: Substitute,
    state: State<'_, AppRuntimeState>,
) -> Result<SubstituteReport, String> {
    let limits = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?
        .limits
        .clone();
    on_bench(&state, None, 1, move |bench| {
        substitute::try_substitute(bench, &substitute, &limits)
    })
    .await
}
