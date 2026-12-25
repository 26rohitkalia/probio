//! One file with the result, for someone who doesn't have Probio.

use std::time::{SystemTime, UNIX_EPOCH};

use probio_app_core::share::{page, Shared};
use probio_kicad::SpecAssertion;
use probio_sim::{SpecResult, ValueChange};
use serde::Deserialize;
use serde_json::Value;
use tauri::{AppHandle, State};

use super::kicad::save_export_file;
use crate::state::AppRuntimeState;

/// What the window knows about the run.
#[derive(Debug, Deserialize)]
pub struct ShareArgs {
    title: String,
    checks: Value,
    limits: Vec<(SpecAssertion, Option<SpecResult>)>,
    probes: Vec<String>,
    changes: Vec<ValueChange>,
    stand_ins: Vec<String>,
    notes: String,
}

/// Ask where to save it. None if the user changed their mind.
#[tauri::command]
pub async fn share_result(
    app: AppHandle,
    args: ShareArgs,
    state: State<'_, AppRuntimeState>,
) -> Result<Option<String>, String> {
    let name = format!("{}_result.html", args.title.trim().replace(' ', "_"));
    let made = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
    let html = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let (doc, _) = rt.bench()?;
        let shared = Shared {
            title: args.title,
            made,
            checks: args.checks,
            limits: args.limits,
            probes: args.probes,
            changes: args.changes,
            stand_ins: args.stand_ins,
            notes: args.notes,
        };
        page(&shared, &doc, rt.last_plot.as_ref())
    };
    save_export_file(app, name, html, Some(false)).await
}
