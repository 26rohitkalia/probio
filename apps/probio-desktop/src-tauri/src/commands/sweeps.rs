//! Async parallelized SPICE verification & instrument sweeps powered by `WarmWorkerPool`
//! (Monte Carlo + Tornado, 27-corner PVT, Automated FMEA, E24 Goal-Seek, AC Bode, FFT,
//! Curve Tracer, Foster RC Electro-Thermal, Magnetic B–H, and PDN Z(f)).

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use probio_core::dsp::{
    analyze_bode_stability, compute_fft, compute_yield_cpk, measure_waveform, BodeStability,
    FftResult, WindowKind,
};
use probio_core::signal::TraceValues;
use probio_core::value::{parse_engineering_value, parse_kicad_component_value, ESeries};
use probio_core::ComponentId;
use probio_kicad::schema::CURATED_MODELS;
use probio_kicad::ComponentClass;
use probio_sim::{
    build_spice_deck, extract_real_component_vi, harvest_toleranced_parts,
    run_bh_core_spice_with_config, run_device_curve_tracer_with_card, run_electro_thermal_spice,
    run_pdn_impedance_spice_range, sanitize_node_name, suggest_tran_step, AcSweepKind,
    AnalysisConfig, BhCoreConfig, BhLoopResult, DeckOptions, DeterministicRng, FaultMode,
    MonteCarloReport, MultiDeviceCurveResult, PdnSpiceResult, PvtCornerResult, ThermalPackageModel,
    ThermalTrajectory, TornadoBar, VirtualBenchElement, WorkerError,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::state::{
    downsample_uniform, emit_progress, extract_waveform_metric, format_spice_safe_eng,
    infer_default_stop_s, resolve_target_trace_name, AppRuntimeState,
};
use crate::worker_pool::{project_policy_for_path, spawn_fresh_worker_for, spawn_worker_pool_for};

#[derive(Debug, Serialize)]
pub struct MonteCarloBundle {
    pub mc: MonteCarloReport,
    pub tornado: Vec<TornadoBar>,
    pub target_trace: String,
    pub metric_label: String,
    pub spec_tol_pct: f64,
    pub spice_runs_executed: usize,
    pub elapsed_ms: f64,
    pub spaghetti_x: Vec<f64>,
    pub spaghetti_runs: Vec<Vec<f64>>,
    pub worker_pool_size: usize,
}

#[derive(Debug, Clone, Serialize)]
struct McTrialStreamEvent {
    trial_index: usize,
    completed: usize,
    total: usize,
    sample: f64,
}

#[derive(Debug, Serialize)]
pub struct BodeSweepPayload {
    pub trace_name: String,
    pub input_ref_name: Option<String>,
    pub freqs_hz: Vec<f64>,
    pub mag_db: Vec<f64>,
    pub phase_deg: Vec<f64>,
    pub stability: BodeStability,
    pub elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
pub struct FftSpicePayload {
    pub trace_name: String,
    pub window: String,
    pub fft: FftResult,
    pub elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
pub struct ElectroThermalSpicePayload {
    pub reference: String,
    pub package: String,
    pub t_ambient_c: f64,
    pub time_s: Vec<f64>,
    pub trajectory: ThermalTrajectory,
    pub elapsed_ms: f64,
}

#[derive(Debug, Serialize)]
pub struct BhSpicePayload {
    pub loop_data: BhLoopResult,
    pub derived_from_inductor: Option<String>,
    pub h_peak_used: f64,
    pub freq_hz_used: f64,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FmeaRow {
    pub component_id: u32,
    pub reference: String,
    pub fault: String,
    pub nominal_metric: f64,
    pub faulted_metric: f64,
    pub delta_pct: f64,
    pub severity: String,
    pub converged: bool,
}

#[derive(Debug, Serialize)]
pub struct FmeaBundle {
    pub target_trace: String,
    pub metric_label: String,
    pub rows: Vec<FmeaRow>,
    pub spice_runs_executed: usize,
    pub elapsed_ms: f64,
    pub worker_pool_size: usize,
}

#[derive(Debug, Serialize)]
pub struct GoalSeekPayload {
    pub reference: String,
    pub target_trace: String,
    pub metric_label: String,
    pub target_v: f64,
    pub best_value: f64,
    pub best_formatted: String,
    pub snapped_e24: f64,
    pub snapped_formatted: String,
    pub achieved_v: f64,
    pub error_v: f64,
    pub spice_runs_executed: usize,
    pub history: Vec<(f64, f64)>,
    pub elapsed_ms: f64,
}

struct CornerJob {
    proc_name: &'static str,
    v_scale: f64,
    temp_c: f64,
    deck: String,
}

struct FmeaJob {
    comp_id: u32,
    reference: String,
    label: &'static str,
    deck: String,
}

#[derive(Debug, Serialize)]
pub struct PvtSuiteBundle {
    pub target_trace: String,
    pub metric_label: String,
    pub spec_tol_pct: f64,
    pub corners: Vec<PvtCornerResult>,
    pub spice_runs_executed: usize,
    pub elapsed_ms: f64,
    pub worker_pool_size: usize,
}

#[derive(Debug, Serialize)]
pub struct CurveTracerDeviceOption {
    pub model_name: String,
    pub label: String,
    pub from_schematic: bool,
}

#[tauri::command]
pub fn list_curve_tracer_devices(
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<CurveTracerDeviceOption>, String> {
    let doc = {
        let rt = state
            .rt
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

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn run_bode_spice(
    app: AppHandle,
    output_net: Option<String>,
    input_net: Option<String>,
    ac_source_ref: Option<String>,
    f_start_hz: Option<f64>,
    f_stop_hz: Option<f64>,
    points_per_dec: Option<usize>,
    state: State<'_, AppRuntimeState>,
) -> Result<BodeSweepPayload, String> {
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel_arc = Arc::clone(&state.cancel_flag);
    let (doc, current_path) = {
        let rt = state
            .rt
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
        let (db, _, _, _) = worker
            .run_deck_with_mcus_cancellable(
                &gen.spice_deck,
                &[],
                "bode_ac",
                Some(cancel_arc.as_ref()),
            )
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

#[tauri::command]
pub async fn run_fft_spice(
    app: AppHandle,
    target_net: Option<String>,
    window: String,
    stop_s: Option<f64>,
    settling_frac: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<FftSpicePayload, String> {
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel_arc = Arc::clone(&state.cancel_flag);
    let (doc, current_path, active_stop) = {
        let rt = state
            .rt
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
        let (db, _, _, _) = worker
            .run_deck_with_mcus_cancellable(
                &gen.spice_deck,
                &[],
                "fft_tran",
                Some(cancel_arc.as_ref()),
            )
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

/// Parallelized REAL SPICE Monte Carlo & OAT Tornado Sensitivity across `WarmWorkerPool`
/// with live per-trial progress streaming!
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn run_monte_carlo_suite(
    app: AppHandle,
    runs: usize,
    target_net: Option<String>,
    metric: Option<String>,
    spec_tol_pct: Option<f64>,
    stop_s: Option<f64>,
    seed: Option<u64>,
    state: State<'_, AppRuntimeState>,
) -> Result<MonteCarloBundle, String> {
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel_arc = Arc::clone(&state.cancel_flag);
    let (doc, current_path, active_stop) = {
        let rt = state
            .rt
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
        let n_runs = runs.clamp(10, 200);
        let metric_kind = metric.unwrap_or_else(|| "rms".to_string());
        let tol_pct = spec_tol_pct.unwrap_or(10.0).clamp(0.5, 50.0);
        let stop = stop_s.unwrap_or(active_stop).max(1e-7);
        let total_steps = n_runs + parts.len() * 2;
        emit_progress(
            &app,
            "Monte Carlo SPICE",
            0,
            total_steps,
            "Spawning parallel WarmWorkerPool…",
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
        let pool = spawn_worker_pool_for(current_path.as_deref(), total_steps)?;
        let pool_size = pool.size();

        // Nominal baseline run
        let base_opts = DeckOptions {
            sanitize_policy: policy.clone(),
            ..DeckOptions::default()
        };
        let base_gen = build_spice_deck(&doc, &analysis, &base_opts).map_err(|e| e.to_string())?;
        let base_res = pool
            .execute_batch(
                &[base_gen.spice_deck],
                cancel_arc.as_ref(),
                |w, _, deck, c| w.run_deck_with_mcus_cancellable(deck, &[], "mc_base", Some(c)),
                |_, _, _| {},
            )
            .map_err(|e| e.to_string())?;
        let base_plot = &base_res[0].0.plots[0];
        let target_trace = resolve_target_trace_name(base_plot, target_net.as_deref());
        let base_ys = base_plot
            .find_trace(&target_trace)
            .map_or_else(Vec::new, |t| t.values.magnitude());
        let base_metric =
            extract_waveform_metric(&base_plot.x, &base_ys, &metric_kind).unwrap_or(1.0);

        // Pre-build deterministic trial decks so parallel execution is 100% reproducible!
        let mut rng = DeterministicRng::new(seed.unwrap_or(42));
        let mut trial_decks = Vec::with_capacity(n_runs);
        for _ in 0..n_runs {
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
            trial_decks.push(gen.spice_deck);
        }

        // Parallel MC trials across WarmWorkerPool with live streaming progress events!
        let trial_outputs = pool
            .execute_batch(
                &trial_decks,
                cancel_arc.as_ref(),
                |w, idx, deck, c| {
                    let (db, _, _, _) =
                        w.run_deck_with_mcus_cancellable(deck, &[], &format!("mc_{idx}"), Some(c))?;
                    let plot = &db.plots[0];
                    let Some(tr) = plot.find_trace(&target_trace) else {
                        return Ok((None, None));
                    };
                    let ys = tr.values.magnitude();
                    let sample = extract_waveform_metric(&plot.x, &ys, &metric_kind).ok();
                    let wave = if idx < 24 && plot.x.len() >= 16 {
                        Some(downsample_uniform(&plot.x, &ys, 120))
                    } else {
                        None
                    };
                    Ok((sample, wave))
                },
                |idx, done_n, (sample_opt, _)| {
                    if let Some(s) = *sample_opt {
                        let _ = app.emit(
                            "mc-trial-progress",
                            McTrialStreamEvent {
                                trial_index: idx,
                                completed: done_n,
                                total: n_runs,
                                sample: s,
                            },
                        );
                    }
                    if done_n % 2 == 0 || done_n == n_runs {
                        emit_progress(
                            &app,
                            "Monte Carlo SPICE",
                            done_n,
                            total_steps,
                            &format!(
                                "Parallel ({pool_size} workers) trial {done_n}/{n_runs} · V({target_trace}) {}",
                                metric_kind.to_ascii_uppercase()
                            ),
                            false,
                        );
                    }
                },
            )
            .map_err(|e| format!("SPICE Monte Carlo failed: {e}"))?;

        let mut samples = Vec::with_capacity(n_runs);
        let mut spaghetti_x: Vec<f64> = Vec::new();
        let mut spaghetti_runs: Vec<Vec<f64>> = Vec::new();
        for (sample_opt, wave_opt) in trial_outputs {
            if let Some(s) = sample_opt {
                samples.push(s);
            }
            if let Some((dx, dy)) = wave_opt {
                if spaghetti_x.is_empty() {
                    spaghetti_x = dx;
                }
                spaghetti_runs.push(dy);
            }
        }

        // Parallel OAT Tornado sensitivity runs (2 * parts.len()) across WarmWorkerPool!
        let mut tornado_jobs: Vec<(String, String)> = Vec::with_capacity(parts.len() * 2);
        for p in &parts {
            for val in [
                p.nominal * (1.0 - p.tolerance_frac),
                p.nominal * (1.0 + p.tolerance_frac),
            ] {
                let mut opts = DeckOptions {
                    sanitize_policy: policy.clone(),
                    ..DeckOptions::default()
                };
                opts.value_overrides.insert(p.id, format!("{val:e}"));
                let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
                tornado_jobs.push((p.reference.clone(), gen.spice_deck));
            }
        }

        let tornado_vals = pool
            .execute_batch(
                &tornado_jobs,
                cancel_arc.as_ref(),
                |w, _, (ref_name, deck), c| {
                    let (db, _, _, _) =
                        w.run_deck_with_mcus_cancellable(deck, &[], ref_name, Some(c))?;
                    let pl = &db.plots[0];
                    let ys = pl
                        .find_trace(&target_trace)
                        .map_or_else(Vec::new, |t| t.values.magnitude());
                    extract_waveform_metric(&pl.x, &ys, &metric_kind).map_err(|e| {
                        WorkerError::Engine {
                            message: e,
                            console_log: String::new(),
                        }
                    })
                },
                |_, done_n, _| {
                    emit_progress(
                        &app,
                        "Monte Carlo SPICE",
                        n_runs + done_n,
                        total_steps,
                        &format!("Parallel Tornado sensitivity ({done_n}/{})", parts.len() * 2),
                        false,
                    );
                },
            )
            .map_err(|e| e.to_string())?;

        let mut tornado = Vec::with_capacity(parts.len());
        for (i, p) in parts.iter().enumerate() {
            let m_lo = tornado_vals.get(i * 2).copied().unwrap_or(base_metric);
            let m_hi = tornado_vals.get(i * 2 + 1).copied().unwrap_or(base_metric);
            tornado.push(TornadoBar {
                reference: p.reference.clone(),
                metric_at_low: m_lo,
                metric_at_high: m_hi,
                span: (m_hi - m_lo).abs(),
            });
        }
        tornado.sort_by(|a, b| b.span.total_cmp(&a.span));

        let executed = 1 + n_runs + parts.len() * 2;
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
            &format!(
                "Completed {executed} parallel libngspice runs ({pool_size} workers) in {elapsed_ms:.0} ms"
            ),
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
            worker_pool_size: pool_size,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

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

/// Parallelized REAL SPICE 27-Corner PVT Matrix across `WarmWorkerPool` with live corner streaming!
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn run_pvt_suite(
    app: AppHandle,
    target_net: Option<String>,
    metric: Option<String>,
    stop_s: Option<f64>,
    spec_tol_pct: Option<f64>,
    supply_tol_pct: Option<f64>,
    temps_c: Option<Vec<f64>>,
    state: State<'_, AppRuntimeState>,
) -> Result<PvtSuiteBundle, String> {
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel_arc = Arc::clone(&state.cancel_flag);
    let (doc, current_path, active_stop) = {
        let rt = state
            .rt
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
        let pool = spawn_worker_pool_for(current_path.as_deref(), total)?;
        let pool_size = pool.size();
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
        let base_res = pool
            .execute_batch(
                &[base_gen.spice_deck],
                cancel_arc.as_ref(),
                |w, _, deck, c| w.run_deck_with_mcus_cancellable(deck, &[], "pvt_nom", Some(c)),
                |_, _, _| {},
            )
            .map_err(|e| e.to_string())?;
        let base_plot = &base_res[0].0.plots[0];
        let target_trace = resolve_target_trace_name(base_plot, target_net.as_deref());
        let base_ys = base_plot
            .find_trace(&target_trace)
            .map_or_else(Vec::new, |t| t.values.magnitude());
        let nom_val = extract_waveform_metric(&base_plot.x, &base_ys, &metric_kind).unwrap_or(1.0);
        let band = nom_val.abs().max(1e-3) * (tol_pct / 100.0);
        let lo_spec = nom_val - band;
        let hi_spec = nom_val + band;

        let mut jobs = Vec::with_capacity(total);
        for (proc_name, p_scale) in processes {
            for &v_scale in &supplies {
                for &temp_c in &temps {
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
                    let deck = apply_silicon_process_corner_to_deck(&gen.spice_deck, proc_name);
                    jobs.push(CornerJob {
                        proc_name,
                        v_scale,
                        temp_c,
                        deck,
                    });
                }
            }
        }

        let mut corners = pool
            .execute_batch(
                &jobs,
                cancel_arc.as_ref(),
                |w, _, job, c| {
                    let (db, _, _, _) = w.run_deck_with_mcus_cancellable(
                        &job.deck,
                        &[],
                        &format!("pvt_{}_{}", job.proc_name, job.temp_c),
                        Some(c),
                    )?;
                    let pl = &db.plots[0];
                    let ys = pl
                        .find_trace(&target_trace)
                        .map_or_else(Vec::new, |t| t.values.magnitude());
                    let metric_val =
                        extract_waveform_metric(&pl.x, &ys, &metric_kind).unwrap_or(0.0);
                    let pass = metric_val >= lo_spec && metric_val <= hi_spec;
                    Ok(PvtCornerResult {
                        process: job.proc_name.to_string(),
                        supply_v: job.v_scale * 100.0,
                        temp_c: job.temp_c,
                        metric: metric_val,
                        pass,
                        is_worst: false,
                    })
                },
                |_, done_n, corner| {
                    let _ = app.emit("pvt-corner-progress", corner);
                    emit_progress(
                        &app,
                        "PVT Corner SPICE",
                        done_n,
                        total,
                        &format!(
                            "Parallel ({pool_size} workers) corner {done_n}/{total}: {} · {:.0}% Vdd · {:.0}°C",
                            corner.process, corner.supply_v, corner.temp_c
                        ),
                        false,
                    );
                },
            )
            .map_err(|e| format!("PVT sweep failed: {e}"))?;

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
            &format!("{total} parallel libngspice corners ({pool_size} workers) finished in {elapsed_ms:.0} ms"),
            true,
        );
        Ok(PvtSuiteBundle {
            target_trace: target_trace.clone(),
            metric_label: format!("V({target_trace}) {}", metric_kind.to_ascii_uppercase()),
            spec_tol_pct: tol_pct,
            corners,
            spice_runs_executed: total + 1,
            elapsed_ms,
            worker_pool_size: pool_size,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn run_curve_tracer_spice(
    app: AppHandle,
    model_name: String,
    v_max: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<MultiDeviceCurveResult, String> {
    state.cancel_flag.store(false, Ordering::SeqCst);
    let custom_card = {
        let rt = state
            .rt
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

#[tauri::command]
pub async fn run_electro_thermal_cmd(
    app: AppHandle,
    reference: String,
    package: String,
    t_ambient_c: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<ElectroThermalSpicePayload, String> {
    state.cancel_flag.store(false, Ordering::SeqCst);
    let (time_s, power_w, resolved_pkg_label) = {
        let rt = state
            .rt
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

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn compute_bh_loop(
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
    state.cancel_flag.store(false, Ordering::SeqCst);
    let (derived_h, derived_freq, derived_ref) = {
        let rt = state
            .rt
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

#[tauri::command]
pub async fn run_pdn_cmd(
    app: AppHandle,
    rail_net: String,
    z_target_ohm: f64,
    f_start_hz: Option<f64>,
    f_stop_hz: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<PdnSpiceResult, String> {
    state.cancel_flag.store(false, Ordering::SeqCst);
    let (doc, current_path) = {
        let rt = state
            .rt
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

/// Parallelized REAL SPICE Automated FMEA (`OPEN` & `SHORT`) across `WarmWorkerPool`!
#[tauri::command]
pub async fn run_fmea_spice(
    app: AppHandle,
    target_net: Option<String>,
    metric: Option<String>,
    stop_s: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<FmeaBundle, String> {
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel_arc = Arc::clone(&state.cancel_flag);
    let (doc, current_path, active_stop) = {
        let rt = state
            .rt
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
        let pool = spawn_worker_pool_for(current_path.as_deref(), total)?;
        let pool_size = pool.size();

        let base_opts = DeckOptions {
            sanitize_policy: policy.clone(),
            ..DeckOptions::default()
        };
        let base_gen = build_spice_deck(&doc, &analysis, &base_opts).map_err(|e| e.to_string())?;
        let base_res = pool
            .execute_batch(
                &[base_gen.spice_deck],
                cancel_arc.as_ref(),
                |w, _, deck, c| w.run_deck_with_mcus_cancellable(deck, &[], "fmea_nom", Some(c)),
                |_, _, _| {},
            )
            .map_err(|e| e.to_string())?;
        let base_plot = &base_res[0].0.plots[0];
        let target_trace = resolve_target_trace_name(base_plot, target_net.as_deref());
        let nom_ys = base_plot
            .find_trace(&target_trace)
            .map_or_else(Vec::new, |t| t.values.magnitude());
        let nom_meas = measure_waveform(&base_plot.x, &nom_ys).ok();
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

        let mut jobs = Vec::with_capacity(total);
        for comp in &targets {
            for (mode, label) in [(FaultMode::Open, "OPEN"), (FaultMode::Short, "SHORT")] {
                let mut opts = DeckOptions {
                    sanitize_policy: policy.clone(),
                    ..DeckOptions::default()
                };
                opts.virtual_bench.push(VirtualBenchElement::Fault {
                    component: comp.id,
                    mode,
                });
                let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
                jobs.push(FmeaJob {
                    comp_id: comp.id.0,
                    reference: comp.reference.clone(),
                    label,
                    deck: gen.spice_deck,
                });
            }
        }

        let mut rows = pool
            .execute_batch(
                &jobs,
                cancel_arc.as_ref(),
                |w, _, job, c| {
                    let (faulted, converged) = match w.run_deck_with_mcus_cancellable(
                        &job.deck,
                        &[],
                        &format!("{}_{}", job.reference, job.label),
                        Some(c),
                    ) {
                        Ok((db, _, _, _)) => {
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
                        Err(WorkerError::Cancelled) => return Err(WorkerError::Cancelled),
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
                    Ok(FmeaRow {
                        component_id: job.comp_id,
                        reference: job.reference.clone(),
                        fault: job.label.to_string(),
                        nominal_metric: nom_val,
                        faulted_metric: faulted,
                        delta_pct,
                        severity: severity.to_string(),
                        converged,
                    })
                },
                |_, done_n, row| {
                    let _ = app.emit("fmea-row-progress", row);
                    emit_progress(
                        &app,
                        "FMEA Fault SPICE",
                        done_n,
                        total,
                        &format!(
                            "Parallel ({pool_size} workers) fault {done_n}/{total}: {} = {}",
                            row.reference, row.fault
                        ),
                        false,
                    );
                },
            )
            .map_err(|e| e.to_string())?;

        rows.sort_by(|a, b| b.delta_pct.total_cmp(&a.delta_pct));
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        emit_progress(
            &app,
            "FMEA Fault SPICE",
            total,
            total,
            &format!("FMEA complete ({total} parallel libngspice runs in {elapsed_ms:.0} ms)"),
            true,
        );
        Ok(FmeaBundle {
            target_trace: target_trace.clone(),
            metric_label: format!("V({target_trace}) {}", metric_kind.to_ascii_uppercase()),
            rows,
            spice_runs_executed: total + 1,
            elapsed_ms,
            worker_pool_size: pool_size,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Parallelized REAL SPICE E24 Goal-Seek Optimizer across `WarmWorkerPool`!
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn run_goal_seek_spice(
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
    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel_arc = Arc::clone(&state.cancel_flag);
    let (doc, current_path, active_stop) = {
        let rt = state
            .rt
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
        let pool = spawn_worker_pool_for(current_path.as_deref(), 4)?;
        let base_opts = DeckOptions {
            sanitize_policy: policy.clone(),
            ..DeckOptions::default()
        };
        let base_gen = build_spice_deck(&doc, &analysis, &base_opts).map_err(|e| e.to_string())?;
        let base_res = pool
            .execute_batch(
                &[base_gen.spice_deck],
                cancel_arc.as_ref(),
                |w, _, deck, c| w.run_deck_with_mcus_cancellable(deck, &[], "opt_base", Some(c)),
                |_, _, _| {},
            )
            .map_err(|e| e.to_string())?;
        let base_plot = &base_res[0].0.plots[0];
        let target_trace = resolve_target_trace_name(base_plot, target_net.as_deref());
        let base_ys = base_plot
            .find_trace(&target_trace)
            .map_or_else(Vec::new, |t| t.values.magnitude());
        let mut cur = nom;
        let mut cur_v = extract_waveform_metric(&base_plot.x, &base_ys, &metric_kind)?;
        let mut cur_err = (cur_v - target_v).abs();
        let mut runs_exec = 1_usize;

        let lo = nom * min_mult.unwrap_or(0.1).clamp(0.001, 0.99);
        let hi = nom * max_mult.unwrap_or(10.0).clamp(1.01, 1000.0);
        let mut step_frac = 0.55_f64;
        let mut history = vec![(cur, cur_v)];
        let max_iters = 10_usize;

        for iter in 0..max_iters {
            if cancel_arc.load(Ordering::Relaxed) {
                return Err("Goal-Seek cancelled by user".to_string());
            }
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
            // Evaluate 4 symmetric bracket points simultaneously across the WarmWorkerPool!
            let offsets = [-step_frac, -step_frac * 0.45, step_frac * 0.45, step_frac];
            let mut cands: Vec<(f64, String)> = Vec::with_capacity(4);
            for off in offsets {
                let cand = (cur * (1.0 + off)).clamp(lo, hi);
                let mut opts = DeckOptions {
                    sanitize_policy: policy.clone(),
                    ..DeckOptions::default()
                };
                opts.value_overrides.insert(comp.id, format!("{cand:e}"));
                if let Ok(gen) = build_spice_deck(&doc, &analysis, &opts) {
                    cands.push((cand, gen.spice_deck));
                }
            }
            let evals = pool
                .execute_batch(
                    &cands,
                    cancel_arc.as_ref(),
                    |w, _, (cand, deck), c| match w.run_deck_with_mcus_cancellable(
                        deck,
                        &[],
                        "opt_step",
                        Some(c),
                    ) {
                        Ok((db, _, _, _)) => {
                            let pl = &db.plots[0];
                            let ys = pl
                                .find_trace(&target_trace)
                                .map_or_else(Vec::new, |t| t.values.magnitude());
                            let v = extract_waveform_metric(&pl.x, &ys, &metric_kind).ok();
                            Ok((*cand, v))
                        }
                        Err(WorkerError::Cancelled) => Err(WorkerError::Cancelled),
                        Err(_) => Ok((*cand, None)),
                    },
                    |_, _, _| {},
                )
                .map_err(|e| e.to_string())?;
            runs_exec += evals.len();

            let mut improved = false;
            for (cand, v_opt) in evals {
                if let Some(v) = v_opt {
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
                step_frac *= 0.45;
                if step_frac < 0.008 {
                    break;
                }
            }
        }

        let snapped = ESeries::E24.snap(cur);
        let mut snap_opts = DeckOptions {
            sanitize_policy: policy,
            ..DeckOptions::default()
        };
        snap_opts
            .value_overrides
            .insert(comp.id, format!("{snapped:e}"));
        let snapped_v = if let Ok(gen) = build_spice_deck(&doc, &analysis, &snap_opts) {
            runs_exec += 1;
            pool.execute_batch(
                &[gen.spice_deck],
                cancel_arc.as_ref(),
                |w, _, deck, c| w.run_deck_with_mcus_cancellable(deck, &[], "opt_snap", Some(c)),
                |_, _, _| {},
            )
            .ok()
            .and_then(|res| {
                let pl = &res[0].0.plots[0];
                let ys = pl
                    .find_trace(&target_trace)
                    .map_or_else(Vec::new, |t| t.values.magnitude());
                extract_waveform_metric(&pl.x, &ys, &metric_kind).ok()
            })
            .unwrap_or(cur_v)
        } else {
            cur_v
        };

        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        emit_progress(
            &app,
            "E24 Goal-Seek SPICE",
            max_iters,
            max_iters,
            &format!("Converged ({runs_exec} parallel libngspice runs in {elapsed_ms:.0} ms)"),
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
