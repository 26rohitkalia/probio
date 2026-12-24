//! Headless MVU (Model-View-Update) state store, unified `Command` bus, `Effect` descriptors,
//! 9-level `Esc` peel stack, 400 ms coalesced Undo/Redo with baseline-aware dirty evaluation,
//! DAW `S`/`M` trace mask restore, 2-track `CoordinateSpine`, Zoom History stack, external
//! reload buffering, and memoized `f32` plot vertex selectors (`SRS §3.5–§3.9`, `ADR-0001`).

pub mod changes;
pub mod share;
pub mod substitute;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use probio_core::signal::decimate_envelope_window;
use probio_core::{ComponentId, NetId, TraceId};
use probio_sim::{AnalysisKind, FaultMode};
use serde::{Deserialize, Serialize};

/// Granular dirty flags enabling 2-layer Canvas2D rendering (`0%` idle CPU; `< 0.5 ms` overlay).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirtyFlags {
    pub static_schematic: bool,
    pub dynamic_overlay: bool,
    pub waveforms: bool,
    pub inspector: bool,
}

/// Active canvas interaction tool (`SRS §3.5`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CanvasMode {
    #[default]
    Select,
    Probe,
    MeasureRuler,
    WipeCurtain,
}

/// `Plane 4` modal gate (never stacks more than 1 gate at a time).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModalGate {
    CommandPalette,
    KicadDiffGate,
    PreflightParameterGate,
    Settings,
    ShortcutSheet,
}

/// `Plane 3` transient popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PopoverKind {
    ContextMenu,
    RadialWheel,
    ModelPicker,
    ExpressionBuilder,
}

/// Manual-armed Live Interactive Bench lifecycle (`FR-SIM-14`, zero auto-spin).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveBenchState {
    #[default]
    Stopped,
    Running,
    Frozen,
}

/// Active panel in the Canvas-First `42px` Vertical Mode Rail (`SRS §3.1`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RailPanel {
    #[default]
    Review,
    Probes,
    Tune,
    Runs,
    Calculators,
}

/// Single-Focus Component Card progression (`SRS §3.3`: `Hover → Locked → InlineKnob`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FocusCardState {
    #[default]
    Hidden,
    Hover(ComponentId),
    Locked(ComponentId),
    InlineKnob(ComponentId),
}

/// 2-Track Coordinate Spine (`SRS §3.4`):
/// Track 1 (Live Playhead) syncs Schematic Bias/Flow + Scope + `B–H`;
/// Track 2 (`A`/`B` Cursors) stays stationary during hover/scrub for stable delta measurements.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CoordinateSpine {
    pub playhead_index: usize,
    pub playhead_x: f64,
    pub cursor_a_x: Option<f64>,
    pub cursor_b_x: Option<f64>,
}

/// Viewport zoom rectangle for `[` Zoom History stack.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ZoomRect {
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
}

/// One reversible edit entry in the universal MVU Undo/Redo stack (`SRS §3.5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoEntry {
    pub label: String,
    pub timestamp_ms: u64,
    pub component: ComponentId,
    pub prev_value: Option<String>,
    pub next_value: Option<String>,
}

/// Single source of truth for all Probium UI interaction state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppState {
    // Selection & hover
    pub selected_components: Vec<ComponentId>,
    pub hovered_component: Option<ComponentId>,
    pub hovered_net: Option<NetId>,

    // Probing, bypass faults & user-pinned on-schematic telemetry callouts (<= 6)
    pub probed_nets: Vec<NetId>,
    pub faults: BTreeMap<ComponentId, FaultMode>,
    pub pinned_callouts: Vec<ComponentId>,
    pub spotlight_component: Option<ComponentId>,

    // Manual-armed Live Bench & Canvas-First Mode Rail (`SRS v2.3.0`)
    pub live_bench: LiveBenchState,
    pub active_rail_panel: RailPanel,
    pub rail_drawer_open: bool,

    // Baseline vs local un-synced KiCad overrides (amber `●` indicator)
    pub kicad_baseline_values: BTreeMap<ComponentId, String>,
    pub local_overrides: BTreeMap<ComponentId, String>,
    pub orphaned_uuids: Vec<String>,

    // DAW Solo / Mute trace state
    pub muted_traces: BTreeSet<TraceId>,
    pub solo_trace: Option<TraceId>,
    pub pre_solo_mute_mask: Option<BTreeSet<TraceId>>,
    pub isolated_trace: Option<TraceId>,

    // 2-Track Coordinate Spine & Zoom History
    pub spine: CoordinateSpine,
    pub zoom_stack: Vec<ZoomRect>,

    // Layered UI planes (for canonical 9-level Esc peel stack)
    pub active_gesture: Option<String>,
    pub inline_edit_component: Option<ComponentId>,
    pub modal_gate: Option<ModalGate>,
    pub popover: Option<PopoverKind>,
    pub find_bar_open: bool,
    pub focus_card: FocusCardState,
    pub canvas_mode: CanvasMode,
    pub maximized_scope_pane: Option<usize>,

    // Layout & accessibility
    pub split_view_active: bool,
    pub active_tab: String,
    pub bias_map_overlay: bool,
    pub signal_flow_overlay: bool,
    pub reduced_motion: bool,
    pub high_contrast: bool,

    // Concurrency & external KiCad save buffering (`SRS §3.9`)
    pub pointer_is_down: bool,
    pub pending_external_reload: bool,

    // Universal Undo/Redo (400 ms coalescing)
    pub undo_stack: Vec<UndoEntry>,
    pub redo_stack: Vec<UndoEntry>,
    pub status_message: String,

    pub dirty: DirtyFlags,
}

impl AppState {
    /// Returns the primary selected component (if any).
    #[must_use]
    pub fn primary_selected(&self) -> Option<ComponentId> {
        self.selected_components.first().copied()
    }

    /// Returns whether a component has an un-synced local override different from KiCad's baseline.
    #[must_use]
    pub fn is_unsynced(&self, id: ComponentId) -> bool {
        self.local_overrides.contains_key(&id)
    }

    /// Number of components with un-synced local edits ready for the KiCad Diff & Sync Gate.
    #[must_use]
    pub fn unsynced_count(&self) -> usize {
        self.local_overrides.len()
    }

    /// Effective value of a component (`local_override` if edited, else KiCad baseline).
    #[must_use]
    pub fn effective_value(&self, id: ComponentId) -> Option<&str> {
        self.local_overrides
            .get(&id)
            .or_else(|| self.kicad_baseline_values.get(&id))
            .map(String::as_str)
    }

    /// True if multiple selected components have differing effective values (`(Mixed)` display).
    #[must_use]
    pub fn selection_has_mixed_values(&self) -> bool {
        if self.selected_components.len() < 2 {
            return false;
        }
        let first = self.effective_value(self.selected_components[0]);
        self.selected_components
            .iter()
            .skip(1)
            .any(|&id| self.effective_value(id) != first)
    }

    /// True if a trace should currently be rendered (accounting for DAW Solo + Mute).
    #[must_use]
    pub fn is_trace_visible(&self, id: TraceId) -> bool {
        if let Some(solo) = self.solo_trace {
            solo == id
        } else {
            !self.muted_traces.contains(&id)
        }
    }
}

/// Unified typed commands dispatched from toolbar, shortcuts, `⌘K`, context menus, or KiCad IPC.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    LoadBaselines(HashMap<ComponentId, String>),
    SelectComponent {
        component: Option<ComponentId>,
        additive: bool,
    },
    HoverComponent(Option<ComponentId>),
    HoverNet(Option<NetId>),
    ToggleProbeNet(NetId),
    DeleteSelected,
    EditComponentValue {
        component: ComponentId,
        new_value: String,
        timestamp_ms: u64,
        coalesce: bool,
    },
    BulkEditSelectedValue {
        new_value: String,
        timestamp_ms: u64,
    },
    Undo,
    Redo,
    SetFault {
        component: ComponentId,
        mode: FaultMode,
    },
    /// Non-destructive Component Bypass (`⌘⇧D`, `FR-SIM-15`): cycles `Normal → Open → Short → Normal`.
    CycleComponentBypass {
        component: ComponentId,
    },
    /// Toggle a user-pinned compact on-schematic telemetry callout (strictly capped at 6).
    TogglePinCallout(ComponentId),
    /// Spotlight a component (`180 ms` camera glide + `20%` ambient dim).
    SpotlightComponent(Option<ComponentId>),
    /// Manual-armed Live Bench controls (`FR-SIM-14`: Start → Freeze/Resume → Stop).
    StartLiveBench,
    FreezeLiveBench,
    StopLiveBench,
    /// Switch or toggle the slim `42px` vertical mode rail drawer (`SRS §3.1`).
    SelectRailPanel(RailPanel),
    ScrubPlayhead {
        index: usize,
        x: f64,
    },
    SetCursorA(Option<f64>),
    SetCursorB(Option<f64>),
    ToggleMuteTrace(TraceId),
    ToggleSoloTrace(TraceId, Vec<TraceId>),
    IsolateTrace(Option<TraceId>),
    PushZoom(ZoomRect),
    PopZoom,
    SetCanvasMode(CanvasMode),
    OpenModal(ModalGate),
    OpenPopover(PopoverKind),
    SetFindBar(bool),
    SetFocusCard(FocusCardState),
    SetInlineEdit(Option<ComponentId>),
    BeginGesture(String),
    CancelGesture,
    ToggleMaximizeScopePane(usize),
    ToggleSplitView,
    ToggleBiasMap,
    ToggleSignalFlow,
    /// Canonical 9-Level `Esc` Peel Stack (`SRS §3.5`), strictly guarded by `!is_composing`.
    Escape {
        is_composing: bool,
    },
    PointerDown,
    PointerUp,
    ExternalKicadFileChanged,
    MarkOrphanedUuids(Vec<String>),
    RunSimulation(AnalysisKind),
    SetReducedMotion(bool),
    SetHighContrast(bool),
    ClearDirty,
}

/// Explicit side-effect descriptions executed by the imperative shell / Tauri / CLI adapters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    StartSimulation(AnalysisKind),
    StartLiveBenchSession,
    StopSimulationOrLive,
    WarmAlterParam {
        component: ComponentId,
        new_value: String,
    },
    NotifyKicadHighlight(ComponentId),
    ReloadSchematicFromDisk,
}

/// Pure deterministic MVU state transition function (`ADR-0001`).
pub fn reduce(state: &mut AppState, cmd: Command) -> Vec<Effect> {
    let mut effects = Vec::new();
    match cmd {
        Command::LoadBaselines(map) => {
            state.kicad_baseline_values = map.into_iter().collect();
            // Prune any local overrides that now match the freshly loaded KiCad baseline
            let matching: Vec<ComponentId> = state
                .local_overrides
                .iter()
                .filter(|(k, v)| state.kicad_baseline_values.get(k) == Some(*v))
                .map(|(k, _)| *k)
                .collect();
            for k in matching {
                state.local_overrides.remove(&k);
            }
            state.dirty.static_schematic = true;
            state.dirty.inspector = true;
        }
        Command::SelectComponent {
            component,
            additive,
        } => match component {
            None => {
                if !state.selected_components.is_empty() {
                    state.selected_components.clear();
                    state.dirty.dynamic_overlay = true;
                    state.dirty.inspector = true;
                }
            }
            Some(id) => {
                if additive {
                    if let Some(pos) = state.selected_components.iter().position(|c| *c == id) {
                        state.selected_components.remove(pos);
                    } else {
                        state.selected_components.push(id);
                    }
                } else {
                    state.selected_components = vec![id];
                }
                state.dirty.dynamic_overlay = true;
                state.dirty.inspector = true;
                effects.push(Effect::NotifyKicadHighlight(id));
            }
        },
        Command::HoverComponent(comp) => {
            if state.hovered_component != comp {
                state.hovered_component = comp;
                state.dirty.dynamic_overlay = true;
            }
        }
        Command::HoverNet(net) => {
            if state.hovered_net != net {
                state.hovered_net = net;
                state.dirty.dynamic_overlay = true;
            }
        }
        Command::ToggleProbeNet(net) => {
            if let Some(pos) = state.probed_nets.iter().position(|n| *n == net) {
                state.probed_nets.remove(pos);
            } else {
                state.probed_nets.push(net);
            }
            state.dirty.dynamic_overlay = true;
            state.dirty.waveforms = true;
        }
        Command::DeleteSelected => {
            // Backspace/Delete deletes selected faults/probes — NEVER pops zoom (`SRS §3.5`)!
            let selected = state.selected_components.clone();
            let mut changed = false;
            for cid in selected {
                if state.faults.remove(&cid).is_some() {
                    changed = true;
                }
            }
            if !changed {
                if let Some(net) = state.hovered_net {
                    if let Some(pos) = state.probed_nets.iter().position(|n| *n == net) {
                        state.probed_nets.remove(pos);
                        changed = true;
                    }
                }
            }
            if changed {
                state.dirty.static_schematic = true;
                state.dirty.dynamic_overlay = true;
                state.dirty.waveforms = true;
                state.dirty.inspector = true;
            }
        }
        Command::EditComponentValue {
            component,
            new_value,
            timestamp_ms,
            coalesce,
        } => {
            apply_component_value_edit(state, component, &new_value, timestamp_ms, coalesce);
            effects.push(Effect::WarmAlterParam {
                component,
                new_value,
            });
        }
        Command::BulkEditSelectedValue {
            new_value,
            timestamp_ms,
        } => {
            let targets = state.selected_components.clone();
            for cid in targets {
                apply_component_value_edit(state, cid, &new_value, timestamp_ms, false);
                effects.push(Effect::WarmAlterParam {
                    component: cid,
                    new_value: new_value.clone(),
                });
            }
        }
        Command::Undo => {
            if let Some(entry) = state.undo_stack.pop() {
                restore_override_against_baseline(
                    state,
                    entry.component,
                    entry.prev_value.as_deref(),
                );
                state.status_message = format!("Undid: {}", entry.label);
                state.redo_stack.push(entry);
                state.dirty.static_schematic = true;
                state.dirty.inspector = true;
                state.dirty.waveforms = true;
            }
        }
        Command::Redo => {
            if let Some(entry) = state.redo_stack.pop() {
                restore_override_against_baseline(
                    state,
                    entry.component,
                    entry.next_value.as_deref(),
                );
                state.status_message = format!("Redid: {}", entry.label);
                state.undo_stack.push(entry);
                state.dirty.static_schematic = true;
                state.dirty.inspector = true;
                state.dirty.waveforms = true;
            }
        }
        Command::SetFault { component, mode } => {
            if mode == FaultMode::Normal {
                state.faults.remove(&component);
            } else {
                state.faults.insert(component, mode);
            }
            state.dirty.static_schematic = true;
            state.dirty.inspector = true;
        }
        Command::CycleComponentBypass { component } => {
            let next = match state
                .faults
                .get(&component)
                .copied()
                .unwrap_or(FaultMode::Normal)
            {
                FaultMode::Normal => FaultMode::Open,
                FaultMode::Open => FaultMode::Short,
                FaultMode::Short => FaultMode::Normal,
            };
            if next == FaultMode::Normal {
                state.faults.remove(&component);
            } else {
                state.faults.insert(component, next);
            }
            state.status_message = format!("Bypass #{} → {next:?}", component.0);
            state.dirty.static_schematic = true;
            state.dirty.dynamic_overlay = true;
            state.dirty.inspector = true;
        }
        Command::TogglePinCallout(cid) => {
            if let Some(pos) = state.pinned_callouts.iter().position(|c| *c == cid) {
                state.pinned_callouts.remove(pos);
            } else {
                if state.pinned_callouts.len() >= 6 {
                    state.pinned_callouts.remove(0);
                }
                state.pinned_callouts.push(cid);
            }
            state.dirty.dynamic_overlay = true;
        }
        Command::SpotlightComponent(cid) => {
            state.spotlight_component = cid;
            if let Some(id) = cid {
                state.selected_components = vec![id];
                state.dirty.inspector = true;
            }
            state.dirty.dynamic_overlay = true;
        }
        Command::StartLiveBench => {
            state.live_bench = LiveBenchState::Running;
            state.dirty.dynamic_overlay = true;
            effects.push(Effect::StartLiveBenchSession);
        }
        Command::FreezeLiveBench => {
            match state.live_bench {
                LiveBenchState::Running => state.live_bench = LiveBenchState::Frozen,
                LiveBenchState::Frozen => {
                    state.live_bench = LiveBenchState::Running;
                    effects.push(Effect::StartLiveBenchSession);
                }
                LiveBenchState::Stopped => {}
            }
            state.dirty.dynamic_overlay = true;
        }
        Command::StopLiveBench => {
            if state.live_bench != LiveBenchState::Stopped {
                state.live_bench = LiveBenchState::Stopped;
                state.dirty.dynamic_overlay = true;
                effects.push(Effect::StopSimulationOrLive);
            }
        }
        Command::SelectRailPanel(panel) => {
            if state.rail_drawer_open && state.active_rail_panel == panel {
                state.rail_drawer_open = false;
            } else {
                state.active_rail_panel = panel;
                state.rail_drawer_open = true;
            }
        }
        Command::ScrubPlayhead { index, x } => {
            // Track 1 updates without disturbing Track 2 (`cursor_a_x` / `cursor_b_x`)
            if state.spine.playhead_index != index || (state.spine.playhead_x - x).abs() > 1e-18 {
                state.spine.playhead_index = index;
                state.spine.playhead_x = x;
                state.dirty.dynamic_overlay = true;
            }
        }
        Command::SetCursorA(x) => {
            state.spine.cursor_a_x = x;
            state.dirty.dynamic_overlay = true;
        }
        Command::SetCursorB(x) => {
            state.spine.cursor_b_x = x;
            state.dirty.dynamic_overlay = true;
        }
        Command::ToggleMuteTrace(tid) => {
            if !state.muted_traces.remove(&tid) {
                state.muted_traces.insert(tid);
            }
            state.dirty.waveforms = true;
        }
        Command::ToggleSoloTrace(tid, all_traces) => {
            if state.solo_trace == Some(tid) {
                // Un-solo restores exact pre-solo mute mask (`SRS §3.5`)!
                state.solo_trace = None;
                if let Some(mask) = state.pre_solo_mute_mask.take() {
                    state.muted_traces = mask;
                }
            } else {
                if state.solo_trace.is_none() {
                    state.pre_solo_mute_mask = Some(state.muted_traces.clone());
                }
                state.solo_trace = Some(tid);
                state.muted_traces = all_traces.into_iter().filter(|&t| t != tid).collect();
            }
            state.dirty.waveforms = true;
        }
        Command::IsolateTrace(tid) => {
            if state.isolated_trace != tid {
                state.isolated_trace = tid;
                state.dirty.dynamic_overlay = true;
            }
        }
        Command::PushZoom(rect) => {
            if state.zoom_stack.len() >= 32 {
                state.zoom_stack.remove(0);
            }
            state.zoom_stack.push(rect);
            state.dirty.waveforms = true;
        }
        Command::PopZoom => {
            if state.zoom_stack.pop().is_some() {
                state.dirty.waveforms = true;
            }
        }
        Command::SetCanvasMode(mode) => {
            state.canvas_mode = mode;
            state.dirty.dynamic_overlay = true;
        }
        Command::OpenModal(gate) => {
            state.modal_gate = Some(gate);
        }
        Command::OpenPopover(pop) => {
            state.popover = Some(pop);
        }
        Command::SetFindBar(open) => {
            state.find_bar_open = open;
        }
        Command::SetFocusCard(card) => {
            state.focus_card = card;
            state.dirty.dynamic_overlay = true;
        }
        Command::SetInlineEdit(comp) => {
            state.inline_edit_component = comp;
        }
        Command::BeginGesture(name) => {
            state.active_gesture = Some(name);
            state.dirty.dynamic_overlay = true;
        }
        Command::CancelGesture => {
            // Zero ghost artifacts or Undo entries (`SRS §3.5`)
            state.active_gesture = None;
            state.pointer_is_down = false;
            state.dirty.dynamic_overlay = true;
        }
        Command::ToggleMaximizeScopePane(idx) => {
            if state.maximized_scope_pane == Some(idx) {
                state.maximized_scope_pane = None;
            } else {
                state.maximized_scope_pane = Some(idx);
            }
            state.dirty.waveforms = true;
        }
        Command::ToggleSplitView => {
            state.split_view_active = !state.split_view_active;
            state.dirty.static_schematic = true;
            state.dirty.waveforms = true;
        }
        Command::ToggleBiasMap => {
            state.bias_map_overlay = !state.bias_map_overlay;
            state.dirty.dynamic_overlay = true;
        }
        Command::ToggleSignalFlow => {
            state.signal_flow_overlay = !state.signal_flow_overlay;
            state.dirty.dynamic_overlay = true;
        }
        Command::Escape { is_composing } => {
            if !is_composing {
                peel_one_escape_level(state);
            }
        }
        Command::PointerDown => {
            state.pointer_is_down = true;
        }
        Command::PointerUp => {
            state.pointer_is_down = false;
            if state.pending_external_reload {
                state.pending_external_reload = false;
                effects.push(Effect::ReloadSchematicFromDisk);
            }
        }
        Command::ExternalKicadFileChanged => {
            if state.pointer_is_down {
                // Buffer external KiCad saves while user is mid-drag (`SRS §3.9`)
                state.pending_external_reload = true;
            } else {
                effects.push(Effect::ReloadSchematicFromDisk);
            }
        }
        Command::MarkOrphanedUuids(uuids) => {
            state.orphaned_uuids = uuids;
            state.dirty.inspector = true;
        }
        Command::RunSimulation(kind) => {
            effects.push(Effect::StartSimulation(kind));
        }
        Command::SetReducedMotion(enabled) => {
            state.reduced_motion = enabled;
        }
        Command::SetHighContrast(enabled) => {
            state.high_contrast = enabled;
            state.dirty.static_schematic = true;
            state.dirty.waveforms = true;
        }
        Command::ClearDirty => {
            state.dirty = DirtyFlags::default();
        }
    }
    effects
}

fn apply_component_value_edit(
    state: &mut AppState,
    component: ComponentId,
    new_value: &str,
    timestamp_ms: u64,
    coalesce: bool,
) {
    let prev = state.effective_value(component).map(str::to_string);
    if prev.as_deref() == Some(new_value) {
        return;
    }

    restore_override_against_baseline(state, component, Some(new_value));
    state.redo_stack.clear();

    let can_coalesce = coalesce
        && state.undo_stack.last().is_some_and(|last| {
            last.component == component && timestamp_ms.saturating_sub(last.timestamp_ms) <= 400
        });

    if can_coalesce {
        if let Some(last) = state.undo_stack.last_mut() {
            last.next_value = Some(new_value.to_string());
            last.timestamp_ms = timestamp_ms;
            last.label = format!("Tune #{} → {new_value}", component.0);
        }
    } else {
        state.undo_stack.push(UndoEntry {
            label: format!("Edit #{} → {new_value}", component.0),
            timestamp_ms,
            component,
            prev_value: prev,
            next_value: Some(new_value.to_string()),
        });
    }

    state.dirty.static_schematic = true;
    state.dirty.inspector = true;
    state.dirty.waveforms = true;
}

fn restore_override_against_baseline(
    state: &mut AppState,
    component: ComponentId,
    target_val: Option<&str>,
) {
    let baseline = state
        .kicad_baseline_values
        .get(&component)
        .map(String::as_str);
    match target_val {
        Some(v) if baseline == Some(v) => {
            // Reverted cleanly to KiCad baseline -> clear amber unsynced dot!
            state.local_overrides.remove(&component);
        }
        Some(v) => {
            state.local_overrides.insert(component, v.to_string());
        }
        None => {
            state.local_overrides.remove(&component);
        }
    }
}

/// Strictly peels ONE level per `Esc` press (`SRS §3.5`, Levels 1–9).
fn peel_one_escape_level(state: &mut AppState) {
    // 1. Abort active drag / hold gesture
    if state.active_gesture.take().is_some() {
        state.pointer_is_down = false;
        state.dirty.dynamic_overlay = true;
        return;
    }
    // 2. Revert & exit active inline editor
    if state.inline_edit_component.take().is_some() {
        state.dirty.dynamic_overlay = true;
        return;
    }
    // 3. Close Plane 4 Modal Gate
    if state.modal_gate.take().is_some() {
        return;
    }
    // 4. Close Plane 3 Popover / Context Menu / Radial Wheel
    if state.popover.take().is_some() {
        return;
    }
    // 5. Close ⌘F Floating Find Bar
    if state.find_bar_open {
        state.find_bar_open = false;
        return;
    }
    // 6. Collapse Focus Card ONE stage (`InlineKnob → Locked → Hidden`)
    match state.focus_card {
        FocusCardState::InlineKnob(cid) => {
            state.focus_card = FocusCardState::Locked(cid);
            state.dirty.dynamic_overlay = true;
            return;
        }
        FocusCardState::Locked(_) | FocusCardState::Hover(_) => {
            state.focus_card = FocusCardState::Hidden;
            state.dirty.dynamic_overlay = true;
            return;
        }
        FocusCardState::Hidden => {}
    }
    // 7. Exit active transient canvas mode (`Probe / Ruler / WipeCurtain → Select`)
    if state.canvas_mode != CanvasMode::Select {
        state.canvas_mode = CanvasMode::Select;
        state.dirty.dynamic_overlay = true;
        return;
    }
    // 8. Restore `⇧+Z` single-pane Scope maximize
    if state.maximized_scope_pane.take().is_some() {
        state.dirty.waveforms = true;
        return;
    }
    // 9. Clear active selection / spotlight / trace isolation
    if !state.selected_components.is_empty()
        || state.isolated_trace.is_some()
        || state.spotlight_component.is_some()
    {
        state.selected_components.clear();
        state.isolated_trace = None;
        state.spotlight_component = None;
        state.dirty.dynamic_overlay = true;
        state.dirty.inspector = true;
    }
}

/// Memoized display-layer plot vertex selector (`NFR-ACC-01`):
/// Performs all window slicing, min/max glitch-preserving decimation, and axis projection
/// in `f64`, converting ONLY the final screen-pixel polyline `(x0, y0, x1, y1, ...)` to `f32`!
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::too_many_arguments)]
pub fn select_decimated_vertices_f32(
    x: &[f64],
    y: &[f64],
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
    width_px: f64,
    height_px: f64,
    max_buckets: usize,
) -> Vec<f32> {
    let buckets = decimate_envelope_window(x, y, x_min, x_max, max_buckets.max(8));
    let dx = (x_max - x_min).max(1e-18);
    let dy = (y_max - y_min).max(1e-18);
    let mut out = Vec::with_capacity(buckets.len() * 8);

    for b in buckets {
        if b.has_gap {
            out.push(f32::NAN);
            out.push(f32::NAN);
            continue;
        }
        let sx = (((b.x_min + b.x_max) * 0.5 - x_min) / dx) * width_px;
        let to_sy = |v: f64| height_px - ((v - y_min) / dy) * height_px;
        for v in [b.y_min, b.y_max] {
            if v.is_finite() {
                out.push(sx as f32);
                out.push(to_sy(v) as f32);
            } else {
                out.push(f32::NAN);
                out.push(f32::NAN);
            }
        }
    }
    out
}
