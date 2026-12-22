//! Headless MVU (Model-View-Update) state store, unified `Command` bus, and `Effect`
//! descriptors shared across `probio-desktop`, `probio-cli`, shortcuts, and `⌘K`.

use probio_core::{ComponentId, NetId};
use probio_sim::{AnalysisKind, FaultMode};

/// Granular dirty flags enabling 2-layer rendering (0% idle CPU; < 0.5 ms overlay redraw).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirtyFlags {
    pub static_schematic: bool,
    pub dynamic_overlay: bool,
    pub waveforms: bool,
    pub inspector: bool,
}

/// Single source of truth for workbench interaction state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppState {
    pub selected_component: Option<ComponentId>,
    pub hovered_component: Option<ComponentId>,
    pub hovered_net: Option<NetId>,
    pub probed_nets: Vec<NetId>,
    pub playhead_index: usize,
    pub reduced_motion: bool,
    pub dirty: DirtyFlags,
}

/// Unified typed commands dispatched from toolbar, shortcuts, `⌘K`, context menus, or KiCad IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    SelectComponent(Option<ComponentId>),
    HoverComponent(Option<ComponentId>),
    HoverNet(Option<NetId>),
    ToggleProbeNet(NetId),
    ScrubPlayhead(usize),
    SetFault {
        component: ComponentId,
        mode: FaultMode,
    },
    RunSimulation(AnalysisKind),
    SetReducedMotion(bool),
    ClearDirty,
}

/// Explicit side-effect descriptions executed by the imperative shell / adapters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    StartSimulation(AnalysisKind),
    NotifyKicadHighlight(ComponentId),
}

/// Pure deterministic state transition function.
pub fn reduce(state: &mut AppState, cmd: Command) -> Vec<Effect> {
    let mut effects = Vec::new();
    match cmd {
        Command::SelectComponent(comp) => {
            if state.selected_component != comp {
                state.selected_component = comp;
                state.dirty.dynamic_overlay = true;
                state.dirty.inspector = true;
                if let Some(id) = comp {
                    effects.push(Effect::NotifyKicadHighlight(id));
                }
            }
        }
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
        Command::ScrubPlayhead(idx) => {
            if state.playhead_index != idx {
                state.playhead_index = idx;
                state.dirty.dynamic_overlay = true;
            }
        }
        Command::SetFault { .. } => {
            state.dirty.static_schematic = true;
            state.dirty.inspector = true;
        }
        Command::RunSimulation(kind) => {
            effects.push(Effect::StartSimulation(kind));
        }
        Command::SetReducedMotion(enabled) => {
            state.reduced_motion = enabled;
        }
        Command::ClearDirty => {
            state.dirty = DirtyFlags::default();
        }
    }
    effects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_only_dirties_dynamic_overlay_not_static_schematic() {
        let mut state = AppState::default();
        let effects = reduce(&mut state, Command::HoverNet(Some(NetId(7))));
        assert!(effects.is_empty());
        assert!(state.dirty.dynamic_overlay);
        assert!(!state.dirty.static_schematic);
        assert!(!state.dirty.waveforms);
    }

    #[test]
    fn toggle_probe_adds_and_removes_net() {
        let mut state = AppState::default();
        reduce(&mut state, Command::ToggleProbeNet(NetId(3)));
        assert_eq!(state.probed_nets, vec![NetId(3)]);
        reduce(&mut state, Command::ToggleProbeNet(NetId(3)));
        assert!(state.probed_nets.is_empty());
    }
}
