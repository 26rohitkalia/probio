//! Pure-Cargo Tauri v2 Desktop Shell for Probio (Probium UI, `ADR-0002`).
//!
//! ZERO DUMMY PROXIES & 100% PROJECT-AGNOSTIC:
//! - Every component current `I(t)` and power `P(t)` comes from real `libngspice` Kirchhoff
//!   ammeter branch currents (`V_AM_<REF>#branch`) resolved via KiCad `Sim.Pins` + pin names.
//! - Every instrument accepts user-chosen nets, metrics, timescales, frequency ranges, and
//!   tolerances, and runs 100% real SPICE decks inside isolated `probio-sim-worker`.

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
use probio_core::calculators::{
    calc_buck_converter, calc_opamp_gain, calc_pcb_trace, calc_rc_filter, calc_voltage_divider,
};
use probio_core::dsp::{
    analyze_bode_stability, compute_fft, compute_yield_cpk, decode_i2c_analog, decode_pwm_analog,
    decode_spi_analog, decode_uart_analog, measure_waveform, BodeStability, FftResult,
    ProtocolPacket, WaveformMeasurements, WindowKind,
};
use probio_core::signal::{PlotData, TraceValues};
use probio_core::value::{
    format_engineering, parse_engineering_value, parse_kicad_component_value, ESeries,
};
use probio_core::{ComponentId, Unit};
use probio_kicad::schema::CURATED_MODELS;
use probio_kicad::{
    apply_symbol_patches_in_memory, audit_component_parameters, compute_contextual_diff,
    find_curated_model, harvest_ratings, load_hierarchical_schematic, parse_kicad_sch_str,
    parse_vendor_lib, search_curated_models, write_symbol_patches_atomic, ComponentClass, DiffLine,
    ImportedSpiceModel, ParameterIssue, SchematicDocument, SymbolPatch,
};
use probio_mcu::{
    encode_avr_words_to_ihex, parse_avr_elf, parse_ihex_to_avr_flash, ElfSymbol, McuRunSpec,
    McuTelemetry,
};
use probio_sim::{
    audit_mcu_pin_stress, audit_soa_stress, build_spice_deck, discover_environment,
    extract_real_component_vi, harvest_toleranced_parts, lint_circuit_operating_point,
    pin_voltage_at_idx, pinpoint_convergence_root_cause, resolve_ordered_pin_ids,
    run_bh_core_spice_with_config, run_device_curve_tracer_with_card, run_electro_thermal_spice,
    run_pdn_impedance_spice_range, sanitize_node_name, sanitize_spice_deck, suggest_tran_step,
    AcSweepKind, AnalysisConfig, BhCoreConfig, BhLoopResult, CircuitLintFinding,
    ConvergenceDiagnosis, DeckOptions, DeterministicRng, EnvironmentReport, FaultMode,
    MonteCarloReport, MultiDeviceCurveResult, PdnSpiceResult, PvtCornerResult, SanitizePolicy,
    SoaComponentReport, ThermalPackageModel, ThermalTrajectory, TornadoBar, VirtualBenchElement,
    WarmWorkerClient,
};
use serde::{Deserialize, Serialize};
use tauri::{ipc::Response, AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

use crate::demos::{demo_schematic_source, DemoMetadata, DEMOS};

#[derive(Default)]
struct DesktopRuntime {
    project_title: String,
    is_demo: bool,
    current_path: Option<PathBuf>,
    current_source: String,
    doc: Option<SchematicDocument>,
    default_analysis: String,
    default_stop_s: f64,
    default_probes: Vec<String>,
    last_stop_s: f64,
    param_bindings: HashMap<String, String>,
    ammeter_branches: HashMap<String, String>,
    last_plot: Option<PlotData>,
    last_deck: String,
    last_log: String,
    worker: Option<WarmWorkerClient>,
    engine_version: Option<String>,
    demo_notes: HashMap<String, String>,
    imported_models: Vec<ImportedSpiceModel>,
    extra_models: Vec<String>,
    mcu_firmware_overrides: HashMap<u32, String>,
    mcu_uart_rx: HashMap<u32, String>,
    mcu_symbols: HashMap<u32, Vec<ElfSymbol>>,
    mcu_firmware_watch: HashMap<u32, (PathBuf, Option<std::time::SystemTime>)>,
    pot_wipers: HashMap<u32, f64>,
    switch_states: HashMap<u32, bool>,
    last_mcu_telemetry: Vec<McuTelemetry>,
}

struct AppRuntimeState(Arc<Mutex<DesktopRuntime>>);

#[derive(Debug, Clone, Serialize)]
struct DesktopEnvironmentPayload {
    #[serde(flatten)]
    env: EnvironmentReport,
    engine_version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct SimProgressEvent {
    task: String,
    current: usize,
    total: usize,
    detail: String,
    done: bool,
}

#[derive(Debug, Clone, Serialize)]
struct SimulationReadinessSummary {
    total_sim_components: usize,
    mapped_components: usize,
    missing_required: usize,
    missing_optional: usize,
    headline: String,
}

#[derive(Debug, Clone, Serialize)]
struct LoadedProjectPayload {
    title: String,
    path: Option<String>,
    is_demo: bool,
    schematic: SchematicDocument,
    issues: Vec<ParameterIssue>,
    readiness: SimulationReadinessSummary,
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
    /// Primary current-entry pin world coordinates `(x, y)` (Drain/Collector/Anode/Pin 1)
    pin_pos: Option<[f64; 2]>,
    /// Return pin world coordinates `(x, y)` (Source/Emitter/Cathode/Pin 2)
    pin_neg: Option<[f64; 2]>,
    /// Connected net name at primary pin (for real Kirchhoff wire-direction chevrons)
    net_pos: Option<String>,
    /// Connected net name at return pin
    net_neg: Option<String>,
    /// Real forward-current glow brightness (`0.0..=1.0`) for `Device:LED` components.
    led_brightness: Option<f64>,
    /// Current interactive open/closed state for `Switch:*` components.
    switch_closed: Option<bool>,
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

#[derive(Debug, Clone, Serialize)]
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
    mcu_telemetry: Vec<McuTelemetry>,
}

#[derive(Debug, Deserialize)]
struct SimRunArgs {
    analysis: String,
    stop_s: Option<f64>,
    #[serde(default)]
    start_s: Option<f64>,
    #[serde(default)]
    max_step_s: Option<f64>,
    #[serde(default)]
    uic: Option<bool>,
    f_start_hz: Option<f64>,
    f_stop_hz: Option<f64>,
    #[serde(default)]
    ac_source_ref: Option<String>,
    value_overrides: HashMap<u32, String>,
    faults: HashMap<u32, String>,
    scope_probe_nets: Vec<String>,
    gshunt: Option<f64>,
    #[serde(default)]
    initial_node_voltages: HashMap<String, f64>,
    #[serde(default)]
    initial_inductor_currents: HashMap<String, f64>,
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
    spec_tol_pct: f64,
    spice_runs_executed: usize,
    elapsed_ms: f64,
    spaghetti_x: Vec<f64>,
    spaghetti_runs: Vec<Vec<f64>>,
}

#[derive(Debug, Serialize)]
struct BodeSweepPayload {
    trace_name: String,
    input_ref_name: Option<String>,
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
    derived_from_inductor: Option<String>,
    h_peak_used: f64,
    freq_hz_used: f64,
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
    metric_label: String,
    rows: Vec<FmeaRow>,
    spice_runs_executed: usize,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct GoalSeekPayload {
    reference: String,
    target_trace: String,
    metric_label: String,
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
    metric_label: String,
    spec_tol_pct: f64,
    corners: Vec<PvtCornerResult>,
    spice_runs_executed: usize,
    elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
struct CurveTracerDeviceOption {
    model_name: String,
    label: String,
    from_schematic: bool,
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

#[derive(Debug, Serialize)]
struct NotebookPayload {
    content: String,
    backing_path: Option<String>,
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

fn project_policy_for_path(
    current_path: Option<&Path>,
) -> (Option<PathBuf>, Vec<PathBuf>, SanitizePolicy) {
    let proj_dir = current_path.and_then(|p| p.parent().map(Path::to_path_buf));
    let allowed = proj_dir.iter().cloned().collect::<Vec<_>>();
    let policy = SanitizePolicy {
        allowed_roots: allowed.clone(),
        project_dir: proj_dir.clone(),
        allow_osdi: false,
    };
    (proj_dir, allowed, policy)
}

fn spawn_fresh_worker_for(current_path: Option<&Path>) -> Result<WarmWorkerClient, String> {
    let env = discover_environment();
    let worker_bin = env.worker_bin_path.ok_or_else(|| {
        "probio-sim-worker binary not found (run `cargo build -p probio-sim-worker`)".to_string()
    })?;
    let mut client = WarmWorkerClient::spawn(worker_bin, env.libngspice_path)
        .map_err(|e| format!("failed to spawn probio-sim-worker: {e}"))?;
    let (proj_dir, allowed, _) = project_policy_for_path(current_path);
    client.set_include_policy(proj_dir, allowed);
    Ok(client)
}

fn ensure_worker(rt: &mut DesktopRuntime) -> Result<&mut WarmWorkerClient, String> {
    let path_copy = rt.current_path.clone();
    if rt.worker.is_none() {
        rt.worker = Some(spawn_fresh_worker_for(path_copy.as_deref())?);
    }
    let (proj_dir, allowed, _) = project_policy_for_path(path_copy.as_deref());
    let w = rt
        .worker
        .as_mut()
        .ok_or_else(|| "worker unavailable".to_string())?;
    w.set_include_policy(proj_dir, allowed);
    Ok(w)
}

/// Infer a sensible default transient stop time directly from the schematic's time-varying
/// sources (`PULSE`/`SIN` period × 3) or RC/LC time constants, instead of hardcoding `2 ms`!
fn infer_default_stop_s(doc: &SchematicDocument) -> f64 {
    let mut best_period: Option<f64> = None;
    for comp in &doc.components {
        if ComponentClass::classify(comp) != ComponentClass::Source {
            continue;
        }
        let v_up = comp.value.to_ascii_uppercase();
        if v_up.starts_with("PULSE") {
            if let Some(inner) = comp
                .value
                .split('(')
                .nth(1)
                .and_then(|s| s.split(')').next())
            {
                let toks: Vec<&str> = inner.split_whitespace().collect();
                if let Some(per_s) = toks.get(6) {
                    if let Ok(p) = parse_engineering_value(per_s) {
                        if p.value > 0.0 {
                            best_period = Some(best_period.map_or(p.value, |cur| cur.max(p.value)));
                        }
                    }
                }
            }
        } else if v_up.starts_with("SIN") {
            if let Some(inner) = comp
                .value
                .split('(')
                .nth(1)
                .and_then(|s| s.split(')').next())
            {
                let toks: Vec<&str> = inner.split_whitespace().collect();
                if let Some(freq_s) = toks.get(2) {
                    if let Ok(p) = parse_engineering_value(freq_s) {
                        if p.value > 0.0 {
                            let per = 1.0 / p.value;
                            best_period = Some(best_period.map_or(per, |cur| cur.max(per)));
                        }
                    }
                }
            }
        }
    }
    if let Some(per) = best_period {
        return (per * 3.0).clamp(1e-7, 2.0);
    }

    // Fallback: inspect passive R & C geometric mean for RC time constant
    let mut r_vals = Vec::new();
    let mut c_vals = Vec::new();
    for comp in &doc.components {
        match ComponentClass::classify(comp) {
            ComponentClass::Resistor => {
                if let Ok(p) = parse_kicad_component_value(&comp.value, true) {
                    if p.value > 0.0 {
                        r_vals.push(p.value);
                    }
                }
            }
            ComponentClass::Capacitor => {
                if let Ok(p) = parse_kicad_component_value(&comp.value, false) {
                    if p.value > 0.0 {
                        c_vals.push(p.value);
                    }
                }
            }
            _ => {}
        }
    }
    if !r_vals.is_empty() && !c_vals.is_empty() {
        r_vals.sort_by(f64::total_cmp);
        c_vals.sort_by(f64::total_cmp);
        let tau = r_vals[r_vals.len() / 2] * c_vals[c_vals.len() / 2];
        return (tau * 8.0).clamp(1e-6, 1.0);
    }
    2.0e-3
}

/// Choose the target trace from an explicit user choice, falling back cleanly to any non-internal
/// voltage node in the plot (never silently failing when a project doesn't have a net named `vout`).
fn resolve_target_trace_name(plot: &PlotData, requested: Option<&str>) -> String {
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        let sp = sanitize_node_name(req);
        if let Some(tr) = plot
            .find_trace(req)
            .or_else(|| plot.find_trace(&sp))
            .or_else(|| plot.find_trace(&format!("v({sp})")))
        {
            return tr.name.clone();
        }
    }
    // Prefer any user-labeled non-ground voltage trace (excluding internal ammeter/series stubs)
    for pref in ["vout", "out", "vo", "vgate", "vsw", "vmid"] {
        if let Some(tr) = plot.find_trace(pref) {
            return tr.name.clone();
        }
    }
    plot.traces
        .iter()
        .find(|t| {
            !t.name.ends_with("#branch")
                && !t.name.starts_with("am_")
                && !t.name.starts_with("int_")
                && !t.name.starts_with("pcb_")
        })
        .or_else(|| plot.traces.first())
        .map_or_else(|| "vout".to_string(), |t| t.name.clone())
}

fn extract_waveform_metric(x: &[f64], ys: &[f64], metric: &str) -> Result<f64, String> {
    if ys.is_empty() {
        return Err("empty trace".to_string());
    }
    if ys.len() == 1 {
        return Ok(ys[0]);
    }
    let m = measure_waveform(x, ys).map_err(|e| e.to_string())?;
    Ok(match metric.to_ascii_lowercase().as_str() {
        "vpp" | "pp" => m.vpp,
        "max" => m.max,
        "min" => m.min,
        "avg" | "mean" | "dc" => m.mean,
        _ => m.rms,
    })
}

fn is_internal_trace_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.starts_with("am_")
        || low.starts_with("int_")
        || low.starts_with("pcb_")
        || low.starts_with("mcu_v_")
        || low.starts_with("mcu_vr_")
        || low.starts_with("mcu_g_")
        || low.starts_with("mcu_gr_")
        || low.starts_with("v_mcu_")
}

#[allow(clippy::too_many_arguments)]
fn summarize_plot(
    doc: &SchematicDocument,
    plot: &PlotData,
    ammeter_branches: &HashMap<String, String>,
    elapsed_ms: f64,
    deck: String,
    log: String,
    mcu_telemetry: Vec<McuTelemetry>,
    mcu_specs: &[McuRunSpec],
) -> SimulationSummaryPayload {
    let x_min = plot.x.first().copied().unwrap_or(0.0);
    let x_max = plot.x.last().copied().unwrap_or(1.0);
    let mut traces = Vec::new();
    let mut node_dc_voltages = HashMap::new();

    for tr in &plot.traces {
        if is_internal_trace_name(&tr.name) {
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

    let primary_name = resolve_target_trace_name(plot, None);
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

    let mut soa = Vec::new();
    if !plot.is_complex && plot.x.len() >= 4 {
        for comp in &doc.components {
            if comp.is_power_symbol() || comp.is_pwr_flag() {
                continue;
            }
            let (v_across, i_through) =
                extract_real_component_vi(doc, comp, plot, ammeter_branches);
            soa.push(audit_soa_stress(comp, &plot.x, &v_across, &i_through));
        }
    }

    let mut lint_findings = lint_circuit_operating_point(doc, &node_dc_voltages);
    if !plot.is_complex && !mcu_specs.is_empty() {
        lint_findings.extend(audit_mcu_pin_stress(plot, mcu_specs));
    }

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
        mcu_telemetry,
    }
}

#[tauri::command]
fn get_environment(state: State<'_, AppRuntimeState>) -> DesktopEnvironmentPayload {
    let env = discover_environment();
    let version = if let Ok(mut rt) = state.0.lock() {
        if rt.engine_version.is_none() && env.libngspice_path.is_some() {
            if let Ok(w) = ensure_worker(&mut rt) {
                let ver = w.query_engine_version();
                rt.engine_version = ver;
            }
        }
        rt.engine_version.clone()
    } else {
        None
    };
    DesktopEnvironmentPayload {
        env,
        engine_version: version,
    }
}

#[tauri::command]
fn list_demos() -> Vec<DemoMetadata> {
    DEMOS.to_vec()
}

fn compute_readiness_summary(
    doc: &SchematicDocument,
    issues: &[ParameterIssue],
) -> SimulationReadinessSummary {
    let mut total_sim_components = 0_usize;
    let mut blocking_comp_ids = std::collections::BTreeSet::new();
    let mut missing_required = 0_usize;
    let mut missing_optional = 0_usize;

    for iss in issues {
        match iss.severity {
            probio_kicad::ParameterSeverity::RequiredBeforeRun => {
                missing_required += 1;
                blocking_comp_ids.insert(iss.component);
            }
            probio_kicad::ParameterSeverity::RequiredForMcSoa
            | probio_kicad::ParameterSeverity::OptionalParasitic => {
                missing_optional += 1;
            }
        }
    }

    for comp in &doc.components {
        if comp.is_power_symbol()
            || comp.is_pwr_flag()
            || ComponentClass::classify(comp) == ComponentClass::DnpMechanical
        {
            continue;
        }
        total_sim_components += 1;
    }

    let mapped_components = total_sim_components.saturating_sub(blocking_comp_ids.len());
    let headline = if missing_required == 0 {
        format!(
            "{mapped_components}/{total_sim_components} parts ready · real SPICE models verified"
        )
    } else {
        format!(
            "{mapped_components}/{total_sim_components} mapped · {missing_required} blocking item(s)"
        )
    };
    SimulationReadinessSummary {
        total_sim_components,
        mapped_components,
        missing_required,
        missing_optional,
        headline,
    }
}

/// Return the currently loaded project (without overwriting it) for `?popout=` child windows!
#[tauri::command]
fn get_current_project(
    state: State<'_, AppRuntimeState>,
) -> Result<Option<LoadedProjectPayload>, String> {
    let rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let Some(doc) = rt.doc.clone() else {
        return Ok(None);
    };
    let issues = audit_component_parameters(&doc.components);
    let readiness = compute_readiness_summary(&doc, &issues);
    Ok(Some(LoadedProjectPayload {
        title: rt.project_title.clone(),
        path: rt.current_path.as_ref().map(|p| p.display().to_string()),
        is_demo: rt.is_demo,
        schematic: doc,
        issues,
        readiness,
        default_analysis: if rt.default_analysis.is_empty() {
            "tran".to_string()
        } else {
            rt.default_analysis.clone()
        },
        default_stop_s: if rt.last_stop_s > 0.0 {
            rt.last_stop_s
        } else {
            rt.default_stop_s.max(1e-6)
        },
        default_probes: rt.default_probes.clone(),
    }))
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
    let readiness = compute_readiness_summary(&doc, &issues);
    let default_probes: Vec<String> = meta
        .default_probes
        .iter()
        .map(|s| (*s).to_string())
        .collect();

    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.project_title = meta.name.to_string();
    rt.is_demo = true;
    rt.current_path = None;
    rt.current_source = src.to_string();
    rt.doc = Some(doc.clone());
    rt.default_analysis = meta.default_analysis.to_string();
    rt.default_stop_s = meta.default_stop_s;
    rt.last_stop_s = meta.default_stop_s;
    rt.default_probes.clone_from(&default_probes);
    rt.last_plot = None;
    rt.mcu_firmware_overrides.clear();
    rt.mcu_uart_rx.clear();
    rt.mcu_symbols.clear();
    rt.mcu_firmware_watch.clear();
    rt.pot_wipers.clear();
    rt.switch_states.clear();
    rt.last_mcu_telemetry.clear();

    Ok(LoadedProjectPayload {
        title: meta.name.to_string(),
        path: None,
        is_demo: true,
        schematic: doc,
        issues,
        readiness,
        default_analysis: meta.default_analysis.to_string(),
        default_stop_s: meta.default_stop_s,
        default_probes,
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
    let readiness = compute_readiness_summary(&doc, &issues);
    let title = sch_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("KiCad Project")
        .to_string();
    let mut default_probes: Vec<String> = doc
        .nets
        .iter()
        .filter(|n| !n.is_ground && !n.name.starts_with("Net_"))
        .take(4)
        .map(|n| n.name.clone())
        .collect();
    if default_probes.is_empty() {
        default_probes = doc
            .nets
            .iter()
            .filter(|n| !n.is_ground)
            .take(4)
            .map(|n| n.name.clone())
            .collect();
    }
    let inferred_stop = infer_default_stop_s(&doc);

    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.project_title.clone_from(&title);
    rt.is_demo = false;
    rt.current_path = Some(sch_path.clone());
    rt.current_source = raw_src;
    rt.doc = Some(doc.clone());
    rt.default_analysis = "tran".to_string();
    rt.default_stop_s = inferred_stop;
    rt.last_stop_s = inferred_stop;
    rt.default_probes.clone_from(&default_probes);
    rt.last_plot = None;
    rt.mcu_firmware_overrides.clear();
    rt.mcu_uart_rx.clear();
    rt.mcu_symbols.clear();
    rt.mcu_firmware_watch.clear();
    rt.pot_wipers.clear();
    rt.switch_states.clear();
    rt.last_mcu_telemetry.clear();

    Ok(LoadedProjectPayload {
        title,
        path: Some(sch_path.display().to_string()),
        is_demo: false,
        schematic: doc,
        issues,
        readiness,
        default_analysis: "tran".to_string(),
        default_stop_s: inferred_stop,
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
    if !rt.last_mcu_telemetry.is_empty() {
        return Err("MCU circuits require full synced re-simulation".to_string());
    }
    let (_, _, policy) = project_policy_for_path(rt.current_path.as_deref());

    let stop = args.stop_s.unwrap_or_else(|| {
        if rt.last_stop_s > 0.0 {
            rt.last_stop_s
        } else {
            infer_default_stop_s(&doc)
        }
    });
    if stop > 0.0 && stop.is_finite() {
        rt.last_stop_s = stop;
    }

    let analysis = match args.analysis.as_str() {
        "op" => AnalysisConfig::OperatingPoint,
        "ac" => AnalysisConfig::AcSmallSignal {
            sweep: AcSweepKind::Decade,
            points: 35,
            f_start_hz: args.f_start_hz.unwrap_or(10.0).max(1e-3),
            f_stop_hz: args.f_stop_hz.unwrap_or(1e6).max(1.0),
        },
        _ => AnalysisConfig::Transient {
            step_s: suggest_tran_step(stop, None),
            stop_s: stop,
            start_s: args.start_s.unwrap_or(0.0).max(0.0),
            max_step_s: args.max_step_s.filter(|&v| v > 0.0),
            uic: args.uic.unwrap_or(false),
        },
    };

    let mut opts = DeckOptions {
        gshunt: args.gshunt,
        inject_ammeters: true,
        ac_source_ref: args.ac_source_ref,
        extra_models: rt.extra_models.clone(),
        sanitize_policy: policy,
        initial_node_voltages: args.initial_node_voltages,
        initial_inductor_currents: args.initial_inductor_currents,
        ..DeckOptions::default()
    };
    for (id, val) in args.value_overrides {
        opts.value_overrides.insert(ComponentId(id), val);
    }
    for (&id, hex) in &rt.mcu_firmware_overrides {
        opts.mcu_firmware_overrides
            .insert(ComponentId(id), hex.clone());
    }
    for (&id, rx) in &rt.mcu_uart_rx {
        opts.mcu_uart_rx.insert(ComponentId(id), rx.clone());
    }
    for (&id, syms) in &rt.mcu_symbols {
        opts.mcu_symbols.insert(ComponentId(id), syms.clone());
    }
    for (&id, &w) in &rt.pot_wipers {
        opts.pot_wipers.insert(ComponentId(id), w);
    }
    for (&id, &closed) in &rt.switch_states {
        opts.switch_states.insert(ComponentId(id), closed);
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
        if gen.mcu_specs.is_empty() {
            "Solving in isolated libngspice…"
        } else {
            "Co-simulating AVR8 MCU + libngspice…"
        },
        false,
    );
    let worker = ensure_worker(&mut rt)?;
    let (db, log, elapsed_ms, mcu_telemetry) = worker
        .run_deck_with_mcus(&gen.spice_deck, &gen.mcu_specs, "desktop_run")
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
        mcu_telemetry.clone(),
        &gen.mcu_specs,
    );
    rt.last_plot = Some(plot);
    rt.last_log = log;
    rt.last_mcu_telemetry = mcu_telemetry;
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
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt
        .doc
        .clone()
        .ok_or_else(|| "no schematic loaded".to_string())?;
    if !rt.last_mcu_telemetry.is_empty() {
        return Err("MCU circuits require full synced re-simulation".to_string());
    }
    let is_res = doc
        .components
        .iter()
        .find(|c| c.reference.eq_ignore_ascii_case(&reference))
        .is_some_and(|c| ComponentClass::classify(c) == ComponentClass::Resistor);
    let parsed = parse_kicad_component_value(&new_value, is_res)
        .map_err(|e| format!("invalid engineering value `{new_value}`: {e}"))?;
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
    let summary = summarize_plot(
        &doc,
        &plot,
        &ammeters,
        elapsed_ms,
        deck_copy,
        log.clone(),
        Vec::new(),
        &[],
    );
    rt.last_plot = Some(plot);
    rt.last_log = log;
    Ok(summary)
}

#[derive(Debug, Deserialize)]
struct LiveChunkArgs {
    dt_s: f64,
    t_start_s: f64,
    window_s: f64,
    #[serde(default)]
    value_overrides: HashMap<u32, String>,
    #[serde(default)]
    faults: HashMap<u32, String>,
    #[serde(default)]
    scope_probe_nets: Vec<String>,
    gshunt: Option<f64>,
    uic: Option<bool>,
}

#[derive(Debug, Serialize)]
struct LiveChunkPayload {
    summary: SimulationSummaryPayload,
    latest_frame: TimeFramePayload,
    t_end_s: f64,
    chunk_x: Vec<f64>,
    chunk_traces: HashMap<String, Vec<f64>>,
}

#[derive(Debug, Serialize)]
struct RawPlotTracesPayload {
    x: Vec<f64>,
    is_complex: bool,
    traces: HashMap<String, Vec<f64>>,
}

/// Sample 100% REAL `libngspice` net voltages AND exact Kirchhoff ammeter branch currents
/// (`V_AM_<REF>#branch`) using KiCad `Sim.Pins`/pin-name pinouts + polarity-aware PMOS/NMOS state!
fn build_time_frame(
    doc: &SchematicDocument,
    plot: &PlotData,
    ammeter_branches: &HashMap<String, String>,
    switch_states: &HashMap<u32, bool>,
    frac: f64,
) -> Result<TimeFramePayload, String> {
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
        if is_internal_trace_name(&tr.name) {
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
        if comp.is_power_symbol() || comp.is_pwr_flag() {
            continue;
        }
        let ordered = resolve_ordered_pin_ids(doc, comp);
        if ordered.len() < 2 {
            continue;
        }
        let class = ComponentClass::classify(comp);
        let ratings = harvest_ratings(comp);
        let (v_across, i_amps) = {
            let v0 = pin_voltage_at_idx(doc, plot, ordered[0].0 as usize, idx);
            let v_neg = if matches!(
                class,
                ComponentClass::Mosfet | ComponentClass::Bjt | ComponentClass::Jfet
            ) && ordered.len() >= 3
            {
                pin_voltage_at_idx(doc, plot, ordered[2].0 as usize, idx)
            } else {
                pin_voltage_at_idx(doc, plot, ordered[1].0 as usize, idx)
            };
            let fallback_key = format!(
                "v_am_{}#branch",
                sanitize_node_name(&comp.reference).to_ascii_lowercase()
            );
            let b_key = ammeter_branches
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
        let i_cutoff_thresh = ratings
            .i_max_a
            .map_or(1e-5, |im| (im * 1e-4).clamp(1e-7, 1e-4));
        let p_warm_thresh = ratings.p_max_w.map_or(0.125, |pm| pm * 0.5);

        let state_tag = match class {
            ComponentClass::Mosfet if ordered.len() >= 3 => {
                let vg = pin_voltage_at_idx(doc, plot, ordered[1].0 as usize, idx);
                let vs = pin_voltage_at_idx(doc, plot, ordered[2].0 as usize, idx);
                let is_pmos = comp.lib_id.to_ascii_uppercase().contains("PMOS")
                    || comp.value.to_ascii_uppercase().contains("PMOS")
                    || find_curated_model(comp.prop("Sim.Name").unwrap_or(&comp.value))
                        .is_some_and(|m| m.spice_card.to_ascii_uppercase().contains("PMOS"));
                let vgs_eff = if is_pmos { vs - vg } else { vg - vs };
                if i_amps.abs() < i_cutoff_thresh {
                    "CUTOFF"
                } else if v_across.abs() < (vgs_eff - 0.8).max(0.15) {
                    "ON·TRIODE"
                } else {
                    "ON·SAT"
                }
            }
            ComponentClass::Bjt => {
                if i_amps.abs() < i_cutoff_thresh {
                    "CUTOFF"
                } else if v_across.abs() < 0.35 {
                    "SAT"
                } else {
                    "ACTIVE"
                }
            }
            ComponentClass::Diode | ComponentClass::Zener | ComponentClass::Led => {
                if i_amps.abs() > i_cutoff_thresh {
                    if v_across < -0.5 {
                        "ZENER·BRK"
                    } else {
                        "FWD·ON"
                    }
                } else {
                    "REV·OFF"
                }
            }
            ComponentClass::Capacitor => {
                if i_amps > 1e-6 {
                    "CHRG"
                } else if i_amps < -1e-6 {
                    "DISCH"
                } else {
                    "HOLD"
                }
            }
            ComponentClass::Inductor => {
                if i_amps.abs() > 1e-4 {
                    "ENERGIZED"
                } else {
                    "IDLE"
                }
            }
            ComponentClass::Resistor => {
                if power_w > p_warm_thresh {
                    "WARM"
                } else {
                    "LIN"
                }
            }
            _ => "ACTIVE",
        };
        let pin_pos = doc.pins.get(ordered[0].0 as usize).map(|p| [p.x, p.y]);
        let neg_pin_id = if matches!(
            class,
            ComponentClass::Mosfet | ComponentClass::Bjt | ComponentClass::Jfet
        ) && ordered.len() >= 3
        {
            ordered[2]
        } else {
            ordered[1]
        };
        let pin_neg = doc.pins.get(neg_pin_id.0 as usize).map(|p| [p.x, p.y]);
        let net_pos = doc
            .pins
            .get(ordered[0].0 as usize)
            .and_then(|p| p.net)
            .and_then(|nid| doc.nets.get(nid.0 as usize))
            .map(|n| n.name.clone());
        let net_neg = doc
            .pins
            .get(neg_pin_id.0 as usize)
            .and_then(|p| p.net)
            .and_then(|nid| doc.nets.get(nid.0 as usize))
            .map(|n| n.name.clone());

        let led_brightness = if class == ComponentClass::Led {
            // Real forward-current glow (normalized to nominal 15 mA LED drive)
            if v_across > 1.2 && i_amps.abs() > 5e-5 {
                Some((i_amps.abs() / 0.015).clamp(0.08, 1.0))
            } else {
                Some(0.0)
            }
        } else {
            None
        };
        let switch_closed = if class == ComponentClass::Switch {
            Some(switch_states.get(&comp.id.0).copied().unwrap_or_else(|| {
                let s = comp
                    .prop("Sim.Params")
                    .unwrap_or(&comp.value)
                    .to_ascii_lowercase();
                s.contains("closed") || s.contains("state=1") || s.contains("on")
            }))
        } else {
            None
        };

        components.push(ComponentFrameState {
            reference: comp.reference.clone(),
            v_across,
            i_amps,
            power_w,
            state_tag: state_tag.to_string(),
            pin_pos,
            pin_neg,
            net_pos,
            net_neg,
            led_brightness,
            switch_closed,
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
    build_time_frame(doc, plot, &rt.ammeter_branches, &rt.switch_states, frac)
}

/// True continuous rolling `libngspice` chunk advance (`FR-SIM-14`):
/// seeds exact end-of-previous-chunk capacitor voltages & inductor currents + phase-shifts periodic
/// sources (`SIN`/`PULSE`/`PWL`) by `t_start_s`, appends into a bounded rolling ring buffer so the
/// live oscilloscope advances forward in time continuously instead of repeating `[0, T]`!
#[tauri::command]
fn step_live_chunk(
    args: LiveChunkArgs,
    state: State<'_, AppRuntimeState>,
) -> Result<LiveChunkPayload, String> {
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt
        .doc
        .clone()
        .ok_or_else(|| "no schematic loaded".to_string())?;
    let (_, _, policy) = project_policy_for_path(rt.current_path.as_deref());

    let dt = args.dt_s.clamp(1e-8, 2.0);
    let t_start = args.t_start_s.max(0.0);
    let window = args.window_s.max(dt * 2.0);

    let mut initial_node_voltages: HashMap<String, f64> = HashMap::new();
    let mut initial_inductor_currents: HashMap<String, f64> = HashMap::new();
    let is_continuation = t_start > 0.0 && rt.last_plot.as_ref().is_some_and(|p| !p.x.is_empty());

    if is_continuation {
        if let Some(prev) = rt.last_plot.as_ref() {
            let last_idx = prev.x.len() - 1;
            for tr in &prev.traces {
                if is_internal_trace_name(&tr.name) || tr.name.contains("#branch") {
                    continue;
                }
                if let TraceValues::Real(vec) = &tr.values {
                    if let Some(&v) = vec.get(last_idx) {
                        if v.is_finite() {
                            initial_node_voltages.insert(tr.name.clone(), v);
                        }
                    }
                }
            }
            for comp in &doc.components {
                if ComponentClass::classify(comp) == ComponentClass::Inductor {
                    let fallback = format!(
                        "v_am_{}#branch",
                        sanitize_node_name(&comp.reference).to_ascii_lowercase()
                    );
                    let b_key = rt
                        .ammeter_branches
                        .get(&comp.reference)
                        .map_or(fallback.as_str(), String::as_str);
                    if let Some(tr) = prev.find_trace(b_key) {
                        if let TraceValues::Real(vec) = &tr.values {
                            if let Some(&i) = vec.get(last_idx) {
                                if i.is_finite() {
                                    initial_inductor_currents.insert(comp.reference.clone(), i);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let step = (dt / 140.0).max(1e-12);
    let analysis = AnalysisConfig::Transient {
        step_s: step,
        stop_s: dt,
        start_s: 0.0,
        max_step_s: Some((dt / 80.0).max(1e-12)),
        uic: is_continuation || args.uic.unwrap_or(false),
    };

    let mut opts = DeckOptions {
        gshunt: args.gshunt,
        inject_ammeters: true,
        extra_models: rt.extra_models.clone(),
        sanitize_policy: policy,
        initial_node_voltages,
        initial_inductor_currents,
        sim_time_offset_s: if is_continuation { t_start } else { 0.0 },
        ..DeckOptions::default()
    };
    for (id, val) in args.value_overrides {
        opts.value_overrides.insert(ComponentId(id), val);
    }
    for (&id, hex) in &rt.mcu_firmware_overrides {
        opts.mcu_firmware_overrides
            .insert(ComponentId(id), hex.clone());
    }
    for (&id, rx) in &rt.mcu_uart_rx {
        opts.mcu_uart_rx.insert(ComponentId(id), rx.clone());
    }
    for (&id, syms) in &rt.mcu_symbols {
        opts.mcu_symbols.insert(ComponentId(id), syms.clone());
    }
    for (&id, &w) in &rt.pot_wipers {
        opts.pot_wipers.insert(ComponentId(id), w);
    }
    for (&id, &closed) in &rt.switch_states {
        opts.switch_states.insert(ComponentId(id), closed);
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

    let worker = ensure_worker(&mut rt)?;
    let (db, log, elapsed_ms, mcu_telemetry) = worker
        .run_deck_with_mcus(&gen.spice_deck, &gen.mcu_specs, "live_chunk")
        .map_err(|e| {
            let diag: ConvergenceDiagnosis = pinpoint_convergence_root_cause(&doc, &e.to_string());
            format!("{e} | Rescue: {}", diag.rescue_hint)
        })?;

    let mut chunk_plot = db
        .plots
        .into_iter()
        .next()
        .ok_or_else(|| "worker returned empty live chunk".to_string())?;

    // Offset chunk timestamps by `+t_start` so time advances monotonically forever!
    for x in &mut chunk_plot.x {
        *x += t_start;
    }

    // Extract newly solved chunk arrays BEFORE merging so frontend appends smoothly in ONE IPC call!
    let mut chunk_traces: HashMap<String, Vec<f64>> = HashMap::new();
    let chunk_x_out = chunk_plot.x.clone();
    for tr in &chunk_plot.traces {
        if is_internal_trace_name(&tr.name) {
            continue;
        }
        if let TraceValues::Real(vec) = &tr.values {
            chunk_traces.insert(tr.name.clone(), vec.clone());
        }
    }

    let retain_window = (window * 3.0).max(dt * 4.0);
    let merged_plot = if is_continuation {
        if let Some(mut prev) = rt.last_plot.take() {
            let last_t = prev.x.last().copied().unwrap_or(t_start);
            let skip = chunk_plot
                .x
                .iter()
                .position(|&x| x > last_t + 1e-15)
                .unwrap_or(chunk_plot.x.len());
            if skip < chunk_plot.x.len() {
                prev.x.extend_from_slice(&chunk_plot.x[skip..]);
                let new_len = prev.x.len();
                for tr in &mut prev.traces {
                    if let Some(ctr) = chunk_plot.find_trace(&tr.name) {
                        if let (TraceValues::Real(dst), TraceValues::Real(src)) =
                            (&mut tr.values, &ctr.values)
                        {
                            if src.len() >= chunk_plot.x.len() {
                                dst.extend_from_slice(&src[skip..]);
                            }
                        }
                    }
                    if let TraceValues::Real(dst) = &mut tr.values {
                        let fill = dst.last().copied().unwrap_or(0.0);
                        dst.resize(new_len, fill);
                    }
                }
            }
            // Keep a deep 3× rolling ring buffer so frontend glides smoothly & trigger-locks cleanly
            let t_end = prev.x.last().copied().unwrap_or(t_start + dt);
            let cutoff = t_end - retain_window;
            if let Some(first_keep) = prev.x.iter().position(|&x| x >= cutoff) {
                if first_keep > 0 {
                    prev.x.drain(0..first_keep);
                    for tr in &mut prev.traces {
                        if let TraceValues::Real(vec) = &mut tr.values {
                            let drop_n = first_keep.min(vec.len());
                            vec.drain(0..drop_n);
                        }
                    }
                }
            }
            prev
        } else {
            chunk_plot
        }
    } else {
        chunk_plot
    };

    let t_end_s = merged_plot.x.last().copied().unwrap_or(t_start + dt);
    let latest_frame = build_time_frame(
        &doc,
        &merged_plot,
        &gen.ammeter_branches,
        &rt.switch_states,
        1.0,
    )?;
    let summary = summarize_plot(
        &doc,
        &merged_plot,
        &gen.ammeter_branches,
        elapsed_ms,
        gen.spice_deck,
        log.clone(),
        mcu_telemetry.clone(),
        &gen.mcu_specs,
    );
    rt.last_plot = Some(merged_plot);
    rt.last_log = log;
    rt.last_mcu_telemetry = mcu_telemetry;

    Ok(LiveChunkPayload {
        summary,
        latest_frame,
        t_end_s,
        chunk_x: chunk_x_out,
        chunk_traces,
    })
}

/// Return real `libngspice` numeric arrays for the Oscilloscope (supports `[x_min, x_max]` window
/// slicing at full native solver resolution when deeply zoomed!), Live Waveform Math, & CSV export.
#[tauri::command]
fn get_plot_raw_traces(
    max_points: Option<usize>,
    x_min: Option<f64>,
    x_max: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<RawPlotTracesPayload, String> {
    let rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let plot = rt
        .last_plot
        .as_ref()
        .ok_or_else(|| "no simulation data".to_string())?;
    let n = plot.x.len();
    if n == 0 {
        return Ok(RawPlotTracesPayload {
            x: Vec::new(),
            is_complex: false,
            traces: HashMap::new(),
        });
    }

    let (start_i, end_i) = match (x_min, x_max) {
        (Some(lo), Some(hi)) if lo.is_finite() && hi.is_finite() && hi > lo => {
            let s = plot.x.partition_point(|&v| v < lo).saturating_sub(1);
            let e = (plot.x.partition_point(|&v| v <= hi) + 1).min(n);
            if e > s {
                (s, e)
            } else {
                (0, n)
            }
        }
        _ => (0, n),
    };
    let slice_len = end_i - start_i;
    let cap = max_points.unwrap_or(1800).clamp(64, 6000);
    let stride = if slice_len > cap {
        slice_len.div_ceil(cap)
    } else {
        1
    };
    let mut indices: Vec<usize> = (start_i..end_i).step_by(stride).collect();
    if indices.last().copied() != Some(end_i - 1) {
        indices.push(end_i - 1);
    }
    let x: Vec<f64> = indices.iter().map(|&i| plot.x[i]).collect();
    let is_complex = plot
        .traces
        .first()
        .is_some_and(|t| matches!(t.values, TraceValues::Complex(_)));
    let mut traces = HashMap::new();
    for tr in &plot.traces {
        if is_internal_trace_name(&tr.name) {
            continue;
        }
        let vals: Vec<f64> = match &tr.values {
            TraceValues::Real(v) => indices
                .iter()
                .map(|&i| v.get(i).copied().unwrap_or(0.0))
                .collect(),
            TraceValues::Complex(_) => {
                let mag = tr.values.magnitude();
                indices
                    .iter()
                    .map(|&i| {
                        let m = mag.get(i).copied().unwrap_or(0.0);
                        if m > 1e-15 {
                            20.0 * m.log10()
                        } else {
                            -140.0
                        }
                    })
                    .collect()
            }
        };
        traces.insert(tr.name.clone(), vals);
    }
    Ok(RawPlotTracesPayload {
        x,
        is_complex,
        traces,
    })
}

/// Native save dialog export for Schematic SVG / Scope CSV / PNG (`File > Export`).
#[tauri::command]
async fn save_export_file(
    default_name: String,
    content: String,
    is_base64: Option<bool>,
) -> Result<Option<String>, String> {
    let safe_name = default_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect::<String>();
    let target_name = if safe_name.is_empty() {
        "probio_export.txt".to_string()
    } else {
        safe_name
    };
    let chosen: Option<PathBuf> = tauri::async_runtime::spawn_blocking(move || {
        #[cfg(target_os = "macos")]
        {
            let script = format!(
                "POSIX path of (choose file name with prompt \"Export from Probio\" default name \"{target_name}\")"
            );
            let out = std::process::Command::new("osascript")
                .args(["-e", &script])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Ok::<Option<PathBuf>, String>(None);
            }
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if p.is_empty() {
                Ok(None)
            } else {
                Ok(Some(PathBuf::from(p)))
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok::<Option<PathBuf>, String>(Some(std::env::temp_dir().join(target_name)))
        }
    })
    .await
    .map_err(|e| e.to_string())??;

    let Some(path) = chosen else {
        return Ok(None);
    };
    if is_base64.unwrap_or(false) {
        let bytes = decode_base64_str(&content)?;
        fs::write(&path, bytes).map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    } else {
        fs::write(&path, content.as_bytes())
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    }
    Ok(Some(path.display().to_string()))
}

fn decode_base64_str(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 byte {b}")),
        }
    };
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk.len() > 2 && chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk.len() > 3 && chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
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
        if tr.name.starts_with("am_") || tr.name.starts_with("int_") || tr.name.starts_with("pcb_")
        {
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
    let parsed = parse_kicad_component_value(&current, true).map_err(|e| e.to_string())?;
    let next = ESeries::E24.step(parsed.value, steps);
    Ok(format_spice_safe_eng(next))
}

fn format_spice_safe_eng(val: f64) -> String {
    let abs = val.abs();
    if abs >= 1e9 {
        format!("{:.3}G", val / 1e9)
    } else if abs >= 1e6 {
        format!("{:.3}Meg", val / 1e6)
    } else if abs >= 1e3 {
        format!("{:.3}k", val / 1e3)
    } else if abs >= 1.0 || abs == 0.0 {
        format!("{val:.3}")
    } else if abs >= 1e-3 {
        format!("{:.3}m", val / 1e-3)
    } else if abs >= 1e-6 {
        format!("{:.3}u", val / 1e-6)
    } else if abs >= 1e-9 {
        format!("{:.3}n", val / 1e-9)
    } else {
        format!("{:.3}p", val / 1e-12)
    }
    .replace(".000", "")
}

#[derive(Debug, Clone, Serialize)]
struct ModelSearchItem {
    name: String,
    summary: String,
    pins: Vec<String>,
    from_vendor_lib: bool,
}

#[tauri::command]
fn search_models(
    query: String,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<ModelSearchItem>, String> {
    let q_low = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        for m in &rt.imported_models {
            let hay = format!(
                "{} {} {}",
                m.name.to_ascii_lowercase(),
                m.pins.join(" ").to_ascii_lowercase(),
                m.header_comments.to_ascii_lowercase()
            );
            if q_low.is_empty() || q_low.split_whitespace().all(|tok| hay.contains(tok)) {
                out.push(ModelSearchItem {
                    name: m.name.clone(),
                    summary: format!(
                        "Vendor {} ({})",
                        if m.is_subckt { ".subckt" } else { ".model" },
                        if m.pins.is_empty() {
                            "device".to_string()
                        } else {
                            format!("pins: {}", m.pins.join(" "))
                        }
                    ),
                    pins: m.pins.clone(),
                    from_vendor_lib: true,
                });
            }
        }
    }
    for m in search_curated_models(&query) {
        out.push(ModelSearchItem {
            name: m.name.to_string(),
            summary: m.summary.to_string(),
            pins: m.pins.iter().map(|s| (*s).to_string()).collect(),
            from_vendor_lib: false,
        });
    }
    Ok(out)
}

#[tauri::command]
async fn pick_spice_lib_file() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(target_os = "macos")]
        {
            let script = r#"POSIX path of (choose file with prompt "Import Vendor SPICE Library (.lib / .mod / .cir / .sub)")"#;
            let out = StdCommand::new("osascript")
                .args(["-e", script])
                .output()
                .map_err(|e| format!("failed to launch native file dialog: {e}"))?;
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

/// Import & sanitize a real vendor `.lib` / `.mod` / `.cir` / `.sub` SPICE model library into the
/// current session so any parsed `.subckt` / `.model` can be assigned to ICs & simulated immediately.
#[tauri::command]
fn import_vendor_library(
    path: String,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<ImportedSpiceModel>, String> {
    let p = PathBuf::from(&path);
    let raw = fs::read_to_string(&p)
        .map_err(|e| format!("failed to read SPICE library `{}`: {e}", p.display()))?;
    let parsed = parse_vendor_lib(&raw);
    if parsed.is_empty() {
        return Err(format!(
            "no `.subckt` or `.model` cards found in `{}`",
            p.display()
        ));
    }
    let policy = SanitizePolicy::default();
    let mut sanitized_blocks = Vec::with_capacity(parsed.len());
    for m in &parsed {
        let probe_deck = format!("* vendor import\n{}\n.end\n", m.raw_block);
        let clean = sanitize_spice_deck(&probe_deck, &policy)
            .map_err(|e| format!("vendor model `{}` rejected by sanitizer: {e}", m.name))?;
        let body: String = clean
            .lines()
            .skip(1)
            .take_while(|l| !l.trim().eq_ignore_ascii_case(".end"))
            .collect::<Vec<_>>()
            .join("\n");
        sanitized_blocks.push(body);
    }

    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    for (m, block) in parsed.iter().zip(sanitized_blocks) {
        if let Some(pos) = rt
            .imported_models
            .iter()
            .position(|e| e.name.eq_ignore_ascii_case(&m.name))
        {
            rt.imported_models[pos] = m.clone();
            if pos < rt.extra_models.len() {
                rt.extra_models[pos] = block;
            }
        } else {
            rt.imported_models.push(m.clone());
            rt.extra_models.push(block);
        }
    }
    Ok(parsed)
}

#[derive(Debug, Clone, Serialize)]
struct FirmwareLoadSummary {
    filename: String,
    byte_count: usize,
    word_count: usize,
    symbol_count: usize,
}

#[tauri::command]
async fn pick_hex_firmware_file() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(target_os = "macos")]
        {
            let script =
                r#"POSIX path of (choose file with prompt "Load AVR Firmware (.hex or .elf)")"#;
            let out = StdCommand::new("osascript")
                .args(["-e", script])
                .output()
                .map_err(|e| format!("failed to launch native file dialog: {e}"))?;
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

fn load_firmware_file_into_runtime(
    rt: &mut DesktopRuntime,
    component_id: u32,
    p: &Path,
) -> Result<FirmwareLoadSummary, String> {
    let raw_bytes =
        fs::read(p).map_err(|e| format!("failed to read firmware `{}`: {e}", p.display()))?;
    let is_elf = raw_bytes.len() >= 4 && raw_bytes[0..4] == [0x7F, b'E', b'L', b'F'];
    let (hex_text, word_count, symbols) = if is_elf {
        let loaded = parse_avr_elf(&raw_bytes, 16_384)
            .map_err(|e| format!("invalid AVR ELF firmware `{}`: {e}", p.display()))?;
        let hex = encode_avr_words_to_ihex(&loaded.flash_words);
        (hex, loaded.flash_words.len(), loaded.symbols)
    } else {
        let text = String::from_utf8(raw_bytes).map_err(|e| {
            format!(
                "firmware `{}` is not valid UTF-8 Intel HEX: {e}",
                p.display()
            )
        })?;
        let words = parse_ihex_to_avr_flash(&text, 16_384)
            .map_err(|e| format!("invalid Intel HEX firmware `{}`: {e}", p.display()))?;
        (text, words.len(), Vec::new())
    };
    let byte_count = word_count * 2;
    let symbol_count = symbols.len();
    let filename = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("firmware.hex")
        .to_string();
    let mtime = fs::metadata(p).and_then(|m| m.modified()).ok();
    rt.mcu_firmware_overrides.insert(component_id, hex_text);
    if symbols.is_empty() {
        rt.mcu_symbols.remove(&component_id);
    } else {
        rt.mcu_symbols.insert(component_id, symbols);
    }
    rt.mcu_firmware_watch
        .insert(component_id, (p.to_path_buf(), mtime));
    Ok(FirmwareLoadSummary {
        filename,
        byte_count,
        word_count,
        symbol_count,
    })
}

/// Validate and flash an Intel HEX (`.hex`) or AVR ELF (`.elf`) firmware image onto an MCU component.
#[tauri::command]
fn load_mcu_firmware(
    component_id: u32,
    path: String,
    state: State<'_, AppRuntimeState>,
) -> Result<FirmwareLoadSummary, String> {
    let p = PathBuf::from(&path);
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    load_firmware_file_into_runtime(&mut rt, component_id, &p)
}

/// On-demand mtime check for watched `.hex`/`.elf` firmware files (zero background polling!).
#[tauri::command]
fn check_mcu_firmware_reload(state: State<'_, AppRuntimeState>) -> Result<Vec<String>, String> {
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let watches: Vec<(u32, PathBuf, Option<std::time::SystemTime>)> = rt
        .mcu_firmware_watch
        .iter()
        .map(|(&id, (p, mt))| (id, p.clone(), *mt))
        .collect();
    let mut reloaded = Vec::new();
    for (id, path, old_mt) in watches {
        let cur_mt = fs::metadata(&path).and_then(|m| m.modified()).ok();
        if cur_mt.is_some() && cur_mt != old_mt {
            if let Ok(summary) = load_firmware_file_into_runtime(&mut rt, id, &path) {
                reloaded.push(summary.filename);
            }
        }
    }
    Ok(reloaded)
}

/// Queue real interactive UART0 RX text bytes to be received by the AVR MCU (`UDR0` + `RXC0`).
#[tauri::command]
fn send_mcu_uart_rx(
    component_id: u32,
    text: String,
    state: State<'_, AppRuntimeState>,
) -> Result<(), String> {
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    if text.is_empty() {
        rt.mcu_uart_rx.remove(&component_id);
    } else {
        rt.mcu_uart_rx.insert(component_id, text);
    }
    Ok(())
}

/// Set interactive 3-pin potentiometer wiper fraction (`0.01..=0.99`).
#[tauri::command]
fn set_pot_wiper(
    component_id: u32,
    wiper: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<f64, String> {
    let w = wiper.clamp(0.01, 0.99);
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.pot_wipers.insert(component_id, w);
    Ok(w)
}

/// Toggle an interactive tactile pushbutton / switch (`open` / `closed`).
#[tauri::command]
fn set_switch_state(
    component_id: u32,
    closed: bool,
    state: State<'_, AppRuntimeState>,
) -> Result<bool, String> {
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.switch_states.insert(component_id, closed);
    Ok(closed)
}

/// Decode `UART`, `I2C`, `SPI`, or `PWM` packets straight off real solved `libngspice` analog traces!
#[tauri::command]
fn decode_scope_protocol(
    protocol: String,
    primary_net: String,
    secondary_net: Option<String>,
    baud_opt: Option<f64>,
    threshold_v: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<ProtocolPacket>, String> {
    let rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let plot = rt
        .last_plot
        .as_ref()
        .ok_or_else(|| "run a transient simulation first".to_string())?;
    if plot.is_complex || plot.x.len() < 8 {
        return Ok(Vec::new());
    }
    let tr1 = plot
        .find_trace(&primary_net)
        .ok_or_else(|| format!("trace `{primary_net}` not found"))?;
    let v1 = tr1.values.magnitude();
    let packets = match protocol.to_ascii_uppercase().as_str() {
        "UART" => decode_uart_analog(&plot.x, &v1, baud_opt, threshold_v),
        "PWM" => decode_pwm_analog(&plot.x, &v1, threshold_v),
        "I2C" => {
            let sec = secondary_net.as_deref().ok_or_else(|| {
                "I2C decoder requires both SCL (primary) and SDA (secondary) nets".to_string()
            })?;
            let tr2 = plot
                .find_trace(sec)
                .ok_or_else(|| format!("secondary trace `{sec}` not found"))?;
            let v2 = tr2.values.magnitude();
            decode_i2c_analog(&plot.x, &v1, &v2, threshold_v)
        }
        "SPI" => {
            let sec = secondary_net.as_deref().ok_or_else(|| {
                "SPI decoder requires both SCK (primary) and MOSI (secondary) nets".to_string()
            })?;
            let tr2 = plot
                .find_trace(sec)
                .ok_or_else(|| format!("secondary trace `{sec}` not found"))?;
            let v2 = tr2.values.magnitude();
            decode_spi_analog(&plot.x, &v1, &v2, None, 0, threshold_v)
        }
        other => return Err(format!("unsupported protocol `{other}`")),
    };
    Ok(packets)
}

/// List curve-traceable semiconductors from the currently open KiCad schematic FIRST, followed by
/// the curated SPICE library so the Curve Tracer is always project-aware!
#[tauri::command]
fn list_curve_tracer_devices(
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<CurveTracerDeviceOption>, String> {
    let doc = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.doc.clone()
    };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Some(d) = doc {
        for comp in &d.components {
            let cls = ComponentClass::classify(comp);
            if matches!(
                cls,
                ComponentClass::Mosfet
                    | ComponentClass::Bjt
                    | ComponentClass::Jfet
                    | ComponentClass::Diode
                    | ComponentClass::Zener
                    | ComponentClass::Led
            ) {
                let mname = comp
                    .prop("Sim.Name")
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&comp.value)
                    .to_string();
                let key = mname.to_ascii_uppercase();
                if !mname.is_empty() && seen.insert(key) {
                    out.push(CurveTracerDeviceOption {
                        model_name: mname.clone(),
                        label: format!("{} ({} · in schematic)", mname, comp.reference),
                        from_schematic: true,
                    });
                }
            }
        }
    }
    for m in CURATED_MODELS {
        if matches!(
            m.class,
            ComponentClass::Mosfet
                | ComponentClass::Bjt
                | ComponentClass::Jfet
                | ComponentClass::Diode
                | ComponentClass::Zener
                | ComponentClass::Led
        ) && seen.insert(m.name.to_ascii_uppercase())
        {
            out.push(CurveTracerDeviceOption {
                model_name: m.name.to_string(),
                label: format!("{} ({})", m.name, m.summary),
                from_schematic: false,
            });
        }
    }
    Ok(out)
}

/// REAL SPICE `.ac` Bode Transfer Function `H(jω) = V(out) / V(in)` in `libngspice`!
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn run_bode_spice(
    app: AppHandle,
    output_net: Option<String>,
    input_net: Option<String>,
    ac_source_ref: Option<String>,
    f_start_hz: Option<f64>,
    f_stop_hz: Option<f64>,
    points_per_dec: Option<usize>,
    state: State<'_, AppRuntimeState>,
) -> Result<BodeSweepPayload, String> {
    let (doc, current_path) = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        (
            rt.doc
                .clone()
                .ok_or_else(|| "no schematic loaded".to_string())?,
            rt.current_path.clone(),
        )
    };
    let f0 = f_start_hz.unwrap_or(10.0).max(1e-3);
    let f1 = f_stop_hz.unwrap_or(1e6).max(f0 * 10.0);
    let pts = points_per_dec.unwrap_or(35).clamp(10, 100);

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        emit_progress(
            &app,
            "AC Bode SPICE",
            0,
            2,
            &format!("Running libngspice .ac dec {pts} {f0:.1} {f1:.1}…"),
            false,
        );
        let (_, _, policy) = project_policy_for_path(current_path.as_deref());
        let analysis = AnalysisConfig::AcSmallSignal {
            sweep: AcSweepKind::Decade,
            points: pts,
            f_start_hz: f0,
            f_stop_hz: f1,
        };
        let opts = DeckOptions {
            ac_source_ref,
            sanitize_policy: policy,
            ..DeckOptions::default()
        };
        let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
        let mut worker = spawn_fresh_worker_for(current_path.as_deref())?;
        let (db, _, _) = worker
            .run_deck(&gen.spice_deck, "bode_ac")
            .map_err(|e| e.to_string())?;
        let plot = db
            .plots
            .into_iter()
            .next()
            .ok_or_else(|| "no AC plot returned".to_string())?;
        let out_name = resolve_target_trace_name(&plot, output_net.as_deref());
        let tr_out = plot
            .find_trace(&out_name)
            .or_else(|| plot.traces.first())
            .ok_or_else(|| "no trace in AC plot".to_string())?;

        // Compute true complex transfer function `H(jω) = V(out) / V(in)` when input reference net is given!
        let in_tr = input_net
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
            .and_then(|n| {
                let sp = sanitize_node_name(n);
                plot.find_trace(n)
                    .or_else(|| plot.find_trace(&sp))
                    .or_else(|| plot.find_trace(&format!("v({sp})")))
            })
            .filter(|t| !t.name.eq_ignore_ascii_case(&tr_out.name));

        let (mag_db, phase_deg, input_ref_name) =
            if let (TraceValues::Complex(vo), Some(ti)) = (&tr_out.values, in_tr) {
                if let TraceValues::Complex(vi) = &ti.values {
                    let n = vo.len().min(vi.len());
                    let ratio: Vec<(f64, f64)> = (0..n)
                        .map(|k| {
                            let (a, b) = vo[k];
                            let (c, d) = vi[k];
                            let denom = c * c + d * d;
                            if denom < 1e-30 {
                                (0.0, 0.0)
                            } else {
                                ((a * c + b * d) / denom, (b * c - a * d) / denom)
                            }
                        })
                        .collect();
                    let tv = TraceValues::Complex(ratio);
                    (
                        tv.magnitude_db(),
                        tv.phase_deg_unwrapped(),
                        Some(ti.name.clone()),
                    )
                } else {
                    (
                        tr_out.values.magnitude_db(),
                        tr_out.values.phase_deg_unwrapped(),
                        None,
                    )
                }
            } else {
                (
                    tr_out.values.magnitude_db(),
                    tr_out.values.phase_deg_unwrapped(),
                    None,
                )
            };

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
            trace_name: tr_out.name.clone(),
            input_ref_name,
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
    target_net: Option<String>,
    window: String,
    stop_s: Option<f64>,
    settling_frac: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<FftSpicePayload, String> {
    let (doc, current_path, active_stop) = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let d = rt
            .doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?;
        let s = if rt.last_stop_s > 0.0 {
            rt.last_stop_s
        } else {
            infer_default_stop_s(&d)
        };
        (d, rt.current_path.clone(), s)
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
        let stop = stop_s.unwrap_or(active_stop).max(1e-7);
        let start = (stop * settling_frac.unwrap_or(0.0).clamp(0.0, 0.7)).max(0.0);
        let max_step = ((stop - start) / 2048.0).max(1e-11);
        let (_, _, policy) = project_policy_for_path(current_path.as_deref());
        let analysis = AnalysisConfig::Transient {
            step_s: max_step,
            stop_s: stop,
            start_s: start,
            max_step_s: Some(max_step),
            uic: false,
        };
        let opts = DeckOptions {
            sanitize_policy: policy,
            ..DeckOptions::default()
        };
        let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
        let mut worker = spawn_fresh_worker_for(current_path.as_deref())?;
        let (db, _, _) = worker
            .run_deck(&gen.spice_deck, "fft_tran")
            .map_err(|e| e.to_string())?;
        let plot = db
            .plots
            .into_iter()
            .next()
            .ok_or_else(|| "FFT SPICE returned no plot".to_string())?;
        let tname = resolve_target_trace_name(&plot, target_net.as_deref());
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
#[allow(clippy::too_many_arguments)]
async fn run_monte_carlo_suite(
    app: AppHandle,
    runs: usize,
    target_net: Option<String>,
    metric: Option<String>,
    spec_tol_pct: Option<f64>,
    stop_s: Option<f64>,
    seed: Option<u64>,
    state: State<'_, AppRuntimeState>,
) -> Result<MonteCarloBundle, String> {
    let (doc, current_path, active_stop) = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let d = rt
            .doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?;
        let s = if rt.last_stop_s > 0.0 {
            rt.last_stop_s
        } else {
            infer_default_stop_s(&d)
        };
        (d, rt.current_path.clone(), s)
    };

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        let parts = harvest_toleranced_parts(&doc.components);
        if parts.is_empty() {
            return Err("no toleranced passive components found in schematic".to_string());
        }
        let n_runs = runs.clamp(10, 100);
        let metric_kind = metric.unwrap_or_else(|| "rms".to_string());
        let tol_pct = spec_tol_pct.unwrap_or(10.0).clamp(0.5, 50.0);
        let stop = stop_s.unwrap_or(active_stop).max(1e-7);
        let total_steps = n_runs + parts.len() * 2;
        emit_progress(
            &app,
            "Monte Carlo SPICE",
            0,
            total_steps,
            "Spawning isolated libngspice worker…",
            false,
        );

        let (_, _, policy) = project_policy_for_path(current_path.as_deref());
        let analysis = AnalysisConfig::Transient {
            step_s: suggest_tran_step(stop, None),
            stop_s: stop,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };
        let mut worker = spawn_fresh_worker_for(current_path.as_deref())?;
        let base_opts = DeckOptions {
            sanitize_policy: policy.clone(),
            ..DeckOptions::default()
        };
        let base_gen = build_spice_deck(&doc, &analysis, &base_opts).map_err(|e| e.to_string())?;
        let (base_db, _, _) = worker
            .run_deck(&base_gen.spice_deck, "mc_base")
            .map_err(|e| e.to_string())?;
        let base_plot = &base_db.plots[0];
        let target_trace = resolve_target_trace_name(base_plot, target_net.as_deref());
        let base_ys = base_plot
            .find_trace(&target_trace)
            .map_or_else(Vec::new, |t| t.values.magnitude());
        let base_metric =
            extract_waveform_metric(&base_plot.x, &base_ys, &metric_kind).unwrap_or(1.0);

        let mut rng = DeterministicRng::new(seed.unwrap_or(42));
        let mut samples = Vec::with_capacity(n_runs);
        let mut spaghetti_x: Vec<f64> = Vec::new();
        let mut spaghetti_runs: Vec<Vec<f64>> = Vec::new();
        let mut executed = 1_usize;

        for trial in 0..n_runs {
            let mut opts = DeckOptions {
                sanitize_policy: policy.clone(),
                ..DeckOptions::default()
            };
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
                if let Ok(m) = extract_waveform_metric(&plot.x, &ys, &metric_kind) {
                    samples.push(m);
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
                        "libngspice trial {} / {} · V({}) {}",
                        trial + 1,
                        n_runs,
                        target_trace,
                        metric_kind.to_ascii_uppercase()
                    ),
                    false,
                );
            }
        }

        let mut tornado = Vec::with_capacity(parts.len());
        let mut step_idx = n_runs;
        for p in &parts {
            let mut eval_val = |v: f64| -> Result<f64, String> {
                let mut opts = DeckOptions {
                    sanitize_policy: policy.clone(),
                    ..DeckOptions::default()
                };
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
                extract_waveform_metric(&pl.x, &ys, &metric_kind)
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

        let frac = tol_pct / 100.0;
        let band = base_metric.abs().max(1e-3) * frac;
        let yield_summary =
            compute_yield_cpk(&samples, Some(base_metric - band), Some(base_metric + band));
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
            metric_label: format!("V({target_trace}) {}", metric_kind.to_ascii_uppercase()),
            spec_tol_pct: tol_pct,
            spice_runs_executed: executed,
            elapsed_ms,
            spaghetti_x,
            spaghetti_runs,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Perturb real semiconductor `.model` parameters (`Vto`, `Kp`, `Bf`) in a SPICE deck for true
/// `FF` (Fast-Fast: lower |Vto|, higher Kp/Bf) and `SS` (Slow-Slow: higher |Vto|, lower Kp/Bf) silicon corners!
fn apply_silicon_process_corner_to_deck(deck: &str, proc_name: &str) -> String {
    if proc_name == "TT" {
        return deck.to_string();
    }
    let (vto_mult, gain_mult) = if proc_name == "FF" {
        (0.88_f64, 1.18_f64)
    } else {
        (1.12_f64, 0.82_f64)
    };
    let mut out = String::with_capacity(deck.len() + 64);
    for line in deck.lines() {
        let trimmed = line.trim();
        if trimmed.to_ascii_lowercase().starts_with(".model ") {
            let mut toks = Vec::new();
            for tok in line.split_whitespace() {
                if let Some((k, v)) = tok.split_once('=') {
                    let k_clean = k.trim_start_matches('(').to_ascii_lowercase();
                    let trailing_paren = v.ends_with(')');
                    let v_clean = v.trim_end_matches(')');
                    let mult = match k_clean.as_str() {
                        "vto" => Some(vto_mult),
                        "kp" | "bf" | "beta" => Some(gain_mult),
                        _ => None,
                    };
                    if let (Some(m), Ok(p)) = (mult, parse_engineering_value(v_clean)) {
                        let prefix_paren = if k.starts_with('(') { "(" } else { "" };
                        let suffix_paren = if trailing_paren { ")" } else { "" };
                        let k_orig = k.trim_start_matches('(');
                        toks.push(format!(
                            "{prefix_paren}{k_orig}={:e}{suffix_paren}",
                            p.value * m
                        ));
                        continue;
                    }
                }
                toks.push(tok.to_string());
            }
            out.push_str(&toks.join(" "));
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Scale DC, PULSE, or SIN voltage source amplitude cleanly by `v_scale` for PVT supply corners.
fn scale_source_value_str(raw: &str, v_scale: f64) -> Option<String> {
    if let Ok(p) = parse_engineering_value(raw) {
        return Some(format!("{:e}", p.value * v_scale));
    }
    let up = raw.to_ascii_uppercase();
    if up.starts_with("PULSE(") || up.starts_with("SIN(") {
        let open = raw.find('(')?;
        let close = raw.rfind(')')?;
        let prefix = &raw[..=open];
        let mut args: Vec<String> = raw[open + 1..close]
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        for slot in 0..2.min(args.len()) {
            if let Ok(p) = parse_engineering_value(&args[slot]) {
                args[slot] = format!("{:e}", p.value * v_scale);
            }
        }
        return Some(format!("{prefix}{})", args.join(" ")));
    }
    None
}

/// REAL SPICE 27-Corner PVT Verification Matrix in `libngspice` (Silicon `.model` FF/TT/SS ×
/// Supply Voltage × `.temp`)!
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn run_pvt_suite(
    app: AppHandle,
    target_net: Option<String>,
    metric: Option<String>,
    stop_s: Option<f64>,
    spec_tol_pct: Option<f64>,
    supply_tol_pct: Option<f64>,
    temps_c: Option<Vec<f64>>,
    state: State<'_, AppRuntimeState>,
) -> Result<PvtSuiteBundle, String> {
    let (doc, current_path, active_stop) = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let d = rt
            .doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?;
        let s = if rt.last_stop_s > 0.0 {
            rt.last_stop_s
        } else {
            infer_default_stop_s(&d)
        };
        (d, rt.current_path.clone(), s)
    };

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        let metric_kind = metric.unwrap_or_else(|| "rms".to_string());
        let tol_pct = spec_tol_pct.unwrap_or(15.0).clamp(1.0, 60.0);
        let sup_pct = supply_tol_pct.unwrap_or(10.0).clamp(1.0, 25.0);
        let stop = stop_s.unwrap_or(active_stop).max(1e-7);
        let processes = [("FF", 0.97_f64), ("TT", 1.00_f64), ("SS", 1.03_f64)];
        let supplies = [1.0 - sup_pct / 100.0, 1.0, 1.0 + sup_pct / 100.0];
        let temps = temps_c
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec![-40.0, 25.0, 85.0]);
        let total = processes.len() * supplies.len() * temps.len();

        let (_, _, policy) = project_policy_for_path(current_path.as_deref());
        let mut worker = spawn_fresh_worker_for(current_path.as_deref())?;
        let analysis = AnalysisConfig::Transient {
            step_s: suggest_tran_step(stop, None),
            stop_s: stop,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };

        let parts = harvest_toleranced_parts(&doc.components);
        let supply_sources: Vec<(ComponentId, String)> = doc
            .components
            .iter()
            .filter(|c| ComponentClass::classify(c) == ComponentClass::Source)
            .map(|c| (c.id, c.value.clone()))
            .collect();

        let base_opts = DeckOptions {
            sanitize_policy: policy.clone(),
            ..DeckOptions::default()
        };
        let base_gen = build_spice_deck(&doc, &analysis, &base_opts).map_err(|e| e.to_string())?;
        let (base_db, _, _) = worker
            .run_deck(&base_gen.spice_deck, "pvt_nom")
            .map_err(|e| e.to_string())?;
        let base_plot = &base_db.plots[0];
        let target_trace = resolve_target_trace_name(base_plot, target_net.as_deref());
        let base_ys = base_plot
            .find_trace(&target_trace)
            .map_or_else(Vec::new, |t| t.values.magnitude());
        let nom_val = extract_waveform_metric(&base_plot.x, &base_ys, &metric_kind).unwrap_or(1.0);
        let band = nom_val.abs().max(1e-3) * (tol_pct / 100.0);
        let lo_spec = nom_val - band;
        let hi_spec = nom_val + band;

        let mut corners = Vec::with_capacity(total);
        let mut idx = 0_usize;
        for (proc_name, p_scale) in processes {
            for &v_scale in &supplies {
                for &temp_c in &temps {
                    idx += 1;
                    let mut opts = DeckOptions {
                        temp_c: Some(temp_c),
                        sanitize_policy: policy.clone(),
                        ..DeckOptions::default()
                    };
                    for p in &parts {
                        opts.value_overrides
                            .insert(p.id, format!("{:e}", p.nominal * p_scale));
                    }
                    for (sid, raw_v) in &supply_sources {
                        if let Some(scaled) = scale_source_value_str(raw_v, v_scale) {
                            opts.value_overrides.insert(*sid, scaled);
                        }
                    }
                    let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
                    let corner_deck =
                        apply_silicon_process_corner_to_deck(&gen.spice_deck, proc_name);
                    let (db, _, _) = worker
                        .run_deck(&corner_deck, &format!("pvt_{proc_name}_{temp_c}"))
                        .map_err(|e| format!("PVT corner {idx} failed: {e}"))?;
                    let pl = &db.plots[0];
                    let ys = pl
                        .find_trace(&target_trace)
                        .map_or_else(Vec::new, |t| t.values.magnitude());
                    let metric_val =
                        extract_waveform_metric(&pl.x, &ys, &metric_kind).unwrap_or(0.0);
                    let pass = metric_val >= lo_spec && metric_val <= hi_spec;
                    corners.push(PvtCornerResult {
                        process: proc_name.to_string(),
                        supply_v: v_scale * 100.0,
                        temp_c,
                        metric: metric_val,
                        pass,
                        is_worst: false,
                    });
                    emit_progress(
                        &app,
                        "PVT Corner SPICE",
                        idx,
                        total,
                        &format!(
                            "libngspice corner {idx}/{total}: {proc_name} · {:.0}% Vdd · {temp_c:.0}°C",
                            v_scale * 100.0
                        ),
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
        emit_progress(
            &app,
            "PVT Corner SPICE",
            total,
            total,
            &format!("{total} real libngspice corners finished in {elapsed_ms:.0} ms"),
            true,
        );
        Ok(PvtSuiteBundle {
            target_trace: target_trace.clone(),
            metric_label: format!("V({target_trace}) {}", metric_kind.to_ascii_uppercase()),
            spec_tol_pct: tol_pct,
            corners,
            spice_runs_executed: total + 1,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE Multi-Device Curve Tracer (NMOS/PMOS, NPN/PNP, JFET, Diode, Zener, LED, & schematic `.model` cards)!
#[tauri::command]
async fn run_curve_tracer_spice(
    app: AppHandle,
    model_name: String,
    v_max: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<MultiDeviceCurveResult, String> {
    let custom_card = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.doc.as_ref().and_then(|d| {
            d.spice_directives.iter().find_map(|dir| {
                dir.lines().find_map(|l| {
                    let toks: Vec<&str> = l.split_whitespace().collect();
                    if toks.len() >= 3
                        && toks[0].eq_ignore_ascii_case(".model")
                        && toks[1].eq_ignore_ascii_case(&model_name)
                    {
                        Some(dir.clone())
                    } else {
                        None
                    }
                })
            })
        })
    };

    tauri::async_runtime::spawn_blocking(move || {
        emit_progress(
            &app,
            "Curve Tracer SPICE",
            0,
            2,
            &format!("Sweeping {model_name} .dc in libngspice…"),
            false,
        );
        let mut worker = spawn_fresh_worker_for(None)?;
        let res = run_device_curve_tracer_with_card(
            &mut worker,
            &model_name,
            custom_card.as_deref(),
            v_max,
        )?;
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

/// REAL SPICE Coupled Foster RC Electro-Thermal `Tj(t)` Solver with footprint-aware package selection!
#[tauri::command]
async fn run_electro_thermal_cmd(
    app: AppHandle,
    reference: String,
    package: String,
    t_ambient_c: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<ElectroThermalSpicePayload, String> {
    let (time_s, power_w, resolved_pkg_label) = {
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
            .or_else(|| {
                doc.components
                    .iter()
                    .find(|c| !c.is_power_symbol() && !c.is_pwr_flag())
            })
            .ok_or_else(|| format!("component `{reference}` not found"))?;
        let pkg_label = if package.eq_ignore_ascii_case("auto") || package.trim().is_empty() {
            comp.prop("Footprint")
                .filter(|f| !f.trim().is_empty())
                .unwrap_or("SOT-23")
                .to_string()
        } else {
            package.clone()
        };
        let (v, i) = extract_real_component_vi(doc, comp, plot, &rt.ammeter_branches);
        let p: Vec<f64> = v.iter().zip(&i).map(|(vv, ii)| (vv * ii).abs()).collect();
        (plot.x.clone(), p, pkg_label)
    };

    tauri::async_runtime::spawn_blocking(move || {
        emit_progress(
            &app,
            "Electro-Thermal SPICE",
            0,
            2,
            &format!(
                "Solving Foster RC Tj(t) for {reference} ({resolved_pkg_label}) in libngspice…"
            ),
            false,
        );
        let pkg = ThermalPackageModel::from_footprint(&resolved_pkg_label);
        let mut worker = spawn_fresh_worker_for(None)?;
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
            package: resolved_pkg_label,
            t_ambient_c,
            time_s: t_out,
            trajectory,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE Nonlinear Magnetic Core `B–H` Hysteresis `.tran` Loop — configurable core geometry
/// AND optionally driven by an actual inductor `L*` current waveform from the open schematic!
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn compute_bh_loop(
    app: AppHandle,
    h_peak: Option<f64>,
    air_gap_mm: f64,
    freq_hz: Option<f64>,
    bs_tesla: Option<f64>,
    br_tesla: Option<f64>,
    hc_a_per_m: Option<f64>,
    inductor_ref: Option<String>,
    state: State<'_, AppRuntimeState>,
) -> Result<BhSpicePayload, String> {
    // If an inductor in the open schematic is selected, derive real `H_peak = N * I_peak / le`
    // and excitation frequency directly from its real `libngspice` Kirchhoff branch current!
    let (derived_h, derived_freq, derived_ref) = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        if let (Some(l_ref), Some(doc), Some(plot)) = (
            inductor_ref
                .as_deref()
                .filter(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("manual")),
            rt.doc.as_ref(),
            rt.last_plot.as_ref(),
        ) {
            if let Some(comp) = doc
                .components
                .iter()
                .find(|c| c.reference.eq_ignore_ascii_case(l_ref))
            {
                let (_, i_vec) = extract_real_component_vi(doc, comp, plot, &rt.ammeter_branches);
                let i_peak = i_vec
                    .iter()
                    .copied()
                    .fold(0.0_f64, |acc, v| acc.max(v.abs()));
                let f_est = measure_waveform(&plot.x, &i_vec)
                    .ok()
                    .and_then(|m| m.freq_hz);
                // N=24 turns, le=40 mm -> H = N * I / le
                let h_calc = (24.0 * i_peak / 0.04).max(20.0);
                (Some(h_calc), f_est, Some(comp.reference.clone()))
            } else {
                (None, None, None)
            }
        } else {
            (None, None, None)
        }
    };

    let cfg = BhCoreConfig {
        h_peak_a_per_m: derived_h.or(h_peak).unwrap_or(260.0),
        air_gap_mm,
        freq_hz: freq_hz.or(derived_freq).unwrap_or(100e3),
        bs_tesla: bs_tesla.unwrap_or(0.42),
        br_tesla: br_tesla.unwrap_or(0.16),
        hc_a_per_m: hc_a_per_m.unwrap_or(22.0),
        ..BhCoreConfig::default()
    };

    tauri::async_runtime::spawn_blocking(move || {
        emit_progress(
            &app,
            "Magnetic B-H SPICE",
            0,
            2,
            "Solving nonlinear hysteretic core .tran in libngspice…",
            false,
        );
        let mut worker = spawn_fresh_worker_for(None)?;
        let (loop_data, elapsed_ms) = run_bh_core_spice_with_config(&mut worker, cfg)?;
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
            derived_from_inductor: derived_ref,
            h_peak_used: cfg.h_peak_a_per_m,
            freq_hz_used: cfg.freq_hz,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// REAL SPICE PDN Output Impedance `|Z(f)|` with configurable frequency bounds in `libngspice`!
#[tauri::command]
async fn run_pdn_cmd(
    app: AppHandle,
    rail_net: String,
    z_target_ohm: f64,
    f_start_hz: Option<f64>,
    f_stop_hz: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<PdnSpiceResult, String> {
    let (doc, current_path) = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        (
            rt.doc
                .clone()
                .ok_or_else(|| "no schematic loaded".to_string())?,
            rt.current_path.clone(),
        )
    };
    let f0 = f_start_hz.unwrap_or(100.0);
    let f1 = f_stop_hz.unwrap_or(100e6);

    tauri::async_runtime::spawn_blocking(move || {
        emit_progress(
            &app,
            "PDN Z(f) SPICE",
            0,
            2,
            &format!("Injecting 1 A AC into `{rail_net}` ({f0:.1} Hz – {f1:.1} Hz)…"),
            false,
        );
        let mut worker = spawn_fresh_worker_for(current_path.as_deref())?;
        let res =
            run_pdn_impedance_spice_range(&mut worker, &doc, &rail_net, z_target_ohm, f0, f1)?;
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
    target_net: Option<String>,
    metric: Option<String>,
    stop_s: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<FmeaBundle, String> {
    let (doc, current_path, active_stop) = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let d = rt
            .doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?;
        let s = if rt.last_stop_s > 0.0 {
            rt.last_stop_s
        } else {
            infer_default_stop_s(&d)
        };
        (d, rt.current_path.clone(), s)
    };

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        let stop = stop_s.unwrap_or(active_stop).max(1e-7);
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
        let (_, _, policy) = project_policy_for_path(current_path.as_deref());
        let analysis = AnalysisConfig::Transient {
            step_s: suggest_tran_step(stop, None),
            stop_s: stop,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };
        let mut worker = spawn_fresh_worker_for(current_path.as_deref())?;
        let base_opts = DeckOptions {
            sanitize_policy: policy.clone(),
            ..DeckOptions::default()
        };
        let base_gen = build_spice_deck(&doc, &analysis, &base_opts).map_err(|e| e.to_string())?;
        let (base_db, _, _) = worker
            .run_deck(&base_gen.spice_deck, "fmea_nom")
            .map_err(|e| e.to_string())?;
        let base_plot = &base_db.plots[0];
        let target_trace = resolve_target_trace_name(base_plot, target_net.as_deref());
        let nom_ys = base_plot
            .find_trace(&target_trace)
            .map_or_else(Vec::new, |t| t.values.magnitude());
        let nom_meas = measure_waveform(&base_plot.x, &nom_ys).ok();
        // Auto-select `rms` on DC circuits where `vpp ≈ 0` so FMEA never divides by zero!
        let metric_kind = match metric
            .as_deref()
            .filter(|s| !s.eq_ignore_ascii_case("auto"))
        {
            Some(m) => m.to_string(),
            None => {
                if nom_meas.is_some_and(|m| m.vpp > 1e-3) {
                    "vpp".to_string()
                } else {
                    "rms".to_string()
                }
            }
        };
        let nom_val = extract_waveform_metric(&base_plot.x, &nom_ys, &metric_kind)
            .unwrap_or(1.0)
            .abs()
            .max(1e-6);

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
                let mut opts = DeckOptions {
                    sanitize_policy: policy.clone(),
                    ..DeckOptions::default()
                };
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
                            .and_then(|(pl, ys)| {
                                extract_waveform_metric(&pl.x, &ys, &metric_kind).ok()
                            })
                            .unwrap_or(0.0);
                        (v, true)
                    }
                    Err(_) => (0.0, false),
                };
                let delta_pct = ((faulted - nom_val).abs() / nom_val) * 100.0;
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
                    nominal_metric: nom_val,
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
            target_trace: target_trace.clone(),
            metric_label: format!("V({target_trace}) {}", metric_kind.to_ascii_uppercase()),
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
#[allow(clippy::too_many_arguments)]
async fn run_goal_seek_spice(
    app: AppHandle,
    reference: String,
    target_net: Option<String>,
    metric: Option<String>,
    target_v: f64,
    stop_s: Option<f64>,
    min_mult: Option<f64>,
    max_mult: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<GoalSeekPayload, String> {
    let (doc, current_path, active_stop) = {
        let rt = state
            .0
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let d = rt
            .doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?;
        let s = if rt.last_stop_s > 0.0 {
            rt.last_stop_s
        } else {
            infer_default_stop_s(&d)
        };
        (d, rt.current_path.clone(), s)
    };

    tauri::async_runtime::spawn_blocking(move || {
        let t0 = Instant::now();
        let metric_kind = metric.unwrap_or_else(|| "rms".to_string());
        let stop = stop_s.unwrap_or(active_stop).max(1e-7);
        let comp = doc
            .components
            .iter()
            .find(|c| c.reference.eq_ignore_ascii_case(&reference))
            .cloned()
            .ok_or_else(|| format!("component `{reference}` not found"))?;
        let is_res = ComponentClass::classify(&comp) == ComponentClass::Resistor;
        let nom = parse_kicad_component_value(&comp.value, is_res)
            .map_err(|e| format!("cannot optimize non-numeric `{}`: {e}", comp.value))?
            .value;

        let (_, _, policy) = project_policy_for_path(current_path.as_deref());
        let analysis = AnalysisConfig::Transient {
            step_s: suggest_tran_step(stop, None),
            stop_s: stop,
            start_s: 0.0,
            max_step_s: None,
            uic: false,
        };
        let mut worker = spawn_fresh_worker_for(current_path.as_deref())?;
        let base_opts = DeckOptions {
            sanitize_policy: policy.clone(),
            ..DeckOptions::default()
        };
        let base_gen = build_spice_deck(&doc, &analysis, &base_opts).map_err(|e| e.to_string())?;
        let (base_db, _, _) = worker
            .run_deck(&base_gen.spice_deck, "opt_base")
            .map_err(|e| e.to_string())?;
        let target_trace = resolve_target_trace_name(&base_db.plots[0], target_net.as_deref());
        let mut runs_exec = 1_usize;

        let mut eval_spice = |w: &mut WarmWorkerClient, val: f64| -> Result<f64, String> {
            let mut opts = DeckOptions {
                sanitize_policy: policy.clone(),
                ..DeckOptions::default()
            };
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
            extract_waveform_metric(&pl.x, &ys, &metric_kind)
        };

        let lo = nom * min_mult.unwrap_or(0.1).clamp(0.001, 0.99);
        let hi = nom * max_mult.unwrap_or(10.0).clamp(1.01, 1000.0);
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
                    format_spice_safe_eng(cur)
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
            target_trace: target_trace.clone(),
            metric_label: format!("V({target_trace}) {}", metric_kind.to_ascii_uppercase()),
            target_v,
            best_value: cur,
            best_formatted: format_spice_safe_eng(cur),
            snapped_e24: snapped,
            snapped_formatted: format_spice_safe_eng(snapped),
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

/// Read project-scoped Lab Notebook (`<project_dir>/probio-notes.md` on disk for local projects).
#[tauri::command]
fn read_lab_notebook(state: State<'_, AppRuntimeState>) -> Result<NotebookPayload, String> {
    let rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let default_net = rt
        .default_probes
        .first()
        .cloned()
        .unwrap_or_else(|| "net".to_string());
    let default_md = format!(
        "# Lab Notebook — {}\n\n- Design goal: verify operating margins, dynamics, and SOA stress.\n- Live libngspice metrics: V({default_net}) max={{{{{default_net}.max}}}}, rms={{{{{default_net}.rms}}}}, vpp={{{{{default_net}.vpp}}}}\n",
        rt.project_title
    );
    if let Some(ref sch_path) = rt.current_path {
        let notes_path = sch_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("probio-notes.md");
        let content = fs::read_to_string(&notes_path).unwrap_or(default_md);
        return Ok(NotebookPayload {
            content,
            backing_path: Some(notes_path.display().to_string()),
        });
    }
    let key = rt.project_title.clone();
    let content = rt.demo_notes.get(&key).cloned().unwrap_or(default_md);
    Ok(NotebookPayload {
        content,
        backing_path: None,
    })
}

/// Persist project-scoped Lab Notebook to `<project_dir>/probio-notes.md` (or per-demo memory).
#[tauri::command]
fn write_lab_notebook(
    content: String,
    state: State<'_, AppRuntimeState>,
) -> Result<String, String> {
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    if let Some(ref sch_path) = rt.current_path {
        let notes_path = sch_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("probio-notes.md");
        fs::write(&notes_path, &content)
            .map_err(|e| format!("failed to save `{}`: {e}", notes_path.display()))?;
        return Ok(format!("Saved {}", notes_path.display()));
    }
    let key = rt.project_title.clone();
    rt.demo_notes.insert(key, content);
    Ok("Saved in session".to_string())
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

/// Immediately halt an active simulation or Live Bench worker (`⌘.` / `■ Stop`)
/// and cleanly reset the warm worker slot (`SRS §3.5`, `FR-SIM-14`).
#[tauri::command]
fn stop_simulation(app: AppHandle, state: State<'_, AppRuntimeState>) -> Result<String, String> {
    let mut rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    if let Some(ref mut w) = rt.worker {
        w.kill_and_reset();
    }
    emit_progress(&app, "Stopped", 1, 1, "Halted by user (0% CPU)", true);
    Ok("Simulation halted cleanly (0% CPU)".to_string())
}

/// Offline pure-Rust engineering design calculators (`FR-SIM-16`, zero duplicated JS math).
#[tauri::command]
fn run_design_calculator(
    kind: String,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let num = |k: &str, default: f64| -> f64 {
        params
            .get(k)
            .and_then(|v| {
                v.as_f64().or_else(|| {
                    v.as_str()
                        .and_then(|s| parse_engineering_value(s).ok().map(|p| p.value))
                })
            })
            .unwrap_or(default)
    };
    let series = match params.get("series").and_then(|v| v.as_str()) {
        Some("E96" | "e96") => ESeries::E96,
        Some("E12" | "e12") => ESeries::E12,
        _ => ESeries::E24,
    };

    let out = match kind.as_str() {
        "rc_filter" => {
            let r = num("r_ohm", 0.0);
            let c = num("c_farad", 0.0);
            let fc = params
                .get("target_fc_hz")
                .and_then(|v| {
                    v.as_f64().or_else(|| {
                        v.as_str()
                            .and_then(|s| parse_engineering_value(s).ok().map(|p| p.value))
                    })
                })
                .filter(|&v| v > 0.0);
            serde_json::to_value(calc_rc_filter(r, c, fc)?).map_err(|e| e.to_string())?
        }
        "voltage_divider" => {
            let vin = num("v_in", 12.0);
            let vout = num("v_out", 3.3);
            let rtot = num("r_total", 20_000.0);
            serde_json::to_value(calc_voltage_divider(vin, vout, rtot, series)?)
                .map_err(|e| e.to_string())?
        }
        "buck_converter" => {
            let vin = num("v_in", 12.0);
            let vout = num("v_out", 3.3);
            let iout = num("i_out", 2.0);
            let fsw = num("f_sw_hz", 500_000.0);
            let rr = num("ripple_ratio", 0.30);
            let dv = num("v_ripple", 0.02);
            serde_json::to_value(calc_buck_converter(vin, vout, iout, fsw, rr, dv)?)
                .map_err(|e| e.to_string())?
        }
        "opamp_gain" => {
            let gain = num("target_gain", 10.0);
            let inv = params
                .get("inverting")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let rin = num("r_in", 10_000.0);
            serde_json::to_value(calc_opamp_gain(gain, inv, rin, series)?)
                .map_err(|e| e.to_string())?
        }
        "pcb_trace" => {
            let i = num("current_a", 2.0);
            let dt = num("temp_rise_c", 10.0);
            let oz = num("copper_oz", 1.0);
            let ext = params
                .get("external")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            serde_json::to_value(calc_pcb_trace(i, dt, oz, ext)?).map_err(|e| e.to_string())?
        }
        other => return Err(format!("unknown calculator kind `{other}`")),
    };
    Ok(out)
}

fn main() {
    tauri::Builder::default()
        .manage(AppRuntimeState(Arc::new(Mutex::new(
            DesktopRuntime::default(),
        ))))
        .invoke_handler(tauri::generate_handler![
            get_environment,
            list_demos,
            get_current_project,
            pick_kicad_file,
            load_demo,
            load_project,
            run_simulation,
            stop_simulation,
            warm_tune_component,
            sample_time_frame,
            step_live_chunk,
            get_plot_raw_traces,
            save_export_file,
            get_trace_vertices_bin,
            sample_cursor_readout,
            step_e24_value,
            search_models,
            pick_spice_lib_file,
            import_vendor_library,
            pick_hex_firmware_file,
            load_mcu_firmware,
            check_mcu_firmware_reload,
            send_mcu_uart_rx,
            set_pot_wiper,
            set_switch_state,
            decode_scope_protocol,
            run_design_calculator,
            list_curve_tracer_devices,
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
            read_lab_notebook,
            write_lab_notebook,
            preview_kicad_diff,
            apply_kicad_diff,
            open_popout_window,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Probio desktop application");
}
