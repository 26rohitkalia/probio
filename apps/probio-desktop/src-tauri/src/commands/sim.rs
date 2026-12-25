//! Async non-blocking SPICE simulation commands, lock-free cancellation, latest-wins live-tune
//! queue (including coalesced fast re-sim for MCU circuits), and zero-copy binary waveform IPC.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use probio_app_core::select_decimated_vertices_f32;
use probio_core::calculators::{
    calc_buck_converter, calc_opamp_gain, calc_pcb_trace, calc_rc_filter, calc_voltage_divider,
};
use probio_core::dsp::{
    decode_i2c_analog, decode_pwm_analog, decode_spi_analog, decode_uart_analog, ProtocolPacket,
};
use probio_core::signal::TraceValues;
use probio_core::value::{
    format_engineering, parse_engineering_value, parse_kicad_component_value, part_value_text,
    ESeries,
};
use probio_core::{ComponentId, Unit};
use probio_kicad::{ComponentClass, SchematicDocument};
use probio_sim::{
    build_spice_deck, explain_net, name_traces, pinpoint_convergence_root_cause,
    sanitize_node_name, suggest_tran_step, AcSweepKind, AnalysisConfig, CheckInput,
    ConvergenceDiagnosis, DeckError, DeckOptions, FaultMode, VirtualBenchElement, Why,
};
use serde::{Deserialize, Serialize};
use tauri::{ipc::Response, AppHandle, State};

use crate::state::{
    board_facts, build_time_frame, by_component, emit_progress, infer_default_stop_s,
    is_internal_trace_name, summarize_plot, summarize_traces, wiring, AppRuntimeState,
    CursorReadoutPayload, DesktopRuntime, PendingTune, RunSetup, SimRunArgs,
    SimulationSummaryPayload, TimeFramePayload, VirtualStimulusEntry, STOPPED,
};
use crate::worker_pool::{ensure_primary_worker, project_policy_for_path};

#[derive(Debug, Clone, Deserialize)]
pub struct LiveChunkArgs {
    pub dt_s: f64,
    pub t_start_s: f64,
    pub window_s: f64,
    #[serde(default)]
    pub value_overrides: HashMap<u32, String>,
    #[serde(default)]
    pub faults: HashMap<u32, String>,
    #[serde(default)]
    pub scope_probe_nets: Vec<String>,
    pub gshunt: Option<f64>,
    pub uic: Option<bool>,
    /// Include the full report. The window asks for one about once a second.
    #[serde(default)]
    pub report: bool,
}

/// What comes with the new samples of a Live update, in the header of their binary frame.
#[derive(Debug, Serialize)]
pub struct LiveChunkPayload {
    pub summary: SimulationSummaryPayload,
    pub latest_frame: TimeFramePayload,
    pub t_end_s: f64,
}

#[derive(Debug, Serialize)]
pub struct RawPlotTracesPayload {
    pub x: Vec<f64>,
    pub is_complex: bool,
    pub traces: HashMap<String, Vec<f64>>,
}

#[derive(Debug, Serialize)]
struct BinaryPlotHeader<'a> {
    is_complex: bool,
    x_len: usize,
    traces: Vec<BinaryTraceDescriptor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    live: Option<&'a LiveChunkPayload>,
}

#[derive(Debug, Serialize)]
struct BinaryTraceDescriptor {
    name: String,
    offset_f64: usize,
    len: usize,
}

/// Async non-blocking primary SPICE simulation (`TRAN` / `AC` / `OP`) without holding
/// `DesktopRuntime` mutex across `libngspice` execution.
/// Values the user is trying out, by part.
fn edited_values(by_number: &HashMap<u32, String>) -> HashMap<ComponentId, String> {
    by_number
        .iter()
        .map(|(&id, value)| (ComponentId(id), value.clone()))
        .collect()
}

#[tauri::command]
pub async fn run_simulation(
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
    state.cancel_flag.store(false, Ordering::SeqCst);

    let wires = {
        let (app, rt) = (app.clone(), Arc::clone(&state.rt));
        let cancel = Arc::clone(&state.cancel_flag);
        tauri::async_runtime::spawn_blocking(move || wiring(&app, &rt, &cancel))
            .await
            .map_err(|e| e.to_string())??
    };

    // 1. Snapshot inputs quickly under the state lock, then release immediately!
    let (doc, current_path, gen, stop_val) = {
        let mut rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let doc = rt
            .doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?;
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
        rt.last_analysis.clone_from(&args.analysis);
        rt.last_f_start_hz = args.f_start_hz;
        rt.last_f_stop_hz = args.f_stop_hz;
        rt.last_value_overrides.clone_from(&args.value_overrides);
        rt.last_faults.clone_from(&args.faults);
        rt.last_scope_probe_nets.clone_from(&args.scope_probe_nets);
        rt.last_gshunt = args.gshunt;
        rt.last_uic = args.uic.unwrap_or(false);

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
            ac_source_ref: args.ac_source_ref.clone(),
            extra_models: rt.extra_models.clone(),
            sanitize_policy: policy,
            initial_node_voltages: args.initial_node_voltages.clone(),
            initial_inductor_currents: args.initial_inductor_currents.clone(),
            wiring: wires,
            ..DeckOptions::default()
        };
        for (&id, val) in &args.value_overrides {
            opts.value_overrides.insert(ComponentId(id), val.clone());
        }
        for (&id, hex) in &rt.mcu_firmware_overrides {
            opts.mcu_firmware_overrides
                .insert(ComponentId(id), hex.clone());
        }
        for (&id, rx) in &rt.mcu_uart_rx {
            opts.mcu_uart_rx.insert(ComponentId(id), rx.clone());
        }
        for (&id, watch) in &rt.mcu_watch {
            opts.mcu_watch.insert(ComponentId(id), watch.clone());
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
        opts.senses = by_component(&rt.senses);
        for (&id, mode_s) in &args.faults {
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
        for net in &args.scope_probe_nets {
            opts.virtual_bench
                .push(VirtualBenchElement::ScopeProbeLoad {
                    net_name: net.clone(),
                });
        }
        opts.virtual_bench.extend(rt.added_elements());

        let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
        (doc, rt.current_path.clone(), gen, stop)
    };

    let rt_arc = Arc::clone(&state.rt);
    let worker_arc = Arc::clone(&state.primary_worker);
    let cancel_arc = Arc::clone(&state.cancel_flag);

    // 2. Run libngspice off the UI/async thread without holding `rt_arc`!
    tauri::async_runtime::spawn_blocking(move || {
        emit_progress(
            &app,
            "Simulation",
            1,
            2,
            if gen.chips.is_empty() {
                "Solving in isolated libngspice…"
            } else {
                "Co-simulating MCU + libngspice…"
            },
            false,
        );

        let (db, log, elapsed_ms, chips) = {
            let mut w_slot = worker_arc
                .lock()
                .map_err(|_| "worker lock poisoned".to_string())?;
            let worker = ensure_primary_worker(&mut w_slot, current_path.as_deref())?;
            worker
                .run_deck_with_chips_cancellable(
                    &gen.spice_deck,
                    &gen.chips,
                    "desktop_run",
                    Some(cancel_arc.as_ref()),
                )
                .map_err(|e| {
                    let stopped = cancel_arc.load(Ordering::SeqCst);
                    crate::jobs::end(&app, "Simulation", (!stopped).then_some("failed"));
                    let diag: ConvergenceDiagnosis =
                        pinpoint_convergence_root_cause(&doc, &e.to_string());
                    format!("{e} | Rescue: {}", diag.rescue_hint)
                })?
        };

        let mut plot = db
            .plots
            .into_iter()
            .next()
            .ok_or_else(|| "worker returned empty plot database".to_string())?;
        name_traces(&doc, &mut plot);
        let mut summary = summarize_plot(
            &doc,
            &plot,
            &gen.ammeter_branches,
            elapsed_ms,
            gen.spice_deck.clone(),
            log.clone(),
            chips,
            &RunSetup {
                model_notes: &gen.model_notes,
                rails: &gen.rails,
                has_signal: gen.has_signal,
                edits: &edited_values(&args.value_overrides),
                mcu_specs: &gen.chips.mcus,
                facts: &board_facts(&rt_arc),
            },
        );

        {
            let mut rt = rt_arc
                .lock()
                .map_err(|_| "state lock poisoned".to_string())?;
            ensure_same_project(&rt, &doc)?;
            rt.last_stop_s = stop_val;
            rt.param_bindings = gen.param_bindings;
            rt.ammeter_branches = gen.ammeter_branches;
            rt.last_deck = gen.spice_deck;
            rt.keep_flows(&mut summary);
            rt.last_plot = Some(plot);
            rt.last_log = log;
            rt.ran_chips = !gen.chips.is_empty();
            rt.last_model_notes = gen.model_notes;
            rt.last_rails = gen.rails;
            rt.last_has_signal = gen.has_signal;
            summary.limits = rt
                .last_plot
                .as_ref()
                .map_or_else(Vec::new, |p| rt.evaluate_limits(p, &rt.ammeter_branches));
        }

        emit_progress(
            &app,
            "Simulation",
            2,
            2,
            &format!("Done ({elapsed_ms:.1} ms)"),
            true,
        );
        Ok(summary)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A result may only be stored for the schematic it was computed from: the user can open another
/// project, or sync an edit, while the solver is still running.
fn ensure_same_project(rt: &DesktopRuntime, solved: &SchematicDocument) -> Result<(), String> {
    if rt.doc.as_ref().is_some_and(|d| d.same_files_as(solved)) {
        Ok(())
    } else {
        Err("simulation superseded: the schematic changed while it was running".to_string())
    }
}

/// Why a net is at the voltage it had in the last run.
#[tauri::command]
pub fn explain_voltage(net: String, state: State<'_, AppRuntimeState>) -> Result<Why, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    explain_net(
        &CheckInput {
            doc: rt.doc.as_ref().ok_or("no schematic loaded")?,
            edits: &edited_values(&rt.last_value_overrides),
            plot: rt.last_plot.as_ref(),
            ammeter_branches: &rt.ammeter_branches,
            model_notes: &rt.last_model_notes,
            rails: &rt.last_rails,
            stress: &[],
            mcu_specs: &[],
            chips: &probio_mcu::ChipStates::default(),
            loads: &rt.loads,
            copper: None,
        },
        &net,
    )
}

/// Check a typed value with the same rules the netlister uses, before it becomes an edit.
#[tauri::command]
pub fn check_component_value(
    component_id: u32,
    new_value: String,
    state: State<'_, AppRuntimeState>,
) -> Result<(), String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt.doc.as_ref().ok_or("no schematic loaded")?;
    let id = ComponentId(component_id);
    if !doc.components.iter().any(|c| c.id == id) {
        return Err("part not found".to_string());
    }
    let mut opts = DeckOptions::default();
    opts.value_overrides.insert(id, new_value);
    // Without the other parts: a problem with one of them is not this value's fault, and must not hide it.
    let mut alone = doc.clone();
    alone.components.retain(|c| c.id == id);
    match build_spice_deck(&alone, &AnalysisConfig::OperatingPoint, &opts) {
        Err(DeckError::InvalidComponentValue { reason, .. }) => Err(reason),
        Err(DeckError::Sanitize(e)) => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// Immediately interrupt any active simulation, sweep, or Live Bench run via lock-free atomic
/// cancel token + non-blocking worker kill (`⌘.` / `■ Stop`).
#[tauri::command]
pub fn stop_simulation(app: AppHandle, state: State<'_, AppRuntimeState>) -> String {
    state.cancel_flag.store(true, Ordering::SeqCst);
    // Kill idle worker immediately if not locked; active workers observe cancel_flag within <=25ms.
    if let Ok(mut w_slot) = state.primary_worker.try_lock() {
        if let Some(ref mut w) = *w_slot {
            w.kill_and_reset();
        }
    }
    emit_progress(&app, "Simulation", 1, 1, STOPPED, true);
    "Simulation stopped".to_string()
}

/// Async **latest-wins debounced live-tune** command (`warm_tune_component`):
/// - Dragging a pot/resistor at 60 Hz coalesces stale intermediate requests so SPICE never piles up.
/// - Uses fast `alterparam + reset + run` on pure analog/digital decks.
/// - Performs a coalesced fast synced re-simulation on MCU circuits instead of hard-failing!
#[tauri::command]
pub async fn warm_tune_component(
    reference: String,
    new_value: String,
    state: State<'_, AppRuntimeState>,
) -> Result<Option<SimulationSummaryPayload>, String> {
    let my_seq = state.tune_seq.fetch_add(1, Ordering::AcqRel) + 1;
    if let Ok(mut slot) = state.latest_tune.lock() {
        *slot = Some(PendingTune {
            seq: my_seq,
            reference: reference.clone(),
            new_value: new_value.clone(),
        });
    }
    state.cancel_flag.store(false, Ordering::SeqCst);

    let rt_arc = Arc::clone(&state.rt);
    let worker_arc = Arc::clone(&state.primary_worker);
    let cancel_arc = Arc::clone(&state.cancel_flag);
    let tune_seq_arc = Arc::clone(&state.tune_seq);
    let latest_tune_arc = Arc::clone(&state.latest_tune);
    let gate_arc = Arc::clone(&state.tune_worker_gate);

    tauri::async_runtime::spawn_blocking(move || {
        // Short 12 ms coalesce window so rapid 60 Hz mouse/wheel events collapse cleanly.
        std::thread::sleep(std::time::Duration::from_millis(12));
        if tune_seq_arc.load(Ordering::Acquire) != my_seq {
            return Ok(None);
        }

        let _gate = gate_arc
            .lock()
            .map_err(|_| "tune gate poisoned".to_string())?;

        // Pull the very latest queued tune (dropping any superseded values).
        let pending = {
            let mut slot = latest_tune_arc
                .lock()
                .map_err(|_| "latest_tune lock poisoned".to_string())?;
            match slot.take() {
                Some(p) if p.seq == tune_seq_arc.load(Ordering::Acquire) => p,
                Some(p) => p,
                None => return Ok(None),
            }
        };

        let (
            doc,
            current_path,
            has_chips,
            param_binding,
            deck_copy,
            ammeters,
            stop_s,
            analysis_kind,
            f_start_hz,
            f_stop_hz,
            mut value_overrides,
            faults,
            scope_probe_nets,
            gshunt,
            uic,
            extra_models,
            mcu_fw,
            mcu_rx,
            mcu_watch,
            mcu_syms,
            pot_wipers,
            switch_states,
            senses,
            added_elements,
            wires,
        ) = {
            let rt = rt_arc
                .lock()
                .map_err(|_| "state lock poisoned".to_string())?;
            let doc = rt
                .doc
                .clone()
                .ok_or_else(|| "no schematic loaded".to_string())?;
            let has_chips = rt.ran_chips
                || doc
                    .components
                    .iter()
                    .any(|c| ComponentClass::classify(c) == ComponentClass::Mcu);
            // A chip drawn in several units has one parameter for each: those need a new deck.
            let several_units = doc
                .components
                .iter()
                .find(|c| c.reference.eq_ignore_ascii_case(&pending.reference))
                .is_some_and(|c| doc.units_of(c.id).len() > 1);
            let p_name = rt
                .param_bindings
                .get(&pending.reference)
                .filter(|_| !several_units)
                .cloned();
            (
                doc,
                rt.current_path.clone(),
                has_chips,
                p_name,
                rt.last_deck.clone(),
                rt.ammeter_branches.clone(),
                if rt.last_stop_s > 0.0 {
                    rt.last_stop_s
                } else {
                    rt.default_stop_s.max(1e-6)
                },
                if rt.last_analysis.is_empty() {
                    "tran".to_string()
                } else {
                    rt.last_analysis.clone()
                },
                rt.last_f_start_hz,
                rt.last_f_stop_hz,
                rt.last_value_overrides.clone(),
                rt.last_faults.clone(),
                rt.last_scope_probe_nets.clone(),
                rt.last_gshunt,
                rt.last_uic,
                rt.extra_models.clone(),
                rt.mcu_firmware_overrides.clone(),
                rt.mcu_uart_rx.clone(),
                rt.mcu_watch.clone(),
                rt.mcu_symbols.clone(),
                rt.pot_wipers.clone(),
                rt.switch_states.clone(),
                by_component(&rt.senses),
                rt.added_elements(),
                rt.wires.ready(&rt)?,
            )
        };

        if let Some(comp) = doc
            .components
            .iter()
            .find(|c| c.reference.eq_ignore_ascii_case(&pending.reference))
        {
            for id in doc.units_of(comp.id) {
                if pending.new_value == comp.value {
                    value_overrides.remove(&id.0);
                } else {
                    value_overrides.insert(id.0, pending.new_value.clone());
                }
            }
        }

        // Fast `alterparam` warm path for pure SPICE circuits when `.param` binding exists.
        if !has_chips {
            if let Some(p_name) = param_binding {
                let is_res = doc
                    .components
                    .iter()
                    .find(|c| c.reference.eq_ignore_ascii_case(&pending.reference))
                    .is_some_and(|c| ComponentClass::classify(c) == ComponentClass::Resistor);
                let parsed =
                    parse_kicad_component_value(&pending.new_value, is_res).map_err(|e| {
                        format!("invalid engineering value `{}`: {e}", pending.new_value)
                    })?;

                let (db, log, elapsed_ms) = {
                    let mut w_slot = worker_arc
                        .lock()
                        .map_err(|_| "worker lock poisoned".to_string())?;
                    let worker = ensure_primary_worker(&mut w_slot, current_path.as_deref())?;
                    worker
                        .alter_param_and_rerun_cancellable(
                            &p_name,
                            parsed.value,
                            &pending.reference,
                            Some(cancel_arc.as_ref()),
                        )
                        .map_err(|e| e.to_string())?
                };
                let mut plot = db
                    .plots
                    .into_iter()
                    .next()
                    .ok_or_else(|| "empty plot on warm re-sim".to_string())?;
                name_traces(&doc, &mut plot);
                let (model_notes, rails, has_signal) = {
                    let rt = rt_arc
                        .lock()
                        .map_err(|_| "state lock poisoned".to_string())?;
                    (
                        rt.last_model_notes.clone(),
                        rt.last_rails.clone(),
                        rt.last_has_signal,
                    )
                };
                let mut summary = summarize_plot(
                    &doc,
                    &plot,
                    &ammeters,
                    elapsed_ms,
                    deck_copy,
                    log.clone(),
                    probio_mcu::ChipStates::default(),
                    &RunSetup {
                        model_notes: &model_notes,
                        rails: &rails,
                        has_signal,
                        edits: &edited_values(&value_overrides),
                        mcu_specs: &[],
                        facts: &board_facts(&rt_arc),
                    },
                );
                {
                    let mut rt = rt_arc
                        .lock()
                        .map_err(|_| "state lock poisoned".to_string())?;
                    ensure_same_project(&rt, &doc)?;
                    rt.keep_flows(&mut summary);
                    rt.last_plot = Some(plot);
                    rt.last_log = log;
                    rt.last_value_overrides = value_overrides;
                    summary.limits = rt
                        .last_plot
                        .as_ref()
                        .map_or_else(Vec::new, |p| rt.evaluate_limits(p, &rt.ammeter_branches));
                }
                return Ok(Some(summary));
            }
        }

        // Coalesced fast synced re-simulation path for MCU boards (or non-`.param` components).
        let (_, _, policy) = project_policy_for_path(current_path.as_deref());
        let analysis = match analysis_kind.as_str() {
            "op" => AnalysisConfig::OperatingPoint,
            "ac" => AnalysisConfig::AcSmallSignal {
                sweep: AcSweepKind::Decade,
                points: 35,
                f_start_hz: f_start_hz.unwrap_or(10.0).max(1e-3),
                f_stop_hz: f_stop_hz.unwrap_or(1e6).max(1.0),
            },
            _ => AnalysisConfig::Transient {
                step_s: suggest_tran_step(stop_s, None),
                stop_s,
                start_s: 0.0,
                max_step_s: None,
                uic,
            },
        };
        let mut opts = DeckOptions {
            gshunt,
            inject_ammeters: true,
            extra_models,
            sanitize_policy: policy,
            wiring: wires,
            ..DeckOptions::default()
        };
        for (&id, val) in &value_overrides {
            opts.value_overrides.insert(ComponentId(id), val.clone());
        }
        for (&id, hex) in &mcu_fw {
            opts.mcu_firmware_overrides
                .insert(ComponentId(id), hex.clone());
        }
        for (&id, rx) in &mcu_rx {
            opts.mcu_uart_rx.insert(ComponentId(id), rx.clone());
        }
        for (&id, watch) in &mcu_watch {
            opts.mcu_watch.insert(ComponentId(id), watch.clone());
        }
        for (&id, syms) in &mcu_syms {
            opts.mcu_symbols.insert(ComponentId(id), syms.clone());
        }
        for (&id, &w) in &pot_wipers {
            opts.pot_wipers.insert(ComponentId(id), w);
        }
        for (&id, &closed) in &switch_states {
            opts.switch_states.insert(ComponentId(id), closed);
        }
        opts.senses = senses;
        for (&id, mode_s) in &faults {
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
        for net in &scope_probe_nets {
            opts.virtual_bench
                .push(VirtualBenchElement::ScopeProbeLoad {
                    net_name: net.clone(),
                });
        }
        opts.virtual_bench.extend(added_elements);

        let gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
        let (db, log, elapsed_ms, chips) = {
            let mut w_slot = worker_arc
                .lock()
                .map_err(|_| "worker lock poisoned".to_string())?;
            let worker = ensure_primary_worker(&mut w_slot, current_path.as_deref())?;
            worker
                .run_deck_with_chips_cancellable(
                    &gen.spice_deck,
                    &gen.chips,
                    &pending.reference,
                    Some(cancel_arc.as_ref()),
                )
                .map_err(|e| e.to_string())?
        };
        let mut plot = db
            .plots
            .into_iter()
            .next()
            .ok_or_else(|| "empty plot on coalesced tune re-sim".to_string())?;
        name_traces(&doc, &mut plot);
        let mut summary = summarize_plot(
            &doc,
            &plot,
            &gen.ammeter_branches,
            elapsed_ms,
            gen.spice_deck.clone(),
            log.clone(),
            chips,
            &RunSetup {
                model_notes: &gen.model_notes,
                rails: &gen.rails,
                has_signal: gen.has_signal,
                edits: &edited_values(&value_overrides),
                mcu_specs: &gen.chips.mcus,
                facts: &board_facts(&rt_arc),
            },
        );
        {
            let mut rt = rt_arc
                .lock()
                .map_err(|_| "state lock poisoned".to_string())?;
            ensure_same_project(&rt, &doc)?;
            rt.param_bindings = gen.param_bindings;
            rt.ammeter_branches = gen.ammeter_branches;
            rt.last_deck = gen.spice_deck;
            rt.keep_flows(&mut summary);
            rt.last_plot = Some(plot);
            rt.last_log = log;
            rt.ran_chips = !gen.chips.is_empty();
            rt.last_model_notes = gen.model_notes;
            rt.last_rails = gen.rails;
            rt.last_has_signal = gen.has_signal;
            summary.limits = rt
                .last_plot
                .as_ref()
                .map_or_else(Vec::new, |p| rt.evaluate_limits(p, &rt.ammeter_branches));
            rt.last_value_overrides = value_overrides;
        }
        Ok(Some(summary))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Async continuous rolling `libngspice` live chunk advance without blocking the UI thread.
#[tauri::command]
pub async fn step_live_chunk(
    args: LiveChunkArgs,
    state: State<'_, AppRuntimeState>,
) -> Result<Response, String> {
    state.cancel_flag.store(false, Ordering::SeqCst);

    let (doc, current_path, gen, is_continuation, t_start, dt, window, switch_states) = {
        let mut rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        let doc = rt
            .doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?;
        let (_, _, policy) = project_policy_for_path(rt.current_path.as_deref());

        // Instruments opened while Live runs must see the same circuit.
        rt.last_value_overrides.clone_from(&args.value_overrides);
        rt.last_faults.clone_from(&args.faults);

        let dt = args.dt_s.clamp(1e-8, 2.0);
        let t_start = args.t_start_s.max(0.0);
        let window = args.window_s.max(dt * 2.0);

        let mut initial_node_voltages: HashMap<String, f64> = HashMap::new();
        let mut initial_inductor_currents: HashMap<String, f64> = HashMap::new();
        let is_continuation =
            t_start > 0.0 && rt.last_plot.as_ref().is_some_and(|p| !p.x.is_empty());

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
        for (&id, val) in &args.value_overrides {
            opts.value_overrides.insert(ComponentId(id), val.clone());
        }
        for (&id, hex) in &rt.mcu_firmware_overrides {
            opts.mcu_firmware_overrides
                .insert(ComponentId(id), hex.clone());
        }
        // The chips go on from one chunk to the next, so what was typed arrives once.
        for (id, rx) in rt.mcu_uart_rx.drain() {
            opts.mcu_uart_rx.insert(ComponentId(id), rx);
        }
        for (&id, watch) in &rt.mcu_watch {
            opts.mcu_watch.insert(ComponentId(id), watch.clone());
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
        opts.senses = by_component(&rt.senses);
        for (&id, mode_s) in &args.faults {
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
        for net in &args.scope_probe_nets {
            opts.virtual_bench
                .push(VirtualBenchElement::ScopeProbeLoad {
                    net_name: net.clone(),
                });
        }
        opts.virtual_bench.extend(rt.added_elements());

        let mut gen = build_spice_deck(&doc, &analysis, &opts).map_err(|e| e.to_string())?;
        gen.chips.resume = is_continuation;
        (
            doc,
            rt.current_path.clone(),
            gen,
            is_continuation,
            t_start,
            dt,
            window,
            rt.switch_states.clone(),
        )
    };

    let rt_arc = Arc::clone(&state.rt);
    let worker_arc = Arc::clone(&state.primary_worker);
    let cancel_arc = Arc::clone(&state.cancel_flag);

    tauri::async_runtime::spawn_blocking(move || {
        let (db, log, elapsed_ms, chips) = {
            let mut w_slot = worker_arc
                .lock()
                .map_err(|_| "worker lock poisoned".to_string())?;
            let worker = ensure_primary_worker(&mut w_slot, current_path.as_deref())?;
            worker
                .run_deck_with_chips_cancellable(
                    &gen.spice_deck,
                    &gen.chips,
                    "live_chunk",
                    Some(cancel_arc.as_ref()),
                )
                .map_err(|e| {
                    let diag: ConvergenceDiagnosis =
                        pinpoint_convergence_root_cause(&doc, &e.to_string());
                    format!("{e} | Rescue: {}", diag.rescue_hint)
                })?
        };

        let mut chunk_plot = db
            .plots
            .into_iter()
            .next()
            .ok_or_else(|| "worker returned empty live chunk".to_string())?;
        name_traces(&doc, &mut chunk_plot);

        for x in &mut chunk_plot.x {
            *x += t_start;
        }
        let chunk = chunk_plot.clone();

        let retain_window = (window * 3.0).max(dt * 4.0);
        let prev_plot = if is_continuation {
            rt_arc.lock().ok().and_then(|mut rt| rt.last_plot.take())
        } else {
            None
        };

        let merged_plot = if let Some(mut prev) = prev_plot {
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
        };

        let t_end_s = merged_plot.x.last().copied().unwrap_or(t_start + dt);
        let latest_frame = build_time_frame(
            &doc,
            &merged_plot,
            &gen.ammeter_branches,
            &switch_states,
            1.0,
        )?;
        let edits = edited_values(&args.value_overrides);
        let setup = RunSetup {
            model_notes: &gen.model_notes,
            rails: &gen.rails,
            has_signal: gen.has_signal,
            edits: &edits,
            mcu_specs: &gen.chips.mcus,
            facts: &board_facts(&rt_arc),
        };
        let mut summary = if args.report {
            summarize_plot(
                &doc,
                &merged_plot,
                &gen.ammeter_branches,
                elapsed_ms,
                gen.spice_deck.clone(),
                log.clone(),
                chips,
                &setup,
            )
        } else {
            summarize_traces(&merged_plot, elapsed_ms, chips)
        };
        summary.describe_setup(&setup);

        {
            let mut rt = rt_arc
                .lock()
                .map_err(|_| "state lock poisoned".to_string())?;
            ensure_same_project(&rt, &doc)?;
            rt.param_bindings = gen.param_bindings;
            rt.ammeter_branches = gen.ammeter_branches;
            rt.last_deck = gen.spice_deck;
            rt.last_plot = Some(merged_plot);
            rt.last_log = log;
            rt.ran_chips = !gen.chips.is_empty();
            rt.last_model_notes = gen.model_notes;
            rt.last_rails = gen.rails;
            rt.last_has_signal = gen.has_signal;
            summary.limits = rt
                .last_plot
                .as_ref()
                .map_or_else(Vec::new, |p| rt.evaluate_limits(p, &rt.ammeter_branches));
        }

        let traces: Vec<(&str, Cow<'_, [f64]>)> = chunk
            .traces
            .iter()
            .filter(|tr| !is_internal_trace_name(&tr.name))
            .filter_map(|tr| match &tr.values {
                TraceValues::Real(v) => Some((tr.name.as_str(), Cow::Borrowed(&v[..]))),
                TraceValues::Complex(_) => None,
            })
            .collect();
        let live = LiveChunkPayload {
            summary,
            latest_frame,
            t_end_s,
        };
        encode_frame(false, &chunk.x, &traces, Some(&live)).map(Response::new)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
pub fn sample_time_frame(
    frac: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<TimeFramePayload, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt.doc.as_ref().ok_or_else(|| "no schematic".to_string())?;
    let plot = rt
        .last_plot
        .as_ref()
        .ok_or_else(|| "no simulation data".to_string())?;
    build_time_frame(doc, plot, &rt.ammeter_branches, &rt.switch_states, frac)
}

/// Most samples sent to the window at once, over all traces together (64 MB of `f64`). A small
/// circuit gets every sample; a board with hundreds of nets does not fill the machine's memory.
const MAX_FRAME_SAMPLES: usize = 8_000_000;

/// Fewest points per trace, however many traces there are: more than any plot is wide in pixels.
const MIN_FRAME_POINTS: usize = 20_000;

/// Raw waveforms as one `PRBW` binary frame, which the window reads in place as `Float64Array`s.
///
/// Layout:
/// - `[0..4]`:  `b"PRBW"`
/// - `[4..8]`:  `u32` LE `meta_len`
/// - `[8..8+meta_len]`: UTF-8 JSON `BinaryPlotHeader`
/// - `[padding to 8-byte boundary]`
/// - `[data_start..]`: contiguous LE `f64` values (`x` at offset `0..x_len`, followed by each trace)
///
/// Runs off the main thread, like every command that may touch a whole waveform or project:
/// on the main thread the window would freeze until it was done.
#[tauri::command(async)]
pub fn get_plot_raw_traces_bin(
    max_points: Option<usize>,
    x_min: Option<f64>,
    x_max: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<Response, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let plot = rt
        .last_plot
        .as_ref()
        .ok_or_else(|| "no simulation data".to_string())?;
    let n = plot.x.len();
    if n == 0 {
        return Ok(Response::new(encode_binary_plot_frame(false, &[], &[])?));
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

    let is_complex = plot
        .traces
        .first()
        .is_some_and(|t| matches!(t.values, TraceValues::Complex(_)));
    let traces: Vec<(&str, Cow<'_, [f64]>)> = plot
        .traces
        .iter()
        .filter(|tr| !is_internal_trace_name(&tr.name))
        .map(|tr| {
            let vals = match &tr.values {
                TraceValues::Real(v) => {
                    let e = end_i.min(v.len());
                    Cow::Borrowed(&v[start_i.min(e)..e])
                }
                TraceValues::Complex(v) => {
                    let e = end_i.min(v.len());
                    v[start_i.min(e)..e]
                        .iter()
                        .map(|(re, im)| {
                            let m = re.hypot(*im);
                            if m > 1e-15 {
                                20.0 * m.log10()
                            } else {
                                -140.0
                            }
                        })
                        .collect()
                }
            };
            (tr.name.as_str(), vals)
        })
        .collect();

    let x = &plot.x[start_i..end_i];
    let cap = max_points
        .unwrap_or(1_000_000)
        .clamp(64, 1_000_000)
        .min((MAX_FRAME_SAMPLES / (traces.len() + 1)).max(MIN_FRAME_POINTS));
    let bytes = if x.len() <= cap {
        encode_binary_plot_frame(is_complex, x, &traces)?
    } else {
        let keep = extreme_sample_indices(x.len(), &traces, cap);
        let pick = |v: &[f64]| -> Vec<f64> {
            keep.iter()
                .map(|&i| v.get(i).copied().unwrap_or(0.0))
                .collect()
        };
        let thinned: Vec<(&str, Cow<'_, [f64]>)> = traces
            .iter()
            .map(|(name, v)| (*name, Cow::Owned(pick(v))))
            .collect();
        encode_binary_plot_frame(is_complex, &pick(x), &thinned)?
    };
    Ok(Response::new(bytes))
}

/// Which samples to keep so that at most about `cap` remain and no trace loses a spike: the lowest
/// and highest sample of every trace in each of a number of equal stretches, plus both ends.
fn extreme_sample_indices(len: usize, traces: &[(&str, Cow<'_, [f64]>)], cap: usize) -> Vec<usize> {
    let stretches = (cap / (2 * traces.len().max(1))).max(1);
    let size = len.div_ceil(stretches).max(1);
    let mut keep = Vec::with_capacity(cap + 2);
    keep.push(0);
    for start in (0..len).step_by(size) {
        let first = keep.len();
        for (_, v) in traces {
            let end = (start + size).min(v.len());
            let (mut lo, mut hi) = (start, start);
            for i in start..end {
                if v[i] < v[lo] {
                    lo = i;
                }
                if v[i] > v[hi] {
                    hi = i;
                }
            }
            keep.extend([lo, hi]);
        }
        keep[first..].sort_unstable();
    }
    keep.push(len - 1);
    keep.dedup();
    keep
}

/// Encode `x` and named `f64` traces into an 8-byte-aligned `PRBW` binary buffer, copying each
/// sample once.
pub fn encode_binary_plot_frame(
    is_complex: bool,
    x: &[f64],
    traces: &[(&str, Cow<'_, [f64]>)],
) -> Result<Vec<u8>, String> {
    encode_frame(is_complex, x, traces, None)
}

fn encode_frame(
    is_complex: bool,
    x: &[f64],
    traces: &[(&str, Cow<'_, [f64]>)],
    live: Option<&LiveChunkPayload>,
) -> Result<Vec<u8>, String> {
    let mut offset_f64 = x.len();
    let mut descriptors = Vec::with_capacity(traces.len());
    for (name, vals) in traces {
        descriptors.push(BinaryTraceDescriptor {
            name: (*name).to_string(),
            offset_f64,
            len: vals.len(),
        });
        offset_f64 += vals.len();
    }
    let header = BinaryPlotHeader {
        is_complex,
        x_len: x.len(),
        traces: descriptors,
        live,
    };
    let meta_bytes = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
    let meta_len = u32::try_from(meta_bytes.len()).map_err(|_| "header too large".to_string())?;
    let aligned_data_start = (8 + meta_bytes.len() + 7) & !7;

    let mut buf = Vec::with_capacity(aligned_data_start + offset_f64 * 8);
    buf.extend_from_slice(b"PRBW");
    buf.extend_from_slice(&meta_len.to_le_bytes());
    buf.extend_from_slice(&meta_bytes);
    buf.resize(aligned_data_start, 0);
    for vals in std::iter::once(x).chain(traces.iter().map(|(_, v)| &**v)) {
        let at = buf.len();
        buf.resize(at + vals.len() * 8, 0);
        for (out, v) in buf[at..].chunks_exact_mut(8).zip(vals) {
            out.copy_from_slice(&v.to_le_bytes());
        }
    }
    Ok(buf)
}

/// Legacy JSON raw trace command (kept for compatibility alongside `get_plot_raw_traces_bin`).
#[tauri::command(async)]
pub fn get_plot_raw_traces(
    max_points: Option<usize>,
    x_min: Option<f64>,
    x_max: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<RawPlotTracesPayload, String> {
    let rt = state
        .rt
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

#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub fn get_trace_vertices_bin(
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
        .rt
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

#[tauri::command(async)]
pub fn sample_cursor_readout(
    x: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<CursorReadoutPayload, String> {
    let rt = state
        .rt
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
pub fn step_e24_value(
    current: String,
    steps: i32,
    series: Option<String>,
) -> Result<String, String> {
    let parsed = parse_kicad_component_value(&current, true).map_err(|e| e.to_string())?;
    let es = match series.as_deref() {
        Some("E96" | "e96") => ESeries::E96,
        Some("E12" | "e12") => ESeries::E12,
        _ => ESeries::E24,
    };
    let next = es.step(parsed.value, steps);
    Ok(part_value_text(next))
}

/// Attach or update a non-destructive Virtual Bench stimulus (Function Gen, Dynamic Step Load,
/// or Fault Switch) on any schematic node without mutating `.kicad_sch`.
#[tauri::command]
pub fn set_virtual_stimulus(
    entry: VirtualStimulusEntry,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<VirtualStimulusEntry>, String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    if let Some(pos) = rt.virtual_stimuli.iter().position(|e| e.id == entry.id) {
        rt.virtual_stimuli[pos] = entry;
    } else {
        rt.virtual_stimuli.push(entry);
    }
    Ok(rt.virtual_stimuli.clone())
}

/// Remove a non-destructive Virtual Bench stimulus by ID.
#[tauri::command]
pub fn remove_virtual_stimulus(
    id: String,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<VirtualStimulusEntry>, String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.virtual_stimuli.retain(|e| e.id != id);
    Ok(rt.virtual_stimuli.clone())
}

/// List all active non-destructive Virtual Bench stimuli in the current session.
#[tauri::command]
pub fn list_virtual_stimuli(
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<VirtualStimulusEntry>, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    Ok(rt.virtual_stimuli.clone())
}

#[tauri::command(async)]
pub fn decode_scope_protocol(
    protocol: String,
    primary_net: String,
    secondary_net: Option<String>,
    baud_opt: Option<f64>,
    threshold_v: Option<f64>,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<ProtocolPacket>, String> {
    let rt = state
        .rt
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

#[tauri::command]
pub fn run_design_calculator(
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

#[cfg(test)]
mod tests {
    use super::{encode_binary_plot_frame, extreme_sample_indices};
    use std::borrow::Cow;

    #[test]
    fn thinning_a_long_run_keeps_every_spike() {
        let n = 500_000;
        let mut a = vec![0.0_f64; n];
        let mut b = vec![1.0_f64; n];
        a[123_457] = 9.0;
        a[400_001] = -9.0;
        b[250_003] = 42.0;
        let traces = [("a", Cow::Borrowed(&a[..])), ("b", Cow::Borrowed(&b[..]))];
        let keep = extreme_sample_indices(n, &traces, 20_000);
        assert!(keep.len() <= 20_002, "kept {}", keep.len());
        assert!(keep.windows(2).all(|w| w[0] < w[1]), "in order, no repeats");
        assert_eq!((keep[0], keep[keep.len() - 1]), (0, n - 1));
        for i in [123_457, 400_001, 250_003] {
            assert!(keep.contains(&i), "lost the spike at {i}");
        }
    }

    #[test]
    fn binary_plot_frame_is_8_byte_aligned_and_lossless() {
        let x = [0.0_f64, 1e-6, 2e-6, 3e-6];
        let v1 = [0.0_f64, 1.25, 3.3, 4.95];
        let v2 = [-1.0_f64, 0.0, 1.0, 2.0];
        let buf = encode_binary_plot_frame(
            false,
            &x,
            &[
                ("vout", Cow::Borrowed(&v1[..])),
                ("vin", Cow::Borrowed(&v2[..])),
            ],
        )
        .expect("encode PRBW frame");

        assert_eq!(&buf[0..4], b"PRBW");
        let meta_len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
        let data_start = (8 + meta_len + 7) & !7;
        assert_eq!(
            data_start % 8,
            0,
            "Float64Array offset must be 8-byte aligned"
        );
        assert_eq!(buf.len(), data_start + (x.len() + v1.len() + v2.len()) * 8);

        let mut floats = Vec::new();
        for ch in buf[data_start..].chunks_exact(8) {
            floats.push(f64::from_le_bytes([
                ch[0], ch[1], ch[2], ch[3], ch[4], ch[5], ch[6], ch[7],
            ]));
        }
        assert_eq!(&floats[0..4], &x[..]);
        assert_eq!(&floats[4..8], &v1[..]);
        assert_eq!(&floats[8..12], &v2[..]);
    }
}
