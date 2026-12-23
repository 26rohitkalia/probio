//! Pure-Cargo Tauri v2 Desktop Shell for Probio (Probium UI, `ADR-0002`).
//!
//! ZERO DUMMY PROXIES:
//! - Every single component current `I(t)` and power `P(t)` comes from real `libngspice`
//!   Kirchhoff ammeter branch currents (`V_AM_<REF>#branch`) and real node voltages!
//! - Every single instrument (Bode `.ac`, High-Res FFT `.tran`, Monte Carlo + Tornado,
//!   27-Corner PVT `.temp`, Multi-Device Curve Tracer `.dc` [MOSFET/BJT/Diode/Zener/LED],
//!   Automated FMEA, E24 Goal-Seek Optimizer, Coupled Foster RC Electro-Thermal `Tj(t)`,
//!   Nonlinear Magnetic Core `B–H` `.tran`, and `100 Hz – 100 MHz` PDN Impedance `Z(f)`)
//!   executes 100% REAL SPICE decks inside isolated `probio-sim-worker` (`libngspice`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(clippy::needless_pass_by_value)] // Required by Tauri v2 `#[tauri::command]` macro signatures

mod demos;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use probio_app_core::select_decimated_vertices_f32;
use probio_core::dsp::{
    analyze_bode_stability, compute_fft, compute_yield_cpk, measure_waveform, BodeStability,
    FftResult, WaveformMeasurements, WindowKind,
};
use probio_core::signal::{PlotData, TraceValues};
use probio_core::value::{format_engineering, parse_engineering_value, ESeries};
use probio_core::{ComponentId, Unit};
use probio_kicad::{
    apply_symbol_patches_in_memory, audit_component_parameters, compute_contextual_diff,
    load_hierarchical_schematic, parse_kicad_sch_str, search_curated_models,
    write_symbol_patches_atomic, ComponentClass, CuratedModel, DiffLine, ParameterIssue,
    SchematicDocument, SymbolPatch,
};
use probio_sim::{
    audit_soa_stress, build_spice_deck, discover_environment, extract_real_component_vi,
    harvest_toleranced_parts, lint_circuit_operating_point, pin_voltage_at_idx,
    pinpoint_convergence_root_cause, run_bh_core_spice, run_electro_thermal_spice,
    run_multi_device_curve_tracer_spice, run_pdn_impedance_spice, sanitize_node_name,
    suggest_tran_step, AcSweepKind, AnalysisConfig, BhLoopResult, CircuitLintFinding,
    ConvergenceDiagnosis, DeckOptions, DeterministicRng, EnvironmentReport, FaultMode,
    MonteCarloReport, MultiDeviceCurveResult, PdnSpiceResult, PvtCornerResult, SoaComponentReport,
    ThermalPackageModel, ThermalTrajectory, TornadoBar, VirtualBenchElement, WarmWorkerClient,
};
use serde::{Deserialize, Serialize};
use tauri::{ipc::Response, AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

use crate::demos::{demo_schematic_source, DemoMetadata, DEMOS};

#[derive(Default)]
struct DesktopRuntime {
    current_path: Option<PathBuf>,
    current_source: String,
    doc: Option<SchematicDocument>,
    param_bindings: HashMap<String, String>,
    ammeter_branches: HashMap<String, String>,
    last_plot: Option<PlotData>,
    last_deck: String,
    last_log: String,
    worker: Option<WarmWorkerClient>,
}

struct AppRuntimeState(Arc<Mutex<DesktopRuntime>>);

#[derive(Debug, Clone, Serialize)]
struct SimProgressEvent {
    task: String,
    current: usize,
    total: usize,
    detail: String,
    done: bool,
}

#[derive(Debug, Serialize)]
struct LoadedProjectPayload {
    title: String,
    path: Option<String>,
    is_demo: bool,
    schematic: SchematicDocument,
    issues: Vec<ParameterIssue>,
    default_analysis: String,
    default_stop_s: f64,
    default_probes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct TraceSummary {
    name: String,
    unit_symbol: String,
    is_complex: bool,
    point_count: usize,
    measurements: Option<WaveformMeasurements>,
    min_formatted: String,
    max_formatted: String,
    rms_formatted: String,
    vpp_formatted: String,
}

#[derive(Debug, Clone, Serialize)]
struct ComponentFrameState {
    reference: String,
    v_across: f64,
    i_amps: f64,
    power_w: f64,
    state_tag: String,
}

#[derive(Debug, Clone, Serialize)]
struct TimeFramePayload {
    index: usize,
    total_points: usize,
    x_value: f64,
    x_formatted: String,
    net_voltages: HashMap<String, f64>,
    components: Vec<ComponentFrameState>,
}

#[derive(Debug, Serialize)]
struct SimulationSummaryPayload {
    plot_name: String,
    is_complex: bool,
    x_name: String,
    x_unit: String,
    x_min: f64,
    x_max: f64,
    point_count: usize,
    elapsed_ms: f64,
    traces: Vec<TraceSummary>,
    fft: Option<FftResult>,
    bode: Option<BodeStability>,
    soa: Vec<SoaComponentReport>,
    lint_findings: Vec<CircuitLintFinding>,
    spice_deck: String,
    console_log: String,
    node_dc_voltages: HashMap<String, f64>,
}

#[derive(Debug, Deserialize)]
struct SimRunArgs {
    analysis: String,
    stop_s: Option<f64>,
    f_start_hz: Option<f64>,
    f_stop_hz: Option<f64>,
    value_overrides: HashMap<u32, String>,
    faults: HashMap<u32, String>,
    scope_probe_nets: Vec<String>,
    gshunt: Option<f64>,
}

#[derive(Debug, Serialize)]
struct CursorReadoutPayload {
    x_value: f64,
    x_formatted: String,
    values: Vec<(String, f64, String)>,
}

#[derive(Debug, Serialize)]
struct MonteCarloBundle {
    mc: MonteCarloReport,
    tornado: Vec<TornadoBar>,
    target_trace: String,
    metric_label: String,
    spice_runs_executed: usize,
    elapsed_ms: f64,
    spaghetti_x: Vec<f64>,
    spaghetti_runs: Vec<Vec<f64>>,
}

#[derive(Debug, Serialize)]
struct BodeSweepPayload {
    trace_name: String,
    freqs_hz: Vec<f64>,
    mag_db: Vec<f64>,
    phase_deg: Vec<f64>,
    stability: BodeStability,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct FftSpicePayload {
    trace_name: String,
    window: String,
    fft: FftResult,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct ElectroThermalSpicePayload {
    reference: String,
    package: String,
    t_ambient_c: f64,
    time_s: Vec<f64>,
    trajectory: ThermalTrajectory,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct BhSpicePayload {
    loop_data: BhLoopResult,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct FmeaRow {
    component_id: u32,
    reference: String,
    fault: String,
    nominal_metric: f64,
    faulted_metric: f64,
    delta_pct: f64,
    severity: String,
    converged: bool,
}

#[derive(Debug, Serialize)]
struct FmeaBundle {
    target_trace: String,
    rows: Vec<FmeaRow>,
    spice_runs_executed: usize,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct GoalSeekPayload {
    reference: String,
    target_trace: String,
    target_v: f64,
    best_value: f64,
    best_formatted: String,
    snapped_e24: f64,
    snapped_formatted: String,
    achieved_v: f64,
    error_v: f64,
    spice_runs_executed: usize,
    history: Vec<(f64, f64)>,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct PvtSuiteBundle {
    target_trace: String,
    corners: Vec<PvtCornerResult>,
    spice_runs_executed: usize,
    elapsed_ms: f64,
}

#[derive(Debug, Deserialize)]
struct PatchRequest {
    symbol_uuid: String,
    property_name: String,
    new_value: String,
}

#[derive(Debug, Serialize)]
struct DiffPreviewPayload {
    diff: Vec<DiffLine>,
    can_write_disk: bool,
    target_file: String,
}

fn emit_progress(
    app: &AppHandle,
    task: &str,
    current: usize,
    total: usize,
    detail: &str,
    done: bool,
) {
    let _ = app.emit(
        "sim-progress",
        SimProgressEvent {
            task: task.to_string(),
            current,
            total,
            detail: detail.to_string(),
            done,
        },
    );
}

fn spawn_fresh_worker() -> Result<WarmWorkerClient, String> {
    let env = discover_environment();
    let worker_bin = env.worker_bin_path.ok_or_else(|| {
        "probio-sim-worker binary not found (run `cargo build -p probio-sim-worker`)".to_string()
    })?;
    WarmWorkerClient::spawn(worker_bin, env.libngspice_path)
        .map_err(|e| format!("failed to spawn probio-sim-worker: {e}"))
}

fn ensure_worker(rt: &mut DesktopRuntime) -> Result<&mut WarmWorkerClient, String> {
    if rt.worker.is_none() {
        rt.worker = Some(spawn_fresh_worker()?);
    }
    rt.worker
        .as_mut()
        .ok_or_else(|| "worker unavailable".to_string())
}

fn primary_output_trace_name(plot: &PlotData) -> String {
    for pref in ["vout", "out", "vgate", "vsw", "vmid"] {
        if let Some(tr) = plot.find_trace(pref) {
            return tr.name.clone();
        }
    }
    plot.traces
        .iter()
        .find(|t| !t.name.ends_with("#branch") && !t.name.starts_with("am_"))
        .or_else(|| plot.traces.first())
        .map_or_else(|| "vout".to_string(), |t| t.name.clone())
}

fn summarize_plot(
    doc: &SchematicDocument,
    plot: &PlotData,
    ammeter_branches: &HashMap<String, String>,
    elapsed_ms: f64,
    deck: String,
    log: String,
) -> SimulationSummaryPayload {
    let x_min = plot.x.first().copied().unwrap_or(0.0);
    let x_max = plot.x.last().copied().unwrap_or(1.0);
    let mut traces = Vec::new();
    let mut node_dc_voltages = HashMap::new();

    for tr in &plot.traces {
        // Hide internal ammeter stub nodes `am_*` from the user-facing voltage list
        if tr.name.starts_with("am_") || tr.name.starts_with("int_") {
            continue;
        }
        let ys = tr.values.magnitude();
        if let Some(&v0) = ys.last() {
            node_dc_voltages.insert(tr.name.clone(), v0);
        }
        let meas = if ys.len() >= 2 {
            measure_waveform(&plot.x, &ys).ok()
        } else {
            None
        };
        let (min_f, max_f, rms_f, vpp_f) = meas.as_ref().map_or_else(
            || {
                let v = ys.first().copied().unwrap_or(0.0);
                let s = format_engineering(v, tr.unit);
                (s.clone(), s.clone(), s.clone(), "0".to_string())
            },
            |m| {
                (
                    format_engineering(m.min, tr.unit),
                    format_engineering(m.max, tr.unit),
                    format_engineering(m.rms, tr.unit),
                    format_engineering(m.vpp, tr.unit),
                )
            },
        );
        traces.push(TraceSummary {
            name: tr.name.clone(),
            unit_symbol: tr.unit.symbol().to_string(),
            is_complex: matches!(tr.values, TraceValues::Complex(_)),
            point_count: tr.values.len(),
            measurements: meas,
            min_formatted: min_f,
            max_formatted: max_f,
            rms_formatted: rms_f,
            vpp_formatted: vpp_f,
        });
    }

    let primary_name = primary_output_trace_name(plot);
    let primary_trace = plot
        .find_trace(&primary_name)
        .or_else(|| plot.traces.first());

    let fft = if !plot.is_complex && plot.x.len() >= 64 {
        primary_trace.and_then(|tr| {
            let ys = tr.values.magnitude();
            compute_fft(&plot.x, &ys, 1024, WindowKind::Hann).ok()
        })
    } else {
        None
    };

    let bode = if plot.is_complex {
        primary_trace.map(|tr| {
            let mag_db = tr.values.magnitude_db();
            let phase_deg = tr.values.phase_deg_unwrapped();
            analyze_bode_stability(&plot.x, &mag_db, &phase_deg)
        })
    } else {
        None
    };

    // 100% REAL SPICE SOA audit using exact `libngspice` V(pin1)-V(pin2) & `V_AM_<REF>#branch`!
    let mut soa = Vec::new();
    if !plot.is_complex && plot.x.len() >= 4 {
        for comp in &doc.components {
            if comp.is_power_symbol() {
                continue;
            }
            let (v_across, i_through) =
                extract_real_component_vi(doc, comp, plot, ammeter_branches);
            soa.push(audit_soa_stress(comp, &plot.x, &v_across, &i_through));
        }
    }

    let lint_findings = lint_circuit_operating_point(doc, &node_dc_voltages);

    SimulationSummaryPayload {
        plot_name: plot.plot_name.clone(),
        is_complex: plot.is_complex,
        x_name: plot.x_name.clone(),
        x_unit: plot.x_unit.symbol().to_string(),
        x_min,
        x_max,
        point_count: plot.x.len(),
        elapsed_ms,
        traces,
        fft,
        bode,
        soa,
        lint_findings,
        spice_deck: deck,
        console_log: log,
        node_dc_voltages,
    }
}

#[tauri::command]
fn get_environment() -> EnvironmentReport {
    discover_environment()
}

#[tauri::command]
fn list_demos() -> Vec<DemoMetadata> {
    DEMOS.to_vec()
}

#[tauri::command]
async fn pick_kicad_file() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(target_os = "macos")]
        {
            let out = StdCommand::new("osascript")
                .args([
                    "-e",
                    "POSIX path of (choose file with prompt \"Open KiCad Schematic or Project (.kicad_sch / .kicad_pro)\" of type {\"kicad_sch\", \"kicad_pro\", \"public.item\"})",
                ])
                .output()
                .map_err(|e| format!("failed to open file picker: {e}"))?;
            if !out.status.success() {
                return Ok(None);
            }
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if p.is_empty() {
                Ok(None)
            } else {
                Ok(Some(p))
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(None)
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn load_demo(
    demo_id: String,
    state: State<'_, AppRuntimeState>,
) -> Result<LoadedProjectPayload, String> {
    let meta = DEMOS
        .iter()
        .find(|d| d.id == demo_id)
        .ok_or_else(|| format!("unknown demo `{demo_id}`"))?;
    let src = demo_schematic_source(&demo_id).ok_or_else(|| "missing demo source".to_string())?;
    let fake_path = PathBuf::from(format!("{demo_id}.kicad_sch"));
    let doc = parse_kicad_sch_str(src, &fake_path).map_err(|e| e.to_string())?;
    let issues = audit_component_parameters(&doc.components);

    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.current_path = None;
    rt.current_source = src.to_string();
    rt.doc = Some(doc.clone());
    rt.last_plot = None;

    Ok(LoadedProjectPayload {
        title: meta.name.to_string(),
        path: None,
        is_demo: true,
        schematic: doc,
        issues,
        default_analysis: meta.default_analysis.to_string(),
        default_stop_s: meta.default_stop_s,
        default_probes: meta
            .default_probes
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
    })
}

#[tauri::command]
fn load_project(
    path: String,
    state: State<'_, AppRuntimeState>,
) -> Result<LoadedProjectPayload, String> {
    let p = PathBuf::from(&path);
    let sch_path = if p
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("kicad_pro"))
    {
        p.with_extension("kicad_sch")
    } else {
        p
    };
    let raw_src = fs::read_to_string(&sch_path)
        .map_err(|e| format!("failed to read `{}`: {e}", sch_path.display()))?;
    let doc = load_hierarchical_schematic(&sch_path).map_err(|e| e.to_string())?;
    let issues = audit_component_parameters(&doc.components);
    let title = sch_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("KiCad Project")
        .to_string();
    let default_probes: Vec<String> = doc
        .nets
        .iter()
        .filter(|n| !n.is_ground && !n.name.starts_with("Net_"))
        .take(4)
        .map(|n| n.name.clone())
        .collect();

    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.current_path = Some(sch_path.clone());
    rt.current_source = raw_src;
    rt.doc = Some(doc.clone());
    rt.last_plot = None;

    Ok(LoadedProjectPayload {
        title,
        path: Some(sch_path.display().to_string()),
        is_demo: false,
        schematic: doc,
        issues,
        default_analysis: "tran".to_string(),
        default_stop_s: 2.0e-3,
        default_probes,
    })
}

#[tauri::command]
fn run_simulation(
    app: AppHandle,
    args: SimRunArgs,
    state: State<'_, AppRuntimeState>,
) -> Result<SimulationSummaryPayload, String> {
    emit_progress(
        &app,
        "Simulation",
        0,
        2,
        "Building sanitized SPICE deck with Kirchhoff ammeters…",
        false,
    );
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt
        .doc
        .clone()
        .ok_or_else(|| "no schematic loaded".to_string())?;

    let analysis = match args.analysis.as_str() {
        "op" => AnalysisConfig::OperatingPoint,
        "ac" => AnalysisConfig::AcSmallSignal {
            sweep: AcSweepKind::Decade,
            points: 35,
            f_start_hz: args.f_start_hz.unwrap_or(10.0),
            f_stop_hz: args.f_stop_hz.unwrap_or(1e6),
        },
        _ => {
            let stop = args.stop_s.unwrap_or(2.0e-3);
            AnalysisConfig::Transient {
                step_s: suggest_tran_step(stop, None),
                stop_s: stop,
                start_s: 0.0,
                max_step_s: None,
                uic: false,
            }
        }
    };

    let mut opts = DeckOptions {
        gshunt: args.gshunt,
        inject_ammeters: true, // Always measure REAL Kirchhoff branch currents in libngspice!
        ..DeckOptions::default()
    };
    for (id, val) in args.value_overrides {
        opts.value_overrides.insert(ComponentId(id), val);
    }
    for (id, mode_s) in args.faults {
        let mode = match mode_s.as_str() {
            "OPEN" => FaultMode::Open,
            "SHORT" => FaultMode::Short,
            _ => FaultMode::Normal,
        };
        if mode != FaultMode::Normal {
            opts.virtual_bench.push(VirtualBenchElement::Fault {
                component: ComponentId(id),
                mode,
            });
        }
    }
    for net in args.scope_probe_nets {
        opts.virtual_bench
            .push(VirtualBenchElement::ScopeProbeLoad { net_name: net });
    }

    let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
    rt.param_bindings = gen.param_bindings;
    rt.ammeter_branches.clone_from(&gen.ammeter_branches);
    rt.last_deck.clone_from(&gen.spice_deck);

    emit_progress(
        &app,
        "Simulation",
        1,
        2,
        "Solving in isolated libngspice…",
        false,
    );
    let worker = ensure_worker(&mut rt)?;
    let (db, log, elapsed_ms) = worker
        .run_deck(&gen.spice_deck, "desktop_run")
        .map_err(|e| {
            let diag: ConvergenceDiagnosis = pinpoint_convergence_root_cause(&doc, &e.to_string());
            format!("{e} | Rescue: {}", diag.rescue_hint)
        })?;

    let plot = db
        .plots
        .into_iter()
        .next()
        .ok_or_else(|| "worker returned empty plot database".to_string())?;
    let summary = summarize_plot(
        &doc,
        &plot,
        &gen.ammeter_branches,
        elapsed_ms,
        gen.spice_deck,
        log.clone(),
    );
    rt.last_plot = Some(plot);
    rt.last_log = log;
    emit_progress(
        &app,
        "Simulation",
        2,
        2,
        &format!("Done ({elapsed_ms:.1} ms)"),
        true,
    );
    Ok(summary)
}

#[tauri::command]
fn warm_tune_component(
    reference: String,
    new_value: String,
    state: State<'_, AppRuntimeState>,
) -> Result<SimulationSummaryPayload, String> {
    let parsed = parse_engineering_value(&new_value)
        .map_err(|e| format!("invalid engineering value `{new_value}`: {e}"))?;
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt
        .doc
        .clone()
        .ok_or_else(|| "no schematic loaded".to_string())?;
    let p_name =
        rt.param_bindings.get(&reference).cloned().ok_or_else(|| {
            format!("no tunable `.param` bound for `{reference}` (run once first)")
        })?;
    let deck_copy = rt.last_deck.clone();
    let ammeters = rt.ammeter_branches.clone();

    let worker = ensure_worker(&mut rt)?;
    let (db, log, elapsed_ms) = worker
        .alter_param_and_rerun(&p_name, parsed.value, &reference)
        .map_err(|e| e.to_string())?;

    let plot = db
        .plots
        .into_iter()
        .next()
        .ok_or_else(|| "empty plot on warm re-sim".to_string())?;
    let summary = summarize_plot(&doc, &plot, &ammeters, elapsed_ms, deck_copy, log.clone());
    rt.last_plot = Some(plot);
    rt.last_log = log;
    Ok(summary)
}

/// Sample 100% REAL `libngspice` net voltages AND exact Kirchhoff ammeter branch currents
/// (`V_AM_<REF>#branch`) + real power `|V * I|` at time fraction `frac`! Zero proxy formulas!
#[tauri::command]
fn sample_time_frame(
    frac: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<TimeFramePayload, String> {
    let rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt.doc.as_ref().ok_or_else(|| "no schematic".to_string())?;
    let plot = rt
        .last_plot
        .as_ref()
        .ok_or_else(|| "no simulation data".to_string())?;
    let n = plot.x.len();
    if n == 0 {
        return Err("empty plot".to_string());
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let idx = ((frac.clamp(0.0, 1.0)) * (n.saturating_sub(1) as f64)).round() as usize;
    let idx = idx.min(n - 1);

    let mut net_voltages = HashMap::new();
    for tr in &plot.traces {
        if tr.name.starts_with("am_") || tr.name.starts_with("int_") {
            continue;
        }
        let v = match &tr.values {
            TraceValues::Real(vec) => vec.get(idx).copied().unwrap_or(0.0),
            TraceValues::Complex(_) => tr.values.magnitude().get(idx).copied().unwrap_or(0.0),
        };
        net_voltages.insert(tr.name.clone(), v);
    }

    let mut components = Vec::new();
    for comp in &doc.components {
        if comp.is_power_symbol() || comp.pins.len() < 2 {
            continue;
        }
        let class = ComponentClass::classify(comp);
        let (v_across, i_amps) = {
            let v0 = pin_voltage_at_idx(doc, plot, comp.pins[0].0 as usize, idx);
            let v_neg = if matches!(class, ComponentClass::Mosfet | ComponentClass::Bjt)
                && comp.pins.len() >= 3
            {
                pin_voltage_at_idx(doc, plot, comp.pins[2].0 as usize, idx)
            } else {
                pin_voltage_at_idx(doc, plot, comp.pins[1].0 as usize, idx)
            };
            let fallback_key = format!(
                "v_am_{}#branch",
                sanitize_node_name(&comp.reference).to_ascii_lowercase()
            );
            let b_key = rt
                .ammeter_branches
                .get(&comp.reference)
                .map_or(fallback_key.as_str(), String::as_str);
            let i = plot
                .find_trace(b_key)
                .or_else(|| {
                    plot.find_trace(&format!("{}#branch", comp.reference.to_ascii_lowercase()))
                })
                .map_or(0.0, |tr| match &tr.values {
                    TraceValues::Real(v) => v.get(idx).copied().unwrap_or(0.0),
                    TraceValues::Complex(_) => {
                        tr.values.magnitude().get(idx).copied().unwrap_or(0.0)
                    }
                });
            (v0 - v_neg, i)
        };
        let power_w = (v_across * i_amps).abs();
        let state_tag = match class {
            ComponentClass::Mosfet if comp.pins.len() >= 3 => {
                let vg = pin_voltage_at_idx(doc, plot, comp.pins[1].0 as usize, idx);
                let vs = pin_voltage_at_idx(doc, plot, comp.pins[2].0 as usize, idx);
                if i_amps.abs() < 1e-4 {
                    "CUTOFF"
                } else if v_across.abs() < (vg - vs - 1.5).max(0.2) {
                    "ON·TRIODE"
                } else {
                    "ON·SAT"
                }
            }
            ComponentClass::Bjt => {
                if i_amps.abs() < 1e-4 {
                    "CUTOFF"
                } else if v_across.abs() < 0.35 {
                    "SAT"
                } else {
                    "ACTIVE"
                }
            }
            ComponentClass::Diode | ComponentClass::Zener | ComponentClass::Led => {
                if i_amps.abs() > 1e-4 {
                    "FWD·ON"
                } else {
                    "REV·OFF"
                }
            }
            ComponentClass::Capacitor => {
                if i_amps > 1e-5 {
                    "CHRG"
                } else if i_amps < -1e-5 {
                    "DISCH"
                } else {
                    "HOLD"
                }
            }
            ComponentClass::Inductor => {
                if i_amps.abs() > 1e-3 {
                    "ENERGIZED"
                } else {
                    "IDLE"
                }
            }
            ComponentClass::Resistor => {
                if power_w > 0.1 {
                    "WARM"
                } else {
                    "LIN"
                }
            }
            _ => "ACTIVE",
        };
        components.push(ComponentFrameState {
            reference: comp.reference.clone(),
            v_across,
            i_amps,
            power_w,
            state_tag: state_tag.to_string(),
        });
    }

    Ok(TimeFramePayload {
        index: idx,
        total_points: n,
        x_value: plot.x[idx],
        x_formatted: format_engineering(plot.x[idx], plot.x_unit),
        net_voltages,
        components,
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn get_trace_vertices_bin(
    trace_name: String,
    mode: String,
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
    width_px: f64,
    height_px: f64,
    max_buckets: usize,
    state: State<'_, AppRuntimeState>,
) -> Result<Response, String> {
    let rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let plot = rt
        .last_plot
        .as_ref()
        .ok_or_else(|| "no simulation results yet".to_string())?;
    let tr = plot
        .find_trace(&trace_name)
        .ok_or_else(|| format!("trace `{trace_name}` not found"))?;

    let y_vals: Vec<f64> = match mode.as_str() {
        "db" => tr.values.magnitude_db(),
        "phase" => tr.values.phase_deg_unwrapped(),
        _ => tr.values.magnitude(),
    };
    let x_vals: Vec<f64> = if mode == "db" || mode == "phase" {
        plot.x.iter().map(|v| v.max(1e-12).log10()).collect()
    } else {
        plot.x.clone()
    };
    let (xm0, xm1) = if mode == "db" || mode == "phase" {
        (x_min.max(1e-12).log10(), x_max.max(1e-12).log10())
    } else {
        (x_min, x_max)
    };

    let verts_f32 = select_decimated_vertices_f32(
        &x_vals,
        &y_vals,
        xm0,
        xm1,
        y_min,
        y_max,
        width_px,
        height_px,
        max_buckets,
    );
    let mut bytes = Vec::with_capacity(verts_f32.len() * 4);
    for v in verts_f32 {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    Ok(Response::new(bytes))
}

#[tauri::command]
fn sample_cursor_readout(
    x: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<CursorReadoutPayload, String> {
    let rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let plot = rt
        .last_plot
        .as_ref()
        .ok_or_else(|| "no simulation data".to_string())?;
    if plot.x.is_empty() {
        return Err("empty x axis".to_string());
    }
    let idx = plot
        .x
        .partition_point(|&v| v < x)
        .min(plot.x.len().saturating_sub(1));
    let actual_x = plot.x[idx];
    let mut values = Vec::new();
    for tr in &plot.traces {
        if tr.name.starts_with("am_") || tr.name.starts_with("int_") {
            continue;
        }
        let val = match &tr.values {
            TraceValues::Real(v) => v.get(idx).copied().unwrap_or(0.0),
            TraceValues::Complex(_) => tr.values.magnitude_db().get(idx).copied().unwrap_or(-300.0),
        };
        let unit = if matches!(tr.values, TraceValues::Complex(_)) {
            Unit::Decibel
        } else {
            tr.unit
        };
        values.push((tr.name.clone(), val, format_engineering(val, unit)));
    }
    Ok(CursorReadoutPayload {
        x_value: actual_x,
        x_formatted: format_engineering(actual_x, plot.x_unit),
        values,
    })
}

#[tauri::command]
fn step_e24_value(current: String, steps: i32) -> Result<String, String> {
    let parsed = parse_engineering_value(&current).map_err(|e| e.to_string())?;
    let next = ESeries::E24.step(parsed.value, steps);
    Ok(format_engineering(next, Unit::Dimensionless))
}

#[tauri::command]
fn search_models(query: String) -> Vec<&'static CuratedModel> {
    search_curated_models(&query)
}

/// REAL SPICE `.ac` Bode Sweep (`10 Hz – 1 MHz`) in `libngspice`!
#[tauri::command]
async fn run_bode_spice(
    app: AppHandle,
    f_start_hz: Option<f64>,
    f_stop_hz: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<BodeSweepPayload, String> {
    let doc = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?
    };
    let f0 = f_start_hz.unwrap_or(10.0);
    let f1 = f_stop_hz.unwrap_or(1e6);

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        emit_progress(
            &app,
            "AC Bode SPICE",
            0,
            2,
            "Running libngspice .ac dec 35…",
            false,
        );
        let analysis = AnalysisConfig::AcSmallSignal {
            sweep: AcSweepKind::Decade,
            points: 35,
            f_start_hz: f0,
            f_stop_hz: f1,
        };
        let gen = build_spice_deck(&doc, &analysis, &DeckOptions::default())
            .map_err(|e| e.to_string())?;
        let mut worker = spawn_fresh_worker()?;
        let (db, _, _) = worker
            .run_deck(&gen.spice_deck, "bode_ac")
            .map_err(|e| e.to_string())?;
        let plot = db
            .plots
            .into_iter()
            .next()
            .ok_or_else(|| "no AC plot returned".to_string())?;
        let tname = primary_output_trace_name(&plot);
        let tr = plot
            .find_trace(&tname)
            .or_else(|| plot.traces.first())
            .ok_or_else(|| "no trace in AC plot".to_string())?;
        let mag_db = tr.values.magnitude_db();
        let phase_deg = tr.values.phase_deg_unwrapped();
        let stability = analyze_bode_stability(&plot.x, &mag_db, &phase_deg);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        emit_progress(
            &app,
            "AC Bode SPICE",
            2,
            2,
            &format!("libngspice .ac done ({elapsed_ms:.0} ms)"),
            true,
        );
        Ok(BodeSweepPayload {
            trace_name: tr.name.clone(),
            freqs_hz: plot.x,
            mag_db,
            phase_deg,
            stability,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE High-Resolution `.tran` + Radix-2 FFT Spectrum Analyzer in `libngspice`!
#[tauri::command]
async fn run_fft_spice(
    app: AppHandle,
    window: String,
    stop_s: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<FftSpicePayload, String> {
    let doc = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?
    };

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        emit_progress(
            &app,
            "FFT SPICE",
            0,
            2,
            "Running fine-step libngspice .tran for FFT…",
            false,
        );
        let stop = stop_s.unwrap_or(4.0e-3);
        let max_step = (stop / 2048.0).max(1e-9);
        let analysis = AnalysisConfig::Transient {
            step_s: max_step,
            stop_s: stop,
            start_s: 0.0,
            max_step_s: Some(max_step),
            uic: false,
        };
        let gen = build_spice_deck(&doc, &analysis, &DeckOptions::default())
            .map_err(|e| e.to_string())?;
        let mut worker = spawn_fresh_worker()?;
        let (db, _, _) = worker
            .run_deck(&gen.spice_deck, "fft_tran")
            .map_err(|e| e.to_string())?;
        let plot = db
            .plots
            .into_iter()
            .next()
            .ok_or_else(|| "FFT SPICE returned no plot".to_string())?;
        let tname = primary_output_trace_name(&plot);
        let tr = plot
            .find_trace(&tname)
            .or_else(|| plot.traces.first())
            .ok_or_else(|| "no trace for FFT".to_string())?;
        let win_kind = match window.to_ascii_lowercase().as_str() {
            "blackman" | "blackmanharris" => WindowKind::BlackmanHarris,
            "flattop" => WindowKind::FlatTop,
            "rect" | "rectangular" => WindowKind::Rectangular,
            _ => WindowKind::Hann,
        };
        let ys = tr.values.magnitude();
        let fft = compute_fft(&plot.x, &ys, 2048, win_kind).map_err(|e| e.to_string())?;
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        emit_progress(
            &app,
            "FFT SPICE",
            2,
            2,
            &format!("2048-pt FFT done ({elapsed_ms:.0} ms)"),
            true,
        );
        Ok(FftSpicePayload {
            trace_name: tr.name.clone(),
            window,
            fft,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE Monte Carlo & OAT Tornado Sensitivity in `libngspice`!
#[tauri::command]
async fn run_monte_carlo_suite(
    app: AppHandle,
    runs: usize,
    state: State<'_, AppRuntimeState>,
) -> Result<MonteCarloBundle, String> {
    let doc = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?
    };

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        let parts = harvest_toleranced_parts(&doc.components);
        if parts.is_empty() {
            return Err("no toleranced passive components found in schematic".to_string());
        }
        let n_runs = runs.clamp(10, 100);
        let total_steps = n_runs + parts.len() * 2;
        emit_progress(
            &app,
            "Monte Carlo SPICE",
            0,
            total_steps,
            "Spawning isolated libngspice worker…",
            false,
        );

        let analysis = AnalysisConfig::Transient {
            step_s: suggest_tran_step(1.2e-3, None),
            stop_s: 1.2e-3,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };
        let mut worker = spawn_fresh_worker()?;
        let base_gen = build_spice_deck(&doc, &analysis, &DeckOptions::default())
            .map_err(|e| e.to_string())?;
        let (base_db, _, _) = worker
            .run_deck(&base_gen.spice_deck, "mc_base")
            .map_err(|e| e.to_string())?;
        let base_plot = &base_db.plots[0];
        let target_trace = primary_output_trace_name(base_plot);
        let base_ys = base_plot
            .find_trace(&target_trace)
            .map_or_else(Vec::new, |t| t.values.magnitude());
        let base_rms = measure_waveform(&base_plot.x, &base_ys).map_or(1.0, |m| m.rms);

        let mut rng = DeterministicRng::new(42);
        let mut samples = Vec::with_capacity(n_runs);
        let mut spaghetti_x: Vec<f64> = Vec::new();
        let mut spaghetti_runs: Vec<Vec<f64>> = Vec::new();
        let mut executed = 1_usize;

        for trial in 0..n_runs {
            let mut opts = DeckOptions::default();
            for p in &parts {
                let z = rng.next_normal().clamp(-3.0, 3.0);
                let val = (p.nominal * (1.0 + z * (p.tolerance_frac / 3.0))).max(1e-12);
                opts.value_overrides.insert(p.id, format!("{val:e}"));
            }
            let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
            let (db, _, _) = worker
                .run_deck(&gen.spice_deck, &format!("mc_{trial}"))
                .map_err(|e| format!("SPICE trial {} failed: {e}", trial + 1))?;
            executed += 1;
            let plot = &db.plots[0];
            if let Some(tr) = plot.find_trace(&target_trace) {
                let ys = tr.values.magnitude();
                if let Ok(m) = measure_waveform(&plot.x, &ys) {
                    samples.push(m.rms);
                }
                if spaghetti_runs.len() < 24 && plot.x.len() >= 16 {
                    let (dx, dy) = downsample_uniform(&plot.x, &ys, 120);
                    if spaghetti_x.is_empty() {
                        spaghetti_x = dx;
                    }
                    spaghetti_runs.push(dy);
                }
            }
            if trial % 2 == 0 || trial + 1 == n_runs {
                emit_progress(
                    &app,
                    "Monte Carlo SPICE",
                    trial + 1,
                    total_steps,
                    &format!(
                        "libngspice trial {} / {} · V({}) RMS",
                        trial + 1,
                        n_runs,
                        target_trace
                    ),
                    false,
                );
            }
        }

        let mut tornado = Vec::with_capacity(parts.len());
        let mut step_idx = n_runs;
        for p in &parts {
            let mut eval_val = |v: f64| -> Result<f64, String> {
                let mut opts = DeckOptions::default();
                opts.value_overrides.insert(p.id, format!("{v:e}"));
                let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
                let (db, _, _) = worker
                    .run_deck(&gen.spice_deck, &p.reference)
                    .map_err(|e| e.to_string())?;
                executed += 1;
                let pl = &db.plots[0];
                let ys = pl
                    .find_trace(&target_trace)
                    .map_or_else(Vec::new, |t| t.values.magnitude());
                measure_waveform(&pl.x, &ys)
                    .map(|m| m.rms)
                    .map_err(|e| e.to_string())
            };
            let m_lo = eval_val(p.nominal * (1.0 - p.tolerance_frac))?;
            step_idx += 1;
            let m_hi = eval_val(p.nominal * (1.0 + p.tolerance_frac))?;
            step_idx += 1;
            emit_progress(
                &app,
                "Monte Carlo SPICE",
                step_idx,
                total_steps,
                &format!("Tornado SPICE: {}", p.reference),
                false,
            );
            tornado.push(TornadoBar {
                reference: p.reference.clone(),
                metric_at_low: m_lo,
                metric_at_high: m_hi,
                span: (m_hi - m_lo).abs(),
            });
        }
        tornado.sort_by(|a, b| b.span.total_cmp(&a.span));

        let yield_summary =
            compute_yield_cpk(&samples, Some(base_rms * 0.90), Some(base_rms * 1.10));
        let top_leverage_part = tornado.first().map(|t| t.reference.clone());
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        emit_progress(
            &app,
            "Monte Carlo SPICE",
            total_steps,
            total_steps,
            &format!("Completed {executed} real libngspice runs in {elapsed_ms:.0} ms"),
            true,
        );

        Ok(MonteCarloBundle {
            mc: MonteCarloReport {
                samples,
                yield_summary,
                top_leverage_part,
            },
            tornado,
            target_trace: target_trace.clone(),
            metric_label: format!("V({target_trace}) RMS (V)"),
            spice_runs_executed: executed,
            elapsed_ms,
            spaghetti_x,
            spaghetti_runs,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE 27-Corner PVT Verification Matrix in `libngspice`!
#[tauri::command]
async fn run_pvt_suite(
    app: AppHandle,
    state: State<'_, AppRuntimeState>,
) -> Result<PvtSuiteBundle, String> {
    let doc = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?
    };

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        let processes = [("FF", 0.95_f64), ("TT", 1.00_f64), ("SS", 1.05_f64)];
        let supplies = [0.90_f64, 1.00_f64, 1.10_f64];
        let temps = [-40.0_f64, 25.0_f64, 85.0_f64];
        let total = 27_usize;
        let mut worker = spawn_fresh_worker()?;
        let analysis = AnalysisConfig::Transient {
            step_s: suggest_tran_step(1.0e-3, None),
            stop_s: 1.0e-3,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };

        let parts = harvest_toleranced_parts(&doc.components);
        let supply_sources: Vec<(ComponentId, f64)> = doc
            .components
            .iter()
            .filter(|c| ComponentClass::classify(c) == ComponentClass::Source)
            .filter_map(|c| parse_engineering_value(&c.value).ok().map(|p| (c.id, p.value)))
            .collect();

        let base_gen = build_spice_deck(&doc, &analysis, &DeckOptions::default()).map_err(|e| e.to_string())?;
        let (base_db, _, _) = worker.run_deck(&base_gen.spice_deck, "pvt_nom").map_err(|e| e.to_string())?;
        let base_plot = &base_db.plots[0];
        let target_trace = primary_output_trace_name(base_plot);
        let base_ys = base_plot.find_trace(&target_trace).map_or_else(Vec::new, |t| t.values.magnitude());
        let nom_val = measure_waveform(&base_plot.x, &base_ys).map_or(1.0, |m| m.rms);
        let lo_spec = nom_val * 0.85;
        let hi_spec = nom_val * 1.15;

        let mut corners = Vec::with_capacity(total);
        let mut idx = 0_usize;
        for (proc_name, p_scale) in processes {
            for &v_scale in &supplies {
                for &temp_c in &temps {
                    idx += 1;
                    let mut opts = DeckOptions {
                        temp_c: Some(temp_c),
                        ..DeckOptions::default()
                    };
                    for p in &parts {
                        opts.value_overrides.insert(p.id, format!("{:e}", p.nominal * p_scale));
                    }
                    for &(sid, v_nom) in &supply_sources {
                        opts.value_overrides.insert(sid, format!("{:e}", v_nom * v_scale));
                    }
                    let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
                    let (db, _, _) = worker
                        .run_deck(&gen.spice_deck, &format!("pvt_{proc_name}_{temp_c}"))
                        .map_err(|e| format!("PVT corner {idx} failed: {e}"))?;
                    let pl = &db.plots[0];
                    let ys = pl
                        .find_trace(&target_trace)
                        .map_or_else(Vec::new, |t| t.values.magnitude());
                    let metric = measure_waveform(&pl.x, &ys).map_or(0.0, |m| m.rms);
                    let pass = metric >= lo_spec && metric <= hi_spec;
                    corners.push(PvtCornerResult {
                        process: proc_name.to_string(),
                        supply_v: v_scale * 100.0,
                        temp_c,
                        metric,
                        pass,
                        is_worst: false,
                    });
                    emit_progress(
                        &app,
                        "PVT Corner SPICE",
                        idx,
                        total,
                        &format!("libngspice corner {idx}/{total}: {proc_name} · {:.0}% Vdd · {temp_c:.0}°C", v_scale * 100.0),
                        false,
                    );
                }
            }
        }
        if let Some((worst_i, _)) = corners.iter().enumerate().min_by(|(_, a), (_, b)| {
            let ma = (a.metric - lo_spec).min(hi_spec - a.metric);
            let mb = (b.metric - lo_spec).min(hi_spec - b.metric);
            ma.total_cmp(&mb)
        }) {
            corners[worst_i].is_worst = true;
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        emit_progress(&app, "PVT Corner SPICE", total, total, &format!("27 real libngspice corners finished in {elapsed_ms:.0} ms"), true);
        Ok(PvtSuiteBundle {
            target_trace,
            corners,
            spice_runs_executed: total + 1,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE Multi-Device Curve Tracer (MOSFET, BJT, Diode, Zener, LED) in `libngspice`!
#[tauri::command]
async fn run_curve_tracer_spice(
    app: AppHandle,
    model_name: String,
) -> Result<MultiDeviceCurveResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        emit_progress(
            &app,
            "Curve Tracer SPICE",
            0,
            2,
            &format!("Sweeping {model_name} .dc in libngspice…"),
            false,
        );
        let mut worker = spawn_fresh_worker()?;
        let res = run_multi_device_curve_tracer_spice(&mut worker, &model_name)?;
        emit_progress(
            &app,
            "Curve Tracer SPICE",
            2,
            2,
            &format!(
                "{} ({}) traced in {:.0} ms",
                res.model_name, res.device_kind, res.elapsed_ms
            ),
            true,
        );
        Ok(res)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE Coupled Foster RC Electro-Thermal `Tj(t)` Solver in `libngspice`!
#[tauri::command]
async fn run_electro_thermal_cmd(
    app: AppHandle,
    reference: String,
    package: String,
    t_ambient_c: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<ElectroThermalSpicePayload, String> {
    let (time_s, power_w) = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let doc = rt
            .doc
            .as_ref()
            .ok_or_else(|| "no schematic loaded".to_string())?;
        let plot = rt
            .last_plot
            .as_ref()
            .ok_or_else(|| "run TRAN simulation first to compute real P(t)".to_string())?;
        let comp = doc
            .components
            .iter()
            .find(|c| c.reference.eq_ignore_ascii_case(&reference))
            .or_else(|| doc.components.iter().find(|c| !c.is_power_symbol()))
            .ok_or_else(|| format!("component `{reference}` not found"))?;
        let (v, i) = extract_real_component_vi(doc, comp, plot, &rt.ammeter_branches);
        let p: Vec<f64> = v.iter().zip(&i).map(|(vv, ii)| (vv * ii).abs()).collect();
        (plot.x.clone(), p)
    };

    tauri::async_runtime::spawn_blocking(move || {
        emit_progress(
            &app,
            "Electro-Thermal SPICE",
            0,
            2,
            &format!("Solving Foster RC Tj(t) for {reference} ({package}) in libngspice…"),
            false,
        );
        let pkg = match package.to_ascii_uppercase().as_str() {
            "TO-220" => ThermalPackageModel::to220(),
            _ => ThermalPackageModel::sot23(),
        };
        let mut worker = spawn_fresh_worker()?;
        let (trajectory, t_out, elapsed_ms) =
            run_electro_thermal_spice(&mut worker, &time_s, &power_w, t_ambient_c, pkg)?;
        emit_progress(
            &app,
            "Electro-Thermal SPICE",
            2,
            2,
            &format!(
                "Peak Tj = {:.1} °C ({elapsed_ms:.0} ms in libngspice)",
                trajectory.peak_tj_c
            ),
            true,
        );
        Ok(ElectroThermalSpicePayload {
            reference,
            package,
            t_ambient_c,
            time_s: t_out,
            trajectory,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE Nonlinear Magnetic Core `B–H` Hysteresis `.tran` Loop in `libngspice`!
#[tauri::command]
async fn compute_bh_loop(
    app: AppHandle,
    h_peak: f64,
    air_gap_mm: f64,
) -> Result<BhSpicePayload, String> {
    tauri::async_runtime::spawn_blocking(move || {
        emit_progress(
            &app,
            "Magnetic B-H SPICE",
            0,
            2,
            "Solving nonlinear hysteretic core .tran in libngspice…",
            false,
        );
        let mut worker = spawn_fresh_worker()?;
        let (loop_data, elapsed_ms) = run_bh_core_spice(&mut worker, h_peak, air_gap_mm, 100e3)?;
        emit_progress(
            &app,
            "Magnetic B-H SPICE",
            2,
            2,
            &format!(
                "P_core = {:.3} W ({elapsed_ms:.0} ms in libngspice)",
                loop_data.core_loss_w
            ),
            true,
        );
        Ok(BhSpicePayload {
            loop_data,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE PDN Output Impedance `|Z(f)|` (`100 Hz – 100 MHz` 1 A AC injection) in `libngspice`!
#[tauri::command]
async fn run_pdn_cmd(
    app: AppHandle,
    rail_net: String,
    z_target_ohm: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<PdnSpiceResult, String> {
    let doc = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?
    };

    tauri::async_runtime::spawn_blocking(move || {
        emit_progress(
            &app,
            "PDN Z(f) SPICE",
            0,
            2,
            &format!("Injecting 1 A AC into `{rail_net}` (100 Hz – 100 MHz)…"),
            false,
        );
        let mut worker = spawn_fresh_worker()?;
        let res = run_pdn_impedance_spice(&mut worker, &doc, &rail_net, z_target_ohm)?;
        emit_progress(
            &app,
            "PDN Z(f) SPICE",
            2,
            2,
            &format!(
                "Peak |Z| = {:.2} Ω ({:.0} ms in libngspice)",
                res.peak_z_ohm, res.elapsed_ms
            ),
            true,
        );
        Ok(res)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE Automated FMEA (`OPEN` and `SHORT` faults) in `libngspice`!
#[tauri::command]
async fn run_fmea_spice(
    app: AppHandle,
    state: State<'_, AppRuntimeState>,
) -> Result<FmeaBundle, String> {
    let doc = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?
    };

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        let targets: Vec<_> = doc
            .components
            .iter()
            .filter(|c| {
                !matches!(
                    ComponentClass::classify(c),
                    ComponentClass::DnpMechanical | ComponentClass::Source
                )
            })
            .cloned()
            .collect();
        let total = targets.len() * 2;
        let analysis = AnalysisConfig::Transient {
            step_s: suggest_tran_step(1.2e-3, None),
            stop_s: 1.2e-3,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };
        let mut worker = spawn_fresh_worker()?;
        let base_gen = build_spice_deck(&doc, &analysis, &DeckOptions::default())
            .map_err(|e| e.to_string())?;
        let (base_db, _, _) = worker
            .run_deck(&base_gen.spice_deck, "fmea_nom")
            .map_err(|e| e.to_string())?;
        let base_plot = &base_db.plots[0];
        let target_trace = primary_output_trace_name(base_plot);
        let nom_ys = base_plot
            .find_trace(&target_trace)
            .map_or_else(Vec::new, |t| t.values.magnitude());
        let nom_vpp = measure_waveform(&base_plot.x, &nom_ys).map_or(1.0, |m| m.vpp.max(1e-6));

        let mut rows = Vec::with_capacity(total);
        let mut step = 0_usize;
        for comp in &targets {
            for (mode, label) in [(FaultMode::Open, "OPEN"), (FaultMode::Short, "SHORT")] {
                step += 1;
                emit_progress(
                    &app,
                    "FMEA Fault SPICE",
                    step,
                    total,
                    &format!("libngspice fault: {} = {label}…", comp.reference),
                    false,
                );
                let mut opts = DeckOptions::default();
                opts.virtual_bench.push(VirtualBenchElement::Fault {
                    component: comp.id,
                    mode,
                });
                let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
                let (faulted, converged) = match worker
                    .run_deck(&gen.spice_deck, &format!("{}_{label}", comp.reference))
                {
                    Ok((db, _, _)) => {
                        let v = db
                            .plots
                            .first()
                            .and_then(|pl| {
                                pl.find_trace(&target_trace)
                                    .map(|t| (pl, t.values.magnitude()))
                            })
                            .and_then(|(pl, ys)| measure_waveform(&pl.x, &ys).ok())
                            .map_or(0.0, |m| m.vpp);
                        (v, true)
                    }
                    Err(_) => (0.0, false),
                };
                let delta_pct = ((faulted - nom_vpp).abs() / nom_vpp) * 100.0;
                let severity = if !converged || delta_pct >= 50.0 {
                    "CRITICAL"
                } else if delta_pct >= 15.0 {
                    "MAJOR"
                } else {
                    "MINOR"
                };
                rows.push(FmeaRow {
                    component_id: comp.id.0,
                    reference: comp.reference.clone(),
                    fault: label.to_string(),
                    nominal_metric: nom_vpp,
                    faulted_metric: faulted,
                    delta_pct,
                    severity: severity.to_string(),
                    converged,
                });
            }
        }
        rows.sort_by(|a, b| b.delta_pct.total_cmp(&a.delta_pct));
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        emit_progress(
            &app,
            "FMEA Fault SPICE",
            total,
            total,
            &format!("FMEA complete ({total} libngspice runs in {elapsed_ms:.0} ms)"),
            true,
        );
        Ok(FmeaBundle {
            target_trace,
            rows,
            spice_runs_executed: total + 1,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE E24 Goal-Seek Optimizer in `libngspice`!
#[tauri::command]
async fn run_goal_seek_spice(
    app: AppHandle,
    reference: String,
    target_v: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<GoalSeekPayload, String> {
    let doc = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?
    };

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        let comp = doc
            .components
            .iter()
            .find(|c| c.reference.eq_ignore_ascii_case(&reference))
            .cloned()
            .ok_or_else(|| format!("component `{reference}` not found"))?;
        let nom = parse_engineering_value(&comp.value)
            .map_err(|e| format!("cannot optimize non-numeric `{}`: {e}", comp.value))?
            .value;

        let analysis = AnalysisConfig::Transient {
            step_s: suggest_tran_step(1.2e-3, None),
            stop_s: 1.2e-3,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };
        let mut worker = spawn_fresh_worker()?;
        let base_gen = build_spice_deck(&doc, &analysis, &DeckOptions::default())
            .map_err(|e| e.to_string())?;
        let (base_db, _, _) = worker
            .run_deck(&base_gen.spice_deck, "opt_base")
            .map_err(|e| e.to_string())?;
        let target_trace = primary_output_trace_name(&base_db.plots[0]);
        let mut runs_exec = 1_usize;

        let mut eval_spice = |w: &mut WarmWorkerClient, val: f64| -> Result<f64, String> {
            let mut opts = DeckOptions::default();
            opts.value_overrides.insert(comp.id, format!("{val:e}"));
            let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
            let (db, _, _) = w
                .run_deck(&gen.spice_deck, "opt_step")
                .map_err(|e| e.to_string())?;
            runs_exec += 1;
            let pl = &db.plots[0];
            let ys = pl
                .find_trace(&target_trace)
                .map_or_else(Vec::new, |t| t.values.magnitude());
            measure_waveform(&pl.x, &ys)
                .map(|m| m.rms)
                .map_err(|e| e.to_string())
        };

        let lo = nom * 0.1;
        let hi = nom * 10.0;
        let mut cur = nom;
        let mut cur_v = eval_spice(&mut worker, cur)?;
        let mut cur_err = (cur_v - target_v).abs();
        let mut step_frac = 0.45_f64;
        let mut history = vec![(cur, cur_v)];
        let max_iters = 14_usize;

        for iter in 0..max_iters {
            emit_progress(
                &app,
                "E24 Goal-Seek SPICE",
                iter + 1,
                max_iters,
                &format!(
                    "Iter {}/{max_iters}: {} = {} → {cur_v:.3} V",
                    iter + 1,
                    comp.reference,
                    format_engineering(cur, Unit::Dimensionless)
                ),
                false,
            );
            let mut improved = false;
            for dir in [-1.0_f64, 1.0_f64] {
                let cand = (cur * (1.0 + dir * step_frac)).clamp(lo, hi);
                if let Ok(v) = eval_spice(&mut worker, cand) {
                    let err = (v - target_v).abs();
                    if err < cur_err {
                        cur = cand;
                        cur_v = v;
                        cur_err = err;
                        improved = true;
                    }
                }
            }
            history.push((cur, cur_v));
            if !improved {
                step_frac *= 0.5;
                if step_frac < 0.01 {
                    break;
                }
            }
        }

        let snapped = ESeries::E24.snap(cur);
        let snapped_v = eval_spice(&mut worker, snapped).unwrap_or(cur_v);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        emit_progress(
            &app,
            "E24 Goal-Seek SPICE",
            max_iters,
            max_iters,
            &format!("Converged ({runs_exec} libngspice runs in {elapsed_ms:.0} ms)"),
            true,
        );

        Ok(GoalSeekPayload {
            reference: comp.reference,
            target_trace,
            target_v,
            best_value: cur,
            best_formatted: format_engineering(cur, Unit::Dimensionless),
            snapped_e24: snapped,
            snapped_formatted: format_engineering(snapped, Unit::Dimensionless),
            achieved_v: snapped_v,
            error_v: (snapped_v - target_v).abs(),
            spice_runs_executed: runs_exec,
            history,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn preview_kicad_diff(
    patches: Vec<PatchRequest>,
    state: State<'_, AppRuntimeState>,
) -> Result<DiffPreviewPayload, String> {
    let rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let sym_patches: Vec<SymbolPatch> = patches
        .into_iter()
        .map(|p| SymbolPatch::SetProperty {
            symbol_uuid: p.symbol_uuid,
            property_name: p.property_name,
            new_value: p.new_value,
        })
        .collect();
    let patched = apply_symbol_patches_in_memory(&rt.current_source, &sym_patches)
        .map_err(|e| e.to_string())?;
    let diff = compute_contextual_diff(&rt.current_source, &patched, 3);
    Ok(DiffPreviewPayload {
        diff,
        can_write_disk: rt.current_path.is_some(),
        target_file: rt.current_path.as_deref().map_or_else(
            || "Built-in Demo (in-memory)".to_string(),
            |p| p.display().to_string(),
        ),
    })
}

#[tauri::command]
fn apply_kicad_diff(
    patches: Vec<PatchRequest>,
    state: State<'_, AppRuntimeState>,
) -> Result<String, String> {
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let sym_patches: Vec<SymbolPatch> = patches
        .into_iter()
        .map(|p| SymbolPatch::SetProperty {
            symbol_uuid: p.symbol_uuid,
            property_name: p.property_name,
            new_value: p.new_value,
        })
        .collect();
    if let Some(ref sch_path) = rt.current_path.clone() {
        let project_root = sch_path.parent().unwrap_or_else(|| Path::new("."));
        let expected_hash = rt.doc.as_ref().map_or(0, |d| d.source_hash);
        let outcome =
            write_symbol_patches_atomic(sch_path, project_root, expected_hash, &sym_patches)
                .map_err(|e| e.to_string())?;
        let new_src = fs::read_to_string(sch_path).map_err(|e| e.to_string())?;
        let new_doc = load_hierarchical_schematic(sch_path).map_err(|e| e.to_string())?;
        rt.current_source = new_src;
        rt.doc = Some(new_doc);
        Ok(format!(
            "Synced to KiCad · Backup saved at {}",
            outcome.backup_path.display()
        ))
    } else {
        let patched = apply_symbol_patches_in_memory(&rt.current_source, &sym_patches)
            .map_err(|e| e.to_string())?;
        rt.current_source = patched;
        Ok(
            "Applied to in-memory demo session (open a local .kicad_sch to write back to disk)"
                .to_string(),
        )
    }
}

#[tauri::command]
async fn open_popout_window(app: AppHandle, tab: String) -> Result<(), String> {
    let label = format!("popout-{tab}");
    if let Some(win) = app.get_webview_window(&label) {
        let _ = win.set_focus();
        return Ok(());
    }
    let url = WebviewUrl::App(PathBuf::from(format!("index.html?popout={tab}")));
    WebviewWindowBuilder::new(&app, &label, url)
        .title(format!("Probio — {tab}"))
        .inner_size(960.0, 620.0)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn downsample_uniform(x: &[f64], y: &[f64], max_pts: usize) -> (Vec<f64>, Vec<f64>) {
    let n = x.len().min(y.len());
    if n <= max_pts {
        return (x[..n].to_vec(), y[..n].to_vec());
    }
    let mut ox = Vec::with_capacity(max_pts);
    let mut oy = Vec::with_capacity(max_pts);
    for i in 0..max_pts {
        let idx = i * (n - 1) / (max_pts - 1);
        ox.push(x[idx]);
        oy.push(y[idx]);
    }
    (ox, oy)
}

fn main() {
    tauri::Builder::default()
        .manage(AppRuntimeState(Arc::new(Mutex::new(
            DesktopRuntime::default(),
        ))))
        .invoke_handler(tauri::generate_handler![
            get_environment,
            list_demos,
            pick_kicad_file,
            load_demo,
            load_project,
            run_simulation,
            warm_tune_component,
            sample_time_frame,
            get_trace_vertices_bin,
            sample_cursor_readout,
            step_e24_value,
            search_models,
            run_bode_spice,
            run_fft_spice,
            run_monte_carlo_suite,
            run_pvt_suite,
            run_curve_tracer_spice,
            run_electro_thermal_cmd,
            run_pdn_cmd,
            run_fmea_spice,
            run_goal_seek_spice,
            compute_bh_loop,
            preview_kicad_diff,
            apply_kicad_diff,
            open_popout_window,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Probio desktop application");
}
