//! Pure-Cargo Tauri v2 Desktop Shell for Probio (Probium UI, `ADR-0002`).
//!
//! Serves zero-build ES modules + canonical `tokens.css` under strict CSP (`default-src 'self'`),
//! supervises the crash-isolated warm `probio-sim-worker`, streams decimated `f32` plot vertices
//! via pull-based binary `tauri::ipc::Response`, and keeps all electrical math in Rust `f64`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(clippy::needless_pass_by_value)] // Required by Tauri v2 `#[tauri::command]` macro signatures

mod demos;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use probio_app_core::select_decimated_vertices_f32;
use probio_core::dsp::{
    analyze_bode_stability, compute_fft, measure_waveform, BodeStability, FftResult,
    WaveformMeasurements, WindowKind,
};
use probio_core::signal::{PlotData, TraceValues};
use probio_core::value::{format_engineering, parse_engineering_value, ESeries};
use probio_core::{ComponentId, Unit};
use probio_kicad::{
    apply_symbol_patches_in_memory, audit_component_parameters, compute_contextual_diff,
    load_hierarchical_schematic, parse_kicad_sch_str, search_curated_models,
    write_symbol_patches_atomic, CuratedModel, DiffLine, ParameterIssue, SchematicDocument,
    SymbolPatch,
};
use probio_sim::{
    audit_soa_stress, build_spice_deck, compute_bh_hysteresis_loop, discover_environment,
    harvest_toleranced_parts, lint_circuit_operating_point, pinpoint_convergence_root_cause,
    run_monte_carlo, run_pvt_corner_matrix, run_tornado_sensitivity, simulate_electro_thermal_tj,
    suggest_tran_step, AcSweepKind, AnalysisConfig, BhLoopResult, CircuitLintFinding,
    ConvergenceDiagnosis, DeckOptions, EnvironmentReport, FaultMode, MonteCarloReport,
    PvtCornerResult, SoaComponentReport, ThermalPackageModel, ThermalTrajectory, TornadoBar,
    VirtualBenchElement, WarmWorkerClient,
};
use serde::{Deserialize, Serialize};
use tauri::{ipc::Response, AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};

use crate::demos::{demo_schematic_source, DemoMetadata, DEMOS};

#[derive(Default)]
struct DesktopRuntime {
    current_path: Option<PathBuf>,
    current_source: String,
    doc: Option<SchematicDocument>,
    param_bindings: HashMap<String, String>,
    last_plot: Option<PlotData>,
    last_deck: String,
    last_log: String,
    worker: Option<WarmWorkerClient>,
}

struct AppRuntimeState(Mutex<DesktopRuntime>);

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
    thermal_tj: Option<ThermalTrajectory>,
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

fn ensure_worker(rt: &mut DesktopRuntime) -> Result<&mut WarmWorkerClient, String> {
    if rt.worker.is_none() {
        let env = discover_environment();
        let worker_bin = env.worker_bin_path.ok_or_else(|| {
            "probio-sim-worker binary not found (run `cargo build -p probio-sim-worker`)"
                .to_string()
        })?;
        let client = WarmWorkerClient::spawn(worker_bin, env.libngspice_path)
            .map_err(|e| format!("failed to spawn probio-sim-worker: {e}"))?;
        rt.worker = Some(client);
    }
    rt.worker
        .as_mut()
        .ok_or_else(|| "worker unavailable".to_string())
}

fn summarize_plot(
    doc: &SchematicDocument,
    plot: &PlotData,
    elapsed_ms: f64,
    deck: String,
    log: String,
) -> SimulationSummaryPayload {
    let x_min = plot.x.first().copied().unwrap_or(0.0);
    let x_max = plot.x.last().copied().unwrap_or(1.0);
    let mut traces = Vec::with_capacity(plot.traces.len());
    let mut node_dc_voltages = HashMap::new();

    for tr in &plot.traces {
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

    // Automatic FFT on primary real transient output trace (`vout` / `out` / first trace)
    let primary_trace = plot
        .find_trace("vout")
        .or_else(|| plot.find_trace("out"))
        .or_else(|| plot.traces.first());

    let fft = if !plot.is_complex && plot.x.len() >= 64 {
        primary_trace.and_then(|tr| {
            let ys = tr.values.magnitude();
            compute_fft(&plot.x, &ys, 1024, WindowKind::Hann).ok()
        })
    } else {
        None
    };

    // Automatic Bode stability summary on `.ac` complex plots
    let bode = if plot.is_complex {
        primary_trace.map(|tr| {
            let mag_db = tr.values.magnitude_db();
            let phase_deg = tr.values.phase_deg_unwrapped();
            analyze_bode_stability(&plot.x, &mag_db, &phase_deg)
        })
    } else {
        None
    };

    // Automatic SOA audit & Foster RC Tj(t) trajectory for active/resistor parts
    let mut soa = Vec::new();
    let mut thermal_tj = None;
    if !plot.is_complex && plot.x.len() >= 4 {
        let v_sig = primary_trace.map_or_else(|| vec![0.0; plot.x.len()], |t| t.values.magnitude());
        for comp in &doc.components {
            if comp.is_power_symbol() {
                continue;
            }
            let r_est = parse_engineering_value(&comp.value).map_or(100.0, |p| p.value.max(1.0));
            let i_est: Vec<f64> = v_sig.iter().map(|v| (v / r_est).abs()).collect();
            let rep = audit_soa_stress(comp, &plot.x, &v_sig, &i_est);
            if thermal_tj.is_none() && rep.peak_p_w > 1e-4 {
                let p_t: Vec<f64> = v_sig
                    .iter()
                    .zip(&i_est)
                    .map(|(v, i)| (v * i).abs())
                    .collect();
                thermal_tj = Some(simulate_electro_thermal_tj(
                    &plot.x,
                    &p_t,
                    25.0,
                    ThermalPackageModel::sot23(),
                ));
            }
            soa.push(rep);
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
        thermal_tj,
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
    args: SimRunArgs,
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

    let analysis = match args.analysis.as_str() {
        "op" => AnalysisConfig::OperatingPoint,
        "ac" => AnalysisConfig::AcSmallSignal {
            sweep: AcSweepKind::Decade,
            points: 30,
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
    rt.last_deck.clone_from(&gen.spice_deck);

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
    let summary = summarize_plot(&doc, &plot, elapsed_ms, gen.spice_deck, log.clone());
    rt.last_plot = Some(plot);
    rt.last_log = log;
    Ok(summary)
}

/// Blazing-fast warm-worker Bench Knob / `⌥+Scroll` E24 live re-simulation (`< 20 ms`).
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

    let worker = ensure_worker(&mut rt)?;
    let (db, log, elapsed_ms) = worker
        .alter_param_and_rerun(&p_name, parsed.value, &reference)
        .map_err(|e| e.to_string())?;

    let plot = db
        .plots
        .into_iter()
        .next()
        .ok_or_else(|| "empty plot on warm re-sim".to_string())?;
    let summary = summarize_plot(&doc, &plot, elapsed_ms, deck_copy, log.clone());
    rt.last_plot = Some(plot);
    rt.last_log = log;
    Ok(summary)
}

/// Pull-based binary `tauri::ipc::Response` streaming raw little-endian `f32` plot vertices
/// (`[x0, y0, x1, y1, ...]`) computed in `f64` Rust Selectors — ZERO JSON float serialization!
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

/// Exact double-precision `f64` hover/cursor readout selector (`NFR-ACC-01`).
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
    let mut values = Vec::with_capacity(plot.traces.len());
    for tr in &plot.traces {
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

/// Step a value along the E24 series (for `⌥+Scroll` schematic & inspector tuning).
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

#[tauri::command]
fn run_monte_carlo_suite(
    runs: usize,
    state: State<'_, AppRuntimeState>,
) -> Result<MonteCarloBundle, String> {
    let rt = state
        .0
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt
        .doc
        .as_ref()
        .ok_or_else(|| "no schematic loaded".to_string())?;
    let parts = harvest_toleranced_parts(&doc.components);
    if parts.is_empty() {
        return Err("no toleranced passive components found".to_string());
    }
    // Analytical closed-form transfer / cutoff proxy for instant interactive statistical preview
    let nominal_eval = |m: &HashMap<ComponentId, f64>| {
        let mut r_sum = 0.0_f64;
        let mut c_sum = 0.0_f64;
        for p in &parts {
            let v = m.get(&p.id).copied().unwrap_or(p.nominal);
            if p.reference.starts_with('R') {
                r_sum += v;
            } else if p.reference.starts_with('C') || p.reference.starts_with('L') {
                c_sum += v;
            }
        }
        if r_sum > 0.0 && c_sum > 0.0 {
            1.0 / (std::f64::consts::TAU * (r_sum * c_sum).max(1e-18))
        } else {
            r_sum.max(1.0)
        }
    };
    let base_map: HashMap<ComponentId, f64> = parts.iter().map(|p| (p.id, p.nominal)).collect();
    let nom = nominal_eval(&base_map);
    let mc = run_monte_carlo(
        &parts,
        runs.clamp(20, 1000),
        42,
        Some(nom * 0.85),
        Some(nom * 1.15),
        nominal_eval,
    );
    let tornado = run_tornado_sensitivity(&parts, nominal_eval);
    Ok(MonteCarloBundle { mc, tornado })
}

#[tauri::command]
fn run_pvt_suite() -> Vec<PvtCornerResult> {
    run_pvt_corner_matrix(
        &["FF", "TT", "SS"],
        &[4.75, 5.00, 5.25],
        &[-40.0, 25.0, 85.0],
        Some(4.55),
        Some(5.45),
        |proc, v, t| {
            let p_shift = match proc {
                "FF" => 0.14,
                "SS" => -0.18,
                _ => 0.0,
            };
            v + p_shift - 0.0012 * (t - 25.0)
        },
    )
}

#[tauri::command]
fn compute_bh_loop(h_peak: f64, air_gap_mm: f64) -> BhLoopResult {
    let hc = (22.0 + air_gap_mm * 35.0).max(5.0);
    compute_bh_hysteresis_loop(
        h_peak.clamp(50.0, 800.0),
        0.42,
        0.16,
        hc,
        100e3,
        2.4e-6,
        160,
    )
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

/// Async multi-monitor synced pop-out window (`SRS §3.9` — prevents Windows WebView2 deadlock!).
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

fn main() {
    tauri::Builder::default()
        .manage(AppRuntimeState(Mutex::new(DesktopRuntime::default())))
        .invoke_handler(tauri::generate_handler![
            get_environment,
            list_demos,
            load_demo,
            load_project,
            run_simulation,
            warm_tune_component,
            get_trace_vertices_bin,
            sample_cursor_readout,
            step_e24_value,
            search_models,
            run_monte_carlo_suite,
            run_pvt_suite,
            compute_bh_loop,
            preview_kicad_diff,
            apply_kicad_diff,
            open_popout_window,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Probio desktop application");
}
