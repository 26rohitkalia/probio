//! Noise, DC sweep, loop gain, and pass/fail limits.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use probio_core::ComponentId;
use probio_kicad::design_block::limits_on_sheets;
use probio_kicad::{
    parent_dir, ChipLoad, ComponentClass, ProbioConfig, SchematicDocument, SpecAssertion,
};
use probio_sim::converters::ConverterGiven;
use probio_sim::{
    bench_signals, loop_break_points, run_dc_sweep, run_loop_gain, run_noise, source_references,
    DcSweepResult, DeckOptions, LoopBreakPoint, LoopGainResult, NoiseResult, SpecResult,
    SweepVariable, WarmWorkerClient,
};
use serde::Serialize;
use tauri::State;

use crate::state::{board_facts, AppRuntimeState, DesktopRuntime};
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
    let bench: Vec<_> = rt
        .virtual_stimuli
        .iter()
        .map(|s| s.element.clone())
        .collect();
    let is = |class| {
        doc.components
            .iter()
            .filter(move |c| ComponentClass::classify(c) == class)
    };
    Ok(AnalysisInputs {
        sources: source_references(doc)
            .into_iter()
            .chain(bench_signals(&bench).into_iter().map(|(name, _)| name))
            .collect(),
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
    given: ConverterGiven,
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
            &given,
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
    /// Limits that came on the sheets, with a design block, and are not in the file yet.
    pub offered: Vec<SpecAssertion>,
}

pub(super) fn limits_file(rt: &DesktopRuntime) -> Option<PathBuf> {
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
        offered: rt
            .doc
            .as_ref()
            .map_or_else(Vec::new, |d| limits_on_sheets(d, &rt.limits)),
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

/// What chips draw, from the project's `probio.toml`. Also gets the board's copper ready.
#[tauri::command]
pub fn load_chip_loads(state: State<'_, AppRuntimeState>) -> Result<Vec<ChipLoad>, String> {
    let loads = {
        let mut rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.loads = read_loads(&rt)?;
        rt.loads.clone()
    };
    let shared = Arc::clone(&state.rt);
    std::thread::spawn(move || {
        if let Some(copper) = board_facts(&shared).copper {
            copper.warm_up();
        }
    });
    Ok(loads)
}

/// Set what a chip draws from one of its supplies, or forget it.
#[tauri::command]
pub fn set_chip_load(
    part: String,
    net: String,
    amps: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<ChipLoad>, String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    store_load(&mut rt, &part, &net, amps)?;
    Ok(rt.loads.clone())
}

fn read_loads(rt: &DesktopRuntime) -> Result<Vec<ChipLoad>, String> {
    match limits_file(rt) {
        Some(file) if file.is_file() => ProbioConfig::load(&file)
            .map(|c| c.loads)
            .map_err(|e| format!("{} can't be read: {e}", file.display())),
        Some(_) => Ok(Vec::new()),
        None => Ok(rt.loads.clone()),
    }
}

/// Change one load, on top of whatever the file says by now.
fn store_load(
    rt: &mut DesktopRuntime,
    part: &str,
    net: &str,
    amps: Option<f64>,
) -> Result<(), String> {
    let mut loads = read_loads(rt)?;
    let at = loads.iter().position(|l| l.part == part && l.net == net);
    match (at, amps.filter(|a| a.is_finite())) {
        (Some(i), Some(a)) => loads[i].amps = a,
        (Some(i), None) => drop(loads.remove(i)),
        (None, Some(amps)) => loads.push(ChipLoad {
            part: part.to_string(),
            net: net.to_string(),
            amps,
        }),
        (None, None) => {}
    }
    if loads != rt.loads || at.is_some() {
        if let Some(file) = limits_file(rt) {
            ProbioConfig::save_loads(&file, &loads)
                .map_err(|e| format!("{} can't be written: {e}", file.display()))?;
        }
    }
    rt.loads = loads;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_chip_draws_is_kept_in_the_project() {
        let dir = std::env::temp_dir().join(format!("probio_draws_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut rt = DesktopRuntime {
            current_path: Some(dir.join("board.kicad_sch")),
            ..DesktopRuntime::default()
        };
        store_load(&mut rt, "U1", "+5V", Some(0.1)).unwrap();
        store_load(&mut rt, "U1", "+5V", Some(0.2)).unwrap();
        store_load(&mut rt, "U2", "+3V3", Some(0.3)).unwrap();
        assert_eq!(rt.added_elements().len(), 2);
        store_load(&mut rt, "U2", "+3V3", None).unwrap();
        let kept = read_loads(&rt).unwrap();
        assert_eq!(kept.len(), 1);
        assert!((kept[0].amps - 0.2).abs() < 1e-12);
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
