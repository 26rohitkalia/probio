//! Shared desktop runtime state, lock-free cancellation & latest-wins live-tune coordination,
//! IPC payloads, and plot analysis/summarization helpers.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

pub use probio_app_core::share::is_internal_trace_name;
use probio_core::dsp::{
    analyze_bode_stability, compute_fft, measure_waveform, BodeStability, FftResult,
    WaveformMeasurements, WindowKind,
};
use probio_core::signal::{PlotData, TraceValues};
use probio_core::value::{format_engineering, parse_kicad_component_value};
use probio_core::ComponentId;
use probio_kicad::{
    find_curated_model, harvest_ratings, source_wave, wave_period, Assumptions, ChipLoad,
    ComponentClass, ParameterIssue, SchematicDocument, SheetAnalysis, SpecAssertion,
};
use probio_mcu::{ChipStates, ElfSymbol, McuRunSpec, McuWatch};
use probio_sim::copper::wiring::{Effort, Wiring, WiringReport};
use probio_sim::vendor::Library;
use probio_sim::{
    applies_to, audit_soa_stress, check_board, check_spec, extract_real_component_vi,
    pin_voltage_at_idx, resolve_ordered_pin_ids, sanitize_node_name, BoardCopper, BoardFlows,
    CheckCoverage, CheckInput, ChipSupply, CircuitLintFinding, DeckOptions, EnvironmentReport,
    FaultMode, ModelNote, PinDrop, Rail, SoaComponentReport, SpecResult, Supply, Verdict,
    VirtualBenchElement, WarmWorkerClient,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::worker_pool::project_policy_for_path;

/// Non-destructive virtual bench stimulus attached to a schematic node in memory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualStimulusEntry {
    pub id: String,
    pub net_name: String,
    pub label: String,
    pub element: VirtualBenchElement,
}

/// Pure metadata & simulation results state. NEVER locked across SPICE solver execution!
#[derive(Default)]
pub struct DesktopRuntime {
    pub project_title: String,
    pub is_demo: bool,
    pub current_path: Option<PathBuf>,
    pub current_source: String,
    pub doc: Option<SchematicDocument>,
    pub default_analysis: String,
    pub default_stop_s: f64,
    pub default_probes: Vec<String>,
    pub last_stop_s: f64,
    pub param_bindings: HashMap<String, String>,
    pub ammeter_branches: HashMap<String, String>,
    pub last_plot: Option<PlotData>,
    pub last_deck: String,
    pub last_log: String,
    pub engine_version: Option<String>,
    pub demo_notes: HashMap<String, String>,
    /// Model libraries that the user opened, the last one first.
    pub libraries: Vec<Arc<Library>>,
    pub mcu_firmware_overrides: HashMap<u32, String>,
    pub mcu_uart_rx: HashMap<u32, String>,
    pub mcu_watch: HashMap<u32, McuWatch>,
    pub mcu_symbols: HashMap<u32, Vec<ElfSymbol>>,
    pub mcu_firmware_watch: HashMap<u32, (PathBuf, Option<std::time::SystemTime>)>,
    pub pot_wipers: HashMap<u32, f64>,
    pub switch_states: HashMap<u32, bool>,
    /// What sensors measure, by the names a run gives.
    pub senses: HashMap<u32, BTreeMap<String, f64>>,
    /// The last run had chips with a memory of their own in it.
    pub ran_chips: bool,
    pub last_model_notes: Vec<ModelNote>,
    pub last_rails: Vec<Rail>,
    pub last_has_signal: bool,
    /// Pass/fail limits of the open project, from `probio.toml` beside it.
    pub limits: Vec<SpecAssertion>,
    /// What chips draw, from the same file.
    pub loads: Vec<ChipLoad>,
    /// What the user said about a built-in circuit, which has no file to keep it in.
    pub assumptions: Assumptions,
    /// Findings accepted on a built-in circuit, which has no file for them.
    pub accepted: Vec<probio_kicad::accepted::Accepted>,
    /// Battery and modes of a built-in circuit, which has no file to keep them in.
    pub battery: crate::commands::supplies::BatterySetup,
    pub board_file: Option<BoardFile>,
    pub last_flows: Option<BoardRun>,
    pub wires: Wires,
    /// Last full simulation arguments snapshot so live-tuning MCU circuits can perform a fast
    /// coalesced full re-simulation without failing.
    pub last_value_overrides: HashMap<u32, String>,
    pub last_faults: HashMap<u32, String>,
    pub last_scope_probe_nets: Vec<String>,
    pub last_gshunt: Option<f64>,
    pub last_uic: bool,
    pub last_analysis: String,
    pub last_f_start_hz: Option<f64>,
    pub last_f_stop_hz: Option<f64>,
    pub virtual_stimuli: Vec<VirtualStimulusEntry>,
}

impl DesktopRuntime {
    /// Signals and supplies the user added, and what chips draw.
    pub fn added_elements(&self) -> Vec<VirtualBenchElement> {
        let loads = self.loads.iter().cloned();
        self.virtual_stimuli
            .iter()
            .map(|s| s.element.clone())
            .chain(loads.map(VirtualBenchElement::ChipLoad))
            .collect()
    }

    /// The circuit as it is on screen: unsynced values, imported models, switch and potentiometer
    /// positions, bypassed parts and virtual instruments. Every instrument must start from this,
    /// not from the file.
    pub fn bench(&self) -> Result<(SchematicDocument, DeckOptions), String> {
        let mut doc = self
            .doc
            .clone()
            .ok_or_else(|| "no schematic loaded".to_string())?;
        for comp in &mut doc.components {
            if let Some(value) = self.last_value_overrides.get(&comp.id.0) {
                comp.set_value(value);
            }
        }
        let faults = self.last_faults.iter().filter_map(|(&id, mode)| {
            let mode = match mode.as_str() {
                "OPEN" => FaultMode::Open,
                "SHORT" => FaultMode::Short,
                _ => return None,
            };
            Some(VirtualBenchElement::Fault {
                component: ComponentId(id),
                mode,
            })
        });
        let opts = DeckOptions {
            gshunt: self.last_gshunt,
            libraries: self.libraries.clone(),
            sanitize_policy: project_policy_for_path(self.current_path.as_deref()).2,
            virtual_bench: faults.chain(self.added_elements()).collect(),
            pot_wipers: by_component(&self.pot_wipers),
            switch_states: by_component(&self.switch_states),
            senses: by_component(&self.senses),
            wiring: self.wires.ready(self)?,
            ..DeckOptions::default()
        };
        Ok((doc, opts))
    }

    /// Keep what a run sends through the board. Most Live updates don't work it out.
    pub fn keep_flows(&mut self, summary: &mut SimulationSummaryPayload) {
        if let Some(report) = &mut summary.report {
            self.last_flows = report.flows.take();
        }
    }

    pub fn evaluate_limits(
        &self,
        plot: &PlotData,
        ammeters: &HashMap<String, String>,
    ) -> Vec<Option<SpecResult>> {
        self.limits
            .iter()
            .map(|s| applies_to(s, plot).then(|| check_spec(s, plot, ammeters)))
            .collect()
    }
}

pub fn by_component<T: Clone>(map: &HashMap<u32, T>) -> HashMap<ComponentId, T> {
    map.iter()
        .map(|(&id, v)| (ComponentId(id), v.clone()))
        .collect()
}

/// Pending latest-wins live-tune request for debounced 60 Hz slider/pot drags.
#[derive(Debug, Clone)]
pub struct PendingTune {
    pub seq: u64,
    pub reference: String,
    pub new_value: String,
}

/// Top-level Tauri managed state with decoupled runtime state, primary warm worker, lock-free
/// cancellation token, latest-wins live-tune queue, and live `.kicad_sch` file watcher.
pub struct AppRuntimeState {
    /// Schematic to open, asked for from outside: `Open With`, or on the command line.
    pub asked_to_open: Mutex<Option<PathBuf>>,
    pub rt: Arc<Mutex<DesktopRuntime>>,
    pub primary_worker: Arc<Mutex<Option<WarmWorkerClient>>>,
    pub cancel_flag: Arc<AtomicBool>,
    pub tune_seq: Arc<AtomicU64>,
    pub latest_tune: Arc<Mutex<Option<PendingTune>>>,
    pub tune_worker_gate: Arc<Mutex<()>>,
    pub watcher: Arc<Mutex<Option<notify::RecommendedWatcher>>>,
}

impl Default for AppRuntimeState {
    fn default() -> Self {
        Self {
            asked_to_open: Mutex::new(None),
            rt: Arc::new(Mutex::new(DesktopRuntime::default())),
            primary_worker: Arc::new(Mutex::new(None)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            tune_seq: Arc::new(AtomicU64::new(0)),
            latest_tune: Arc::new(Mutex::new(None)),
            tune_worker_gate: Arc::new(Mutex::new(())),
            watcher: Arc::new(Mutex::new(None)),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DesktopEnvironmentPayload {
    #[serde(flatten)]
    pub env: EnvironmentReport,
    pub engine_version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimProgressEvent {
    pub task: String,
    pub current: usize,
    pub total: usize,
    pub detail: String,
    pub done: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimulationReadinessSummary {
    pub total_sim_components: usize,
    pub mapped_components: usize,
    pub missing_required: usize,
    pub missing_optional: usize,
    pub headline: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LoadedProjectPayload {
    pub title: String,
    pub path: Option<String>,
    pub is_demo: bool,
    pub schematic: SchematicDocument,
    pub issues: Vec<ParameterIssue>,
    pub readiness: SimulationReadinessSummary,
    pub default_analysis: String,
    pub default_stop_s: f64,
    pub default_probes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TraceSummary {
    pub name: String,
    pub unit_symbol: String,
    pub is_complex: bool,
    pub point_count: usize,
    pub measurements: Option<WaveformMeasurements>,
    pub min_formatted: String,
    pub max_formatted: String,
    pub rms_formatted: String,
    pub vpp_formatted: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComponentFrameState {
    pub reference: String,
    pub v_across: f64,
    pub i_amps: f64,
    pub power_w: f64,
    pub state_tag: String,
    pub pin_pos: Option<[f64; 2]>,
    pub pin_neg: Option<[f64; 2]>,
    pub net_pos: Option<String>,
    pub net_neg: Option<String>,
    pub led_brightness: Option<f64>,
    pub switch_closed: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimeFramePayload {
    pub index: usize,
    pub total_points: usize,
    pub x_value: f64,
    pub x_formatted: String,
    pub net_voltages: HashMap<String, f64>,
    pub components: Vec<ComponentFrameState>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimulationSummaryPayload {
    pub plot_name: String,
    pub is_complex: bool,
    pub x_name: String,
    pub x_unit: String,
    pub x_min: f64,
    pub x_max: f64,
    pub point_count: usize,
    pub elapsed_ms: f64,
    pub traces: Vec<TraceSummary>,
    /// Missing from most Live updates, where the window keeps the one it already has.
    #[serde(flatten)]
    pub report: Option<RunReport>,
    pub chips: ChipStates,
    /// Filled in by the caller, which knows the deck that was run.
    pub model_notes: Vec<ModelNote>,
    pub rails: Vec<Rail>,
    pub has_signal: bool,
    /// One entry per limit, in order. `None` if the limit is about another analysis.
    pub limits: Vec<Option<SpecResult>>,
}

/// The part of a result that takes a while to work out and that nobody watches change live.
#[derive(Debug, Clone, Serialize)]
pub struct RunReport {
    pub fft: Option<FftResult>,
    pub bode: Option<BodeStability>,
    pub soa: Vec<SoaComponentReport>,
    pub lint_findings: Vec<CircuitLintFinding>,
    /// The checks in one line, and how much of the board they covered.
    pub verdict: Verdict,
    pub coverage: Vec<CheckCoverage>,
    /// Supplies of chips that are not simulated, with what the user says each draws.
    pub supplies: Vec<ChipSupply>,
    /// Voltage lost in the board's copper, by pin.
    pub copper: Vec<PinDrop>,
    /// Every supply, from the inputs down.
    pub power: Vec<Supply>,
    pub spice_deck: String,
    pub console_log: String,
    pub node_dc_voltages: HashMap<String, f64>,
    /// For drawing the board, which asks for it.
    #[serde(skip)]
    pub flows: Option<BoardRun>,
    /// Which version of the board it was judged with, if there is one.
    pub board: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SimRunArgs {
    pub analysis: String,
    pub stop_s: Option<f64>,
    #[serde(default)]
    pub start_s: Option<f64>,
    #[serde(default)]
    pub max_step_s: Option<f64>,
    #[serde(default)]
    pub uic: Option<bool>,
    pub f_start_hz: Option<f64>,
    pub f_stop_hz: Option<f64>,
    #[serde(default)]
    pub ac_source_ref: Option<String>,
    pub value_overrides: HashMap<u32, String>,
    pub faults: HashMap<u32, String>,
    pub scope_probe_nets: Vec<String>,
    pub gshunt: Option<f64>,
    #[serde(default)]
    pub initial_node_voltages: HashMap<String, f64>,
    #[serde(default)]
    pub initial_inductor_currents: HashMap<String, f64>,
}

#[derive(Debug, Serialize)]
pub struct CursorReadoutPayload {
    pub x_value: f64,
    pub x_formatted: String,
    pub values: Vec<(String, f64, String)>,
}

/// What a job says when the user stops it.
pub const STOPPED: &str = probio_sim::copper::STOPPED;

pub fn emit_progress(
    app: &AppHandle,
    task: &str,
    current: usize,
    total: usize,
    detail: &str,
    done: bool,
) {
    if done {
        crate::jobs::end(app, task, (detail != STOPPED).then_some("finished"));
    } else {
        crate::jobs::step(task, current);
    }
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

/// Begin a job that `stop_tool` can end.
pub fn begin(state: &AppRuntimeState) -> Arc<AtomicBool> {
    state.cancel_flag.store(false, Ordering::SeqCst);
    Arc::clone(&state.cancel_flag)
}

/// Do a job that hears whether to go on and says how far it is, from 0 to 1.
pub fn with_progress<T>(
    app: &AppHandle,
    task: &str,
    cancel: &AtomicBool,
    work: impl FnOnce(&mut dyn FnMut(f64) -> bool) -> Result<T, String>,
) -> Result<T, String> {
    let done = work(&mut |share| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let step = (share.clamp(0.0, 1.0) * 100.0) as usize;
        emit_progress(app, task, step.clamp(1, 99), 100, "", false);
        !cancel.load(Ordering::SeqCst)
    });
    let end = if done.is_ok() { "Done" } else { STOPPED };
    emit_progress(app, task, 100, 100, end, true);
    done
}

/// How long to simulate: what the schematic asks for, else a few periods of its slowest source.
pub fn infer_default_stop_s(doc: &SchematicDocument) -> f64 {
    if let Some(SheetAnalysis::Tran { stop_s }) = doc.analysis {
        return stop_s;
    }
    let mut best_period: Option<f64> = None;
    for comp in &doc.components {
        if ComponentClass::classify(comp) != ComponentClass::Source {
            continue;
        }
        if let Some(per) = source_wave(comp).as_deref().and_then(wave_period) {
            best_period = Some(best_period.map_or(per, |cur| cur.max(per)));
        }
    }
    if let Some(per) = best_period {
        return (per * 3.0).clamp(1e-7, 2.0);
    }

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

pub fn resolve_target_trace_name(plot: &PlotData, requested: Option<&str>) -> String {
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

pub fn extract_waveform_metric(x: &[f64], ys: &[f64], metric: &str) -> Result<f64, String> {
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

/// What is known about the board beyond its schematic.
#[derive(Debug, Clone, Default)]
pub struct BoardFacts {
    /// What the user says chips draw.
    pub loads: Vec<ChipLoad>,
    pub copper: Option<Arc<BoardCopper>>,
}

/// The board file last read, and when it was saved.
#[derive(Debug, Clone)]
pub struct BoardFile {
    path: PathBuf,
    saved: SystemTime,
    copper: Option<Arc<BoardCopper>>,
    /// Other widths that are being tried, by place in the file, and the board with them.
    widths: BTreeMap<usize, f64>,
    widened: Option<Arc<BoardCopper>>,
    /// Hash of the board as KiCad had it open when it was last looked at, and whether that is what
    /// `copper` is, with changes that are not saved yet.
    live: Option<u64>,
    unsaved: bool,
}

/// Widths to write into a board, by place in the file, if it still has this hash.
#[derive(Debug, Clone)]
pub struct TriedWidths {
    pub path: PathBuf,
    pub hash: u64,
    pub widths: Vec<(usize, f64)>,
}

impl BoardFile {
    /// False if these widths were chosen on another version of the file.
    pub fn try_widths(&mut self, hash: &str, widths: BTreeMap<usize, f64>) -> bool {
        let Some(copper) = &self.copper else {
            return false;
        };
        if copper.file.as_ref().map(|f| f.1.to_string()).as_deref() != Some(hash) {
            return false;
        }
        let tracks = copper.layout.tracks.iter().enumerate();
        let changes: Vec<(usize, f64)> = tracks
            .filter_map(|(i, t)| Some((i, *widths.get(&t.source)?)))
            .collect();
        self.widened = (!changes.is_empty()).then(|| Arc::new(copper.with_widths(&changes)));
        self.widths = widths;
        true
    }

    /// The board that KiCad has open, if it differs from the file.
    pub fn is_unsaved(&self) -> bool {
        self.unsaved
    }

    /// The board as it is in the file, or in KiCad if it has changes that are not saved yet.
    pub fn as_saved(&self) -> Option<Arc<BoardCopper>> {
        self.copper.clone()
    }

    /// The file, its hash and the widths to write into it.
    pub fn tried(&self) -> Option<TriedWidths> {
        let (path, hash) = self.copper.as_ref()?.file.clone()?;
        let widths: Vec<(usize, f64)> = self.widths.iter().map(|(&t, &w)| (t, w)).collect();
        (!widths.is_empty()).then_some(TriedWidths { path, hash, widths })
    }
}

impl BoardFile {
    /// The board with the widths that are being tried.
    fn as_tried(&self) -> Option<&Arc<BoardCopper>> {
        self.widened.as_ref().or(self.copper.as_ref())
    }
}

/// The copper between the parts, for simulating the board and not only the schematic.
#[derive(Debug, Default)]
pub struct Wires {
    /// The user asked for it.
    pub on: bool,
    /// The last one worked out, with the board and the fingerprint of the schematic it is for.
    made: Option<(Arc<BoardCopper>, u64, Arc<Wiring>)>,
}

/// Which pins are on which nets, as a number.
fn fingerprint(doc: &SchematicDocument) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for pin in &doc.pins {
        let part = doc.components.get(pin.component.0 as usize);
        let net = pin.net.and_then(|n| doc.nets.get(n.0 as usize));
        (part.map(|c| (&c.part, c.dnp)), &pin.number).hash(&mut h);
        net.map(|n| (n.id.0, &n.name)).hash(&mut h);
    }
    h.finish()
}

impl Wires {
    /// What the last one found, whether or not the switch is still on.
    pub fn report(&self) -> Option<WiringReport> {
        self.made.as_ref().map(|(_, _, w)| w.report())
    }

    fn fits(&self, copper: &Arc<BoardCopper>, doc: &SchematicDocument) -> Option<Arc<Wiring>> {
        let (of, print, wiring) = self.made.as_ref()?;
        (Arc::ptr_eq(of, copper) && *print == fingerprint(doc)).then(|| Arc::clone(wiring))
    }

    /// What an analysis starts with. An error if it is asked for and not worked out yet, so that
    /// ideal wires are never passed off as the board.
    pub fn ready(&self, rt: &DesktopRuntime) -> Result<Option<Arc<Wiring>>, String> {
        if !self.on {
            return Ok(None);
        }
        let copper = rt.board_file.as_ref().and_then(BoardFile::as_tried);
        let fits = copper
            .zip(rt.doc.as_ref())
            .and_then(|(c, d)| self.fits(c, d));
        fits.map(Some).ok_or_else(|| {
            "The board or the schematic changed. Press Run to solve its copper again.".to_string()
        })
    }
}

/// The copper of the open board as part of the circuit, if the user asked for it. Worked out again
/// when the board or the schematic has changed, without holding up anything else.
pub fn wiring(
    app: &AppHandle,
    rt: &Mutex<DesktopRuntime>,
    cancel: &AtomicBool,
) -> Result<Option<Arc<Wiring>>, String> {
    const TASK: &str = "Board copper";
    let lock = || rt.lock().unwrap_or_else(PoisonError::into_inner);
    if !lock().wires.on {
        return Ok(None);
    }
    // The switch is only shown for a project with a board, which may be gone since.
    let Some(copper) = board_facts(rt).copper else {
        lock().wires.on = false;
        return Ok(None);
    };
    let doc = lock().doc.clone().ok_or("no schematic loaded")?;
    if let Some(found) = lock().wires.fits(&copper, &doc) {
        return Ok(Some(found));
    }
    let tell = |share: f64| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let step = (share * 100.0) as usize;
        emit_progress(
            app,
            TASK,
            step.min(99),
            100,
            "Solving the board's copper…",
            false,
        );
        !cancel.load(Ordering::SeqCst)
    };
    tell(0.0);
    let made = Wiring::of(&doc, &copper, Effort::default(), &mut { tell });
    let stopped = cancel.load(Ordering::SeqCst);
    emit_progress(
        app,
        TASK,
        100,
        100,
        if stopped { STOPPED } else { "Done" },
        true,
    );
    let made = Arc::new(made.ok_or(if stopped {
        "Stopped"
    } else {
        "The copper of this board could not be put on a grid."
    })?);
    lock().wires.made = Some((copper, fingerprint(&doc), Arc::clone(&made)));
    Ok(Some(made))
}

/// What a run sends through a board, with that board.
#[derive(Debug, Clone)]
pub struct BoardRun {
    pub copper: Arc<BoardCopper>,
    pub flows: Arc<BoardFlows>,
}

/// Loads and copper of the open project. The board is read again after KiCad saves it, without
/// holding up anything else that needs the project.
pub fn board_facts(rt: &Mutex<DesktopRuntime>) -> BoardFacts {
    let lock = || rt.lock().unwrap_or_else(PoisonError::into_inner);
    let (loads, schematic, known) = {
        let rt = lock();
        (
            rt.loads.clone(),
            rt.current_path.clone(),
            rt.board_file.clone(),
        )
    };
    let on_disk = schematic
        .as_deref()
        .and_then(BoardCopper::file_beside)
        .and_then(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)));
    let copper = on_disk.and_then(|(saved, path)| {
        if let Some(k) = known.filter(|k| k.path == path && k.saved == saved) {
            return k.widened.or(k.copper);
        }
        // A board that can't be read is remembered as such, and not tried on every run.
        let copper = BoardCopper::open(&path).ok().map(Arc::new);
        lock().board_file = Some(BoardFile {
            path,
            saved,
            copper: copper.clone(),
            widths: BTreeMap::new(),
            widened: None,
            live: None,
            unsaved: false,
        });
        copper
    });
    BoardFacts { loads, copper }
}

/// Take over a board as KiCad has it open, or go back to its file with None. Says whether that is
/// another board than the one that was used until now.
pub fn adopt_live_board(rt: &Mutex<DesktopRuntime>, text: Option<&str>) -> Result<bool, String> {
    let _ = board_facts(rt); // reads the file if it is new
    let lock = || rt.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(known) = lock().board_file.clone() else {
        return Ok(false);
    };
    let Some(text) = text else {
        if known.unsaved {
            lock().board_file = None;
            let _ = board_facts(rt);
        }
        return Ok(known.unsaved);
    };
    let hash = probio_kicad::content_hash_fnv64(text.as_bytes());
    if known.live == Some(hash) {
        return Ok(false);
    }
    let print = |c: &BoardCopper| c.layout.fingerprint();
    let live = BoardCopper::from_text(&known.path, text)?;
    let same = known
        .copper
        .as_deref()
        .is_some_and(|c| print(c) == print(&live));
    // What is unsaved may also be what the file had all along, after an undo.
    let saved =
        known.unsaved && BoardCopper::open(&known.path).is_ok_and(|c| print(&c) == print(&live));
    let mut rt = lock();
    let file = rt.board_file.as_mut().ok_or("the board is gone")?;
    if file.path != known.path || file.saved != known.saved {
        return Ok(false); // saved in the meantime: the next look finds it
    }
    if same {
        file.live = Some(hash);
        return Ok(false);
    }
    *file = BoardFile {
        copper: Some(Arc::new(live)),
        widths: BTreeMap::new(),
        widened: None,
        live: Some(hash),
        unsaved: !saved,
        ..known
    };
    Ok(true)
}

/// What was simulated, for judging the result.
#[derive(Clone, Copy)]
pub struct RunSetup<'a> {
    pub model_notes: &'a [ModelNote],
    pub rails: &'a [Rail],
    pub has_signal: bool,
    pub edits: &'a HashMap<ComponentId, String>,
    pub mcu_specs: &'a [McuRunSpec],
    pub facts: &'a BoardFacts,
}

impl SimulationSummaryPayload {
    pub fn describe_setup(&mut self, setup: &RunSetup) {
        self.model_notes = setup.model_notes.to_vec();
        self.rails = setup.rails.to_vec();
        self.has_signal = setup.has_signal;
    }
}

#[allow(clippy::too_many_arguments)]
pub fn summarize_plot(
    doc: &SchematicDocument,
    plot: &PlotData,
    ammeter_branches: &HashMap<String, String>,
    elapsed_ms: f64,
    deck: String,
    log: String,
    chips: ChipStates,
    setup: &RunSetup,
) -> SimulationSummaryPayload {
    let mut summary = summarize_traces(plot, elapsed_ms, chips);

    let node_dc_voltages: HashMap<String, f64> = plot
        .traces
        .iter()
        .filter(|tr| !is_internal_trace_name(&tr.name))
        .filter_map(|tr| {
            let last = match &tr.values {
                TraceValues::Real(v) => *v.last()?,
                TraceValues::Complex(v) => v.last().map(|(re, im)| re.hypot(*im))?,
            };
            Some((tr.name.clone(), last))
        })
        .collect();

    let primary_name = resolve_target_trace_name(plot, None);
    let primary_trace = plot
        .find_trace(&primary_name)
        .or_else(|| plot.traces.first());

    let fft = if !plot.is_complex && plot.x.len() >= 64 {
        primary_trace
            .and_then(|tr| compute_fft(&plot.x, &tr.values.as_real(), 1024, WindowKind::Hann).ok())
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

    let soa = if !plot.is_complex && plot.x.len() >= 4 {
        let parts: Vec<_> = doc
            .components
            .iter()
            .filter(|c| !c.is_power_symbol() && !c.is_pwr_flag())
            .collect();
        map_waveforms(&parts, plot.x.len(), |comp| {
            let (v_across, i_through) =
                extract_real_component_vi(doc, comp, plot, ammeter_branches);
            audit_soa_stress(comp, &plot.x, &v_across, &i_through)
        })
    } else {
        Vec::new()
    };

    let checks = check_board(&CheckInput {
        doc,
        edits: setup.edits,
        plot: Some(plot),
        ammeter_branches,
        model_notes: setup.model_notes,
        rails: setup.rails,
        stress: &soa,
        mcu_specs: setup.mcu_specs,
        chips: &summary.chips,
        loads: &setup.facts.loads,
        copper: setup.facts.copper.as_deref(),
    });

    summary.describe_setup(setup);
    summary.report = Some(RunReport {
        fft,
        bode,
        soa,
        lint_findings: checks.findings,
        verdict: checks.verdict,
        coverage: checks.coverage,
        supplies: checks.supplies,
        copper: checks.copper,
        power: checks.power,
        spice_deck: deck,
        console_log: log,
        node_dc_voltages,
        board: setup
            .facts
            .copper
            .as_ref()
            .and_then(|c| Some(c.file.as_ref()?.1.to_string())),
        flows: setup.facts.copper.clone().map(|copper| BoardRun {
            copper,
            flows: Arc::new(checks.flows),
        }),
    });
    summary
}

/// The measurements of every trace, without the [`RunReport`].
pub fn summarize_traces(
    plot: &PlotData,
    elapsed_ms: f64,
    chips: ChipStates,
) -> SimulationSummaryPayload {
    let shown: Vec<_> = plot
        .traces
        .iter()
        .filter(|tr| !is_internal_trace_name(&tr.name))
        .collect();
    let traces = map_waveforms(&shown, plot.x.len(), |tr| {
        let ys = tr.values.as_real();
        let meas = if ys.len() >= 2 {
            measure_waveform(&plot.x, &ys).ok()
        } else {
            None
        };
        let (min_f, max_f, rms_f, vpp_f) = meas.as_ref().map_or_else(
            || {
                let v = ys.first().copied().unwrap_or(0.0);
                let s = format_engineering(v, tr.unit);
                (s.clone(), s.clone(), s, "0".to_string())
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
        TraceSummary {
            name: tr.name.clone(),
            unit_symbol: tr.unit.symbol().to_string(),
            is_complex: matches!(tr.values, TraceValues::Complex(_)),
            point_count: tr.values.len(),
            measurements: meas,
            min_formatted: min_f,
            max_formatted: max_f,
            rms_formatted: rms_f,
            vpp_formatted: vpp_f,
        }
    });

    SimulationSummaryPayload {
        plot_name: plot.plot_name.clone(),
        is_complex: plot.is_complex,
        x_name: plot.x_name.clone(),
        x_unit: plot.x_unit.symbol().to_string(),
        x_min: plot.x.first().copied().unwrap_or(0.0),
        x_max: plot.x.last().copied().unwrap_or(1.0),
        point_count: plot.x.len(),
        elapsed_ms,
        traces,
        report: None,
        chips,
        model_notes: Vec::new(),
        rails: Vec::new(),
        has_signal: true,
        limits: Vec::new(),
    }
}

/// Apply `f` to each item in order, each one reading waveforms of `points` samples. Shares the work
/// between the CPU cores when there is enough of it to be worth starting threads for.
fn map_waveforms<T: Sync, R: Send>(
    items: &[T],
    points: usize,
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    const WORTH_THREADS: usize = 1_000_000;
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    if threads < 2 || items.len().saturating_mul(points) < WORTH_THREADS {
        return items.iter().map(f).collect();
    }
    let share = items.len().div_ceil(threads);
    std::thread::scope(|s| {
        let running: Vec<_> = items
            .chunks(share)
            .map(|part| s.spawn(|| part.iter().map(&f).collect::<Vec<R>>()))
            .collect();
        running
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
            .collect()
    })
}

pub fn compute_readiness_summary(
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
    let headline = match blocking_comp_ids.len() {
        0 => format!("All {total_sim_components} part values are valid"),
        1 => "1 part has a value that can't be read".to_string(),
        n => format!("{n} parts have a value that can't be read"),
    };
    SimulationReadinessSummary {
        total_sim_components,
        mapped_components,
        missing_required,
        missing_optional,
        headline,
    }
}

pub fn build_time_frame(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demos::{demo_schematic_source, DEMOS};
    use std::path::Path;

    /// Instruments once simulated the file and ignored what had been changed on screen.
    #[test]
    fn instruments_start_from_the_circuit_on_screen() {
        let id = DEMOS[0].id;
        let source = demo_schematic_source(id).unwrap();
        let doc = probio_kicad::parse_kicad_sch_str(source, Path::new(id)).unwrap();
        let resistors: Vec<_> = doc
            .components
            .iter()
            .filter(|c| ComponentClass::classify(c) == ComponentClass::Resistor)
            .map(|c| c.id)
            .collect();
        let (edited, opened) = (resistors[0], resistors[resistors.len() - 1]);
        let rt = DesktopRuntime {
            doc: Some(doc),
            last_value_overrides: HashMap::from([(edited.0, "123k".to_string())]),
            last_faults: HashMap::from([(opened.0, "OPEN".to_string())]),
            switch_states: HashMap::from([(7, true)]),
            libraries: vec![Arc::new(Library::read("x.lib", ".model X D").unwrap())],
            ..DesktopRuntime::default()
        };
        let (doc, opts) = rt.bench().unwrap();
        let part = doc.components.iter().find(|c| c.id == edited).unwrap();
        assert_eq!(part.value, "123k");
        assert!(matches!(
            opts.virtual_bench[..],
            [VirtualBenchElement::Fault { component, mode: FaultMode::Open }] if component == opened
        ));
        assert_eq!(opts.switch_states.get(&ComponentId(7)), Some(&true));
        assert!(opts.libraries[0].has("X"));
    }

    /// What is on the screen in KiCad counts, saved or not, and its own order of lines doesn't.
    #[test]
    fn an_open_board_is_taken_over_until_it_is_closed() {
        let dir = std::env::temp_dir().join(format!("pb-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let line = |y: i32, w: f64| {
            format!("(segment (start 0 {y}) (end 9 {y}) (width {w}) (layer \"F.Cu\") (net 1) (uuid \"t{y}\"))")
        };
        let text = |body: &str| {
            format!("(kicad_pcb (layers (0 \"F.Cu\" signal) (2 \"B.Cu\" signal)) (net 0 \"\") (net 1 \"A\") {body})")
        };
        let saved = text(&(line(1, 0.2) + &line(2, 0.2)));
        let sorted = text(&(line(2, 0.2) + "\n" + &line(1, 0.2)));
        let wider = text(&(line(1, 0.2) + &line(2, 0.6)));
        std::fs::write(dir.join("b.kicad_pcb"), &saved).unwrap();
        let rt = Mutex::new(DesktopRuntime {
            current_path: Some(dir.join("b.kicad_sch")),
            ..DesktopRuntime::default()
        });
        let widest = || {
            let copper = board_facts(&rt).copper.unwrap();
            let unsaved = rt.lock().unwrap().board_file.as_ref().unwrap().is_unsaved();
            let widths = copper.layout.tracks.iter().map(|t| t.width);
            (widths.fold(0.0, f64::max), unsaved)
        };
        let look = |text: Option<&str>| adopt_live_board(&rt, text).unwrap();
        assert_eq!((look(Some(&saved)), widest()), (false, (0.2, false)));
        assert_eq!((look(Some(&sorted)), widest()), (false, (0.2, false)));
        assert_eq!((look(Some(&wider)), widest()), (true, (0.6, true)));
        assert!(!look(Some(&wider)), "nothing new");
        // Undone there, and done again.
        assert_eq!((look(Some(&sorted)), widest()), (true, (0.2, false)));
        assert_eq!((look(Some(&wider)), widest()), (true, (0.6, true)));
        // Closed without saving.
        assert_eq!((look(None), widest()), (true, (0.2, false)));
        assert!(!look(None));
        // Saved: the file has it now, and KiCad says the same.
        look(Some(&wider));
        std::fs::write(dir.join("b.kicad_pcb"), &wider).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        let file = std::fs::File::options()
            .write(true)
            .open(dir.join("b.kicad_pcb"))
            .unwrap();
        file.set_modified(later).unwrap();
        assert_eq!((look(Some(&wider)), widest()), (false, (0.6, false)));
        // A board that can't be read changes nothing.
        assert!(adopt_live_board(&rt, Some("(kicad_pcb")).is_err());
        assert_eq!(widest(), (0.6, false));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
#[cfg(test)]
mod summary_tests {
    use super::{map_waveforms, summarize_plot, summarize_traces};
    use probio_core::signal::{PlotData, Trace, TraceValues};
    use probio_core::{TraceId, Unit};
    use std::collections::HashMap;

    #[test]
    fn sharing_work_between_cores_keeps_the_order() {
        let items: Vec<usize> = (0..101).collect();
        let expected: Vec<usize> = items.iter().map(|i| i * 3).collect();
        for points in [1, 1_000_000] {
            assert_eq!(map_waveforms(&items, points, |i| i * 3), expected);
        }
        assert!(map_waveforms(&[] as &[usize], 1_000_000, |i| *i).is_empty());
    }

    #[test]
    fn a_live_update_has_the_same_readings_but_no_report() {
        let x: Vec<f64> = (0..200).map(|i| f64::from(i) * 1e-6).collect();
        let plot = PlotData {
            title: String::new(),
            plot_name: "tran1".to_string(),
            is_complex: false,
            x_name: "time".to_string(),
            x_unit: Unit::Second,
            traces: vec![Trace {
                id: TraceId(0),
                name: "out".to_string(),
                unit: Unit::Volt,
                values: TraceValues::Real(x.iter().map(|t| (t * 1e5).sin()).collect()),
            }],
            x,
        };
        let doc = probio_kicad::parse_kicad_sch_str(
            "(kicad_sch (version 20231120) (lib_symbols))",
            std::path::Path::new("empty.kicad_sch"),
        )
        .expect("empty sheet");
        let deck = "* deck".to_string();
        let full = summarize_plot(
            &doc,
            &plot,
            &HashMap::new(),
            1.0,
            deck,
            String::new(),
            probio_mcu::ChipStates::default(),
            &super::RunSetup {
                model_notes: &[],
                rails: &[],
                has_signal: true,
                edits: &HashMap::new(),
                mcu_specs: &[],
                facts: &super::BoardFacts::default(),
            },
        );
        let full = serde_json::to_value(full).expect("json");
        let live = serde_json::to_value(summarize_traces(
            &plot,
            1.0,
            probio_mcu::ChipStates::default(),
        ))
        .expect("json");
        assert_eq!(live["traces"], full["traces"]);
        // The window reads the report's fields from the top level, and merges updates over them.
        assert_eq!(full["spice_deck"], "* deck");
        for key in [
            "fft",
            "soa",
            "lint_findings",
            "verdict",
            "coverage",
            "supplies",
            "copper",
            "spice_deck",
            "console_log",
        ] {
            assert!(full.get(key).is_some(), "{key} missing from a full result");
            assert!(
                live.get(key).is_none(),
                "{key} would overwrite the last report"
            );
        }
    }
}
