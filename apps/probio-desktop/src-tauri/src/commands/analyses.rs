//! Noise, DC sweep, loop gain, and pass/fail limits.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use probio_core::ComponentId;
use probio_kicad::{parent_dir, ComponentClass, ProbioConfig, SchematicDocument, SpecAssertion};
use probio_sim::{
    loop_break_points, run_dc_sweep, run_loop_gain, run_noise, source_references, DcSweepResult,
    DeckOptions, LoopBreakPoint, LoopGainResult, NoiseResult, SpecResult, SweepVariable,
    WarmWorkerClient,
};
use serde::Serialize;
use tauri::State;

use crate::state::{AppRuntimeState, DesktopRuntime};
use crate::worker_pool::spawn_fresh_worker_for;

/// Result plus how long it took.
#[derive(Debug, Serialize)]
pub struct Timed<T: Serialize> {
    #[serde(flatten)]
    pub result: T,
    pub elapsed_ms: f64,
}

/// What the analyses can be pointed at in the open schematic.
#[derive(Debug, Serialize)]
pub struct AnalysisInputs {
    pub sources: Vec<String>,
    pub resistors: Vec<String>,
    pub loop_points: Vec<LoopBreakPoint>,
    /// Built-in op-amp models have no noise of their own, which a noise result should say.
    pub has_op_amps: bool,
}

/// Run one analysis of the circuit as it is on screen, off the UI thread, in its own worker.
async fn analyse<T, F>(state: State<'_, AppRuntimeState>, run: F) -> Result<Timed<T>, String>
where
    T: Serialize + Send + 'static,
    F: FnOnce(
            &mut WarmWorkerClient,
            &SchematicDocument,
            &DeckOptions,
            &std::sync::atomic::AtomicBool,
        ) -> Result<T, String>
        + Send
        + 'static,
{
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel = Arc::clone(&state.cancel_flag);
    let (doc, opts, path) = {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let (doc, opts) = rt.bench()?;
        (doc, opts, rt.current_path.clone())
    };
    tauri::async_runtime::spawn_blocking(move || {
        let started = Instant::now();
        let mut worker = spawn_fresh_worker_for(path.as_deref())?;
        let result = run(&mut worker, &doc, &opts, &cancel)?;
        Ok(Timed {
            result,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

fn frequency_range(start: f64, stop: f64) -> Result<(f64, f64), String> {
    if start > 0.0 && stop > start && stop.is_finite() {
        Ok((start, stop))
    } else {
        Err("the start frequency must be above zero and below the stop frequency".to_string())
    }
}

#[tauri::command]
pub fn analysis_inputs(state: State<'_, AppRuntimeState>) -> Result<AnalysisInputs, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt.doc.as_ref().ok_or("no schematic loaded")?;
    let is = |class| {
        doc.components
            .iter()
            .filter(move |c| ComponentClass::classify(c) == class)
    };
    Ok(AnalysisInputs {
        sources: source_references(doc),
        resistors: is(ComponentClass::Resistor)
            .map(|c| c.reference.clone())
            .collect(),
        loop_points: loop_break_points(doc),
        has_op_amps: is(ComponentClass::OpAmp).next().is_some(),
    })
}

#[tauri::command]
pub async fn run_noise_spice(
    output_net: String,
    source: String,
    f_start_hz: f64,
    f_stop_hz: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<Timed<NoiseResult>, String> {
    let range = frequency_range(f_start_hz, f_stop_hz)?;
    analyse(state, move |w, doc, opts, cancel| {
        run_noise(w, doc, opts, &output_net, &source, range, Some(cancel))
    })
    .await
}

#[tauri::command]
pub async fn run_dc_sweep_spice(
    variable: SweepVariable,
    start: f64,
    stop: f64,
    points: usize,
    nets: Vec<String>,
    parts: Vec<String>,
    state: State<'_, AppRuntimeState>,
) -> Result<Timed<DcSweepResult>, String> {
    analyse(state, move |w, doc, opts, cancel| {
        let range = (start, stop, points);
        run_dc_sweep(w, doc, opts, &variable, range, &nets, &parts, Some(cancel))
    })
    .await
}

#[tauri::command]
pub async fn run_loop_gain_spice(
    component: u32,
    pin: String,
    f_start_hz: f64,
    f_stop_hz: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<Timed<LoopGainResult>, String> {
    let range = frequency_range(f_start_hz, f_stop_hz)?;
    analyse(state, move |w, doc, opts, cancel| {
        run_loop_gain(
            w,
            doc,
            opts,
            ComponentId(component),
            &pin,
            range,
            Some(cancel),
        )
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct LimitsPayload {
    pub limits: Vec<SpecAssertion>,
    /// Verdicts on the last simulation, in the same order. `None`: about another analysis.
    pub results: Vec<Option<SpecResult>>,
    /// File the limits live in, or `None` for a built-in circuit.
    pub file: Option<String>,
}

fn limits_file(rt: &DesktopRuntime) -> Option<PathBuf> {
    rt.current_path
        .as_deref()
        .map(|p| parent_dir(p).join("probio.toml"))
}

/// Limits in the project's `probio.toml`. A missing file simply has none.
fn read_limits(rt: &DesktopRuntime) -> Result<Vec<SpecAssertion>, String> {
    match limits_file(rt) {
        Some(file) if file.is_file() => ProbioConfig::load(&file)
            .map(|c| c.specs)
            .map_err(|e| format!("{} can't be read: {e}", file.display())),
        Some(_) => Ok(Vec::new()),
        None => Ok(rt.limits.clone()),
    }
}

fn payload(rt: &DesktopRuntime) -> LimitsPayload {
    LimitsPayload {
        limits: rt.limits.clone(),
        results: rt.last_plot.as_ref().map_or_else(
            || vec![None; rt.limits.len()],
            |plot| rt.evaluate_limits(plot, &rt.ammeter_branches),
        ),
        file: limits_file(rt).map(|f| f.display().to_string()),
    }
}

/// Read the limits again, picking up edits made outside the app.
#[tauri::command]
pub fn load_limits(state: State<'_, AppRuntimeState>) -> Result<LimitsPayload, String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.limits = read_limits(&rt)?;
    Ok(payload(&rt))
}

#[tauri::command]
pub fn save_limits(
    limits: Vec<SpecAssertion>,
    state: State<'_, AppRuntimeState>,
) -> Result<LimitsPayload, String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    store_limits(&mut rt, limits)?;
    Ok(payload(&rt))
}

/// Save the limits, unless the file no longer holds the ones that were edited.
fn store_limits(rt: &mut DesktopRuntime, limits: Vec<SpecAssertion>) -> Result<(), String> {
    let on_disk = read_limits(rt)?;
    if on_disk != rt.limits {
        rt.limits = on_disk;
        return Err("probio.toml was changed outside Probio. It has been reloaded; please make your change again.".to_string());
    }
    if let Some(file) = limits_file(rt) {
        ProbioConfig::save_specs(&file, &limits)
            .map_err(|e| format!("{} can't be written: {e}", file.display()))?;
    }
    rt.limits = limits;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_live_in_the_project_and_outside_edits_are_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("probio_limits_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut rt = DesktopRuntime {
            current_path: Some(dir.join("board.kicad_sch")),
            ..DesktopRuntime::default()
        };
        let limit = |max| SpecAssertion {
            name: "Rail".to_string(),
            expression: "V(out)".to_string(),
            min: None,
            max: Some(max),
            unit: None,
            analysis: Some("tran".to_string()),
        };
        assert!(read_limits(&rt).unwrap().is_empty());
        store_limits(&mut rt, vec![limit(5.5)]).unwrap();
        assert_eq!(read_limits(&rt).unwrap(), [limit(5.5)]);
        assert_eq!(payload(&rt).results, [None], "nothing has been run yet");

        let file = dir.join("probio.toml");
        let edited = std::fs::read_to_string(&file)
            .unwrap()
            .replace("5.5", "4.5");
        std::fs::write(&file, &edited).unwrap();
        assert!(store_limits(&mut rt, vec![limit(9.0)])
            .unwrap_err()
            .contains("outside"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), edited);
        assert_eq!(rt.limits, [limit(4.5)]);

        // A built-in circuit has no file; its limits stay in memory.
        rt.current_path = None;
        store_limits(&mut rt, vec![limit(1.0)]).unwrap();
        assert_eq!(read_limits(&rt).unwrap(), [limit(1.0)]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
