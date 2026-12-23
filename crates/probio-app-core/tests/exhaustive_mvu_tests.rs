//! Exhaustive headless MVU tests verifying every Probium UI interaction law (`SRS §3.5–§3.9`).

use std::collections::HashMap;

use probio_app_core::{
    reduce, select_decimated_vertices_f32, AppState, CanvasMode, Command, Effect, FocusCardState,
    ModalGate, PopoverKind, ZoomRect,
};
use probio_core::{ComponentId, NetId, TraceId};
use probio_sim::FaultMode;

#[test]
fn canonical_9_level_esc_peel_stack_peels_strictly_one_level_per_press_and_respects_ime() {
    let mut s = AppState::default();
    let c1 = ComponentId(1);

    // Populate ALL 9 levels simultaneously!
    reduce(
        &mut s,
        Command::SelectComponent {
            component: Some(c1),
            additive: false,
        },
    );
    reduce(&mut s, Command::IsolateTrace(Some(TraceId(0))));
    reduce(&mut s, Command::ToggleMaximizeScopePane(1));
    reduce(&mut s, Command::SetCanvasMode(CanvasMode::MeasureRuler));
    reduce(
        &mut s,
        Command::SetFocusCard(FocusCardState::InlineKnob(c1)),
    );
    reduce(&mut s, Command::SetFindBar(true));
    reduce(&mut s, Command::OpenPopover(PopoverKind::RadialWheel));
    reduce(&mut s, Command::OpenModal(ModalGate::CommandPalette));
    reduce(&mut s, Command::SetInlineEdit(Some(c1)));
    reduce(&mut s, Command::BeginGesture("drag_probe".to_string()));

    // IME composing guard: MUST peel ZERO levels while is_composing = true!
    reduce(&mut s, Command::Escape { is_composing: true });
    assert!(s.active_gesture.is_some());

    // Level 1: Abort active gesture
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert!(s.active_gesture.is_none());
    assert!(s.inline_edit_component.is_some());

    // Level 2: Exit inline editor
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert!(s.inline_edit_component.is_none());
    assert_eq!(s.modal_gate, Some(ModalGate::CommandPalette));

    // Level 3: Close Plane 4 Gate
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert!(s.modal_gate.is_none());
    assert_eq!(s.popover, Some(PopoverKind::RadialWheel));

    // Level 4: Close Plane 3 Popover
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert!(s.popover.is_none());
    assert!(s.find_bar_open);

    // Level 5: Close ⌘F Find Bar
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert!(!s.find_bar_open);
    assert_eq!(s.focus_card, FocusCardState::InlineKnob(c1));

    // Level 6a: Collapse Focus Card ONE stage (InlineKnob -> Locked)
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert_eq!(s.focus_card, FocusCardState::Locked(c1));

    // Level 6b: Collapse Focus Card (Locked -> Hidden)
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert_eq!(s.focus_card, FocusCardState::Hidden);
    assert_eq!(s.canvas_mode, CanvasMode::MeasureRuler);

    // Level 7: Exit transient canvas mode -> Select
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert_eq!(s.canvas_mode, CanvasMode::Select);
    assert_eq!(s.maximized_scope_pane, Some(1));

    // Level 8: Restore maximized Scope pane
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert!(s.maximized_scope_pane.is_none());
    assert!(!s.selected_components.is_empty());

    // Level 9: Clear selection & trace isolation
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert!(s.selected_components.is_empty());
    assert!(s.isolated_trace.is_none());
}

#[test]
fn undo_coalesces_400ms_and_re_evaluates_unsynced_dirty_state_against_kicad_baseline() {
    let mut s = AppState::default();
    let r1 = ComponentId(0);
    let mut base = HashMap::new();
    base.insert(r1, "10k".to_string());
    reduce(&mut s, Command::LoadBaselines(base));
    assert!(!s.is_unsynced(r1));

    // Rapid Bench Knob drag inside 400 ms coalesces into ONE undo entry
    reduce(
        &mut s,
        Command::EditComponentValue {
            component: r1,
            new_value: "11k".to_string(),
            timestamp_ms: 1000,
            coalesce: true,
        },
    );
    reduce(
        &mut s,
        Command::EditComponentValue {
            component: r1,
            new_value: "12k".to_string(),
            timestamp_ms: 1150,
            coalesce: true,
        },
    );
    reduce(
        &mut s,
        Command::EditComponentValue {
            component: r1,
            new_value: "15k".to_string(),
            timestamp_ms: 1300,
            coalesce: true,
        },
    );
    assert_eq!(s.undo_stack.len(), 1);
    assert!(s.is_unsynced(r1));
    assert_eq!(s.effective_value(r1), Some("15k"));

    // Undo restores baseline "10k" AND clears amber unsynced state!
    reduce(&mut s, Command::Undo);
    assert_eq!(s.effective_value(r1), Some("10k"));
    assert!(!s.is_unsynced(r1));
    assert!(s.status_message.starts_with("Undid:"));

    // Redo re-applies "15k" and marks unsynced again
    reduce(&mut s, Command::Redo);
    assert_eq!(s.effective_value(r1), Some("15k"));
    assert!(s.is_unsynced(r1));
}

#[test]
fn daw_solo_restores_exact_pre_solo_mute_mask_and_two_track_spine_is_independent() {
    let mut s = AppState::default();
    let all = vec![TraceId(0), TraceId(1), TraceId(2)];

    // User manually mutes trace 1
    reduce(&mut s, Command::ToggleMuteTrace(TraceId(1)));
    assert!(s.is_trace_visible(TraceId(0)));
    assert!(!s.is_trace_visible(TraceId(1)));
    assert!(s.is_trace_visible(TraceId(2)));

    // Solo trace 2 -> only trace 2 visible
    reduce(&mut s, Command::ToggleSoloTrace(TraceId(2), all.clone()));
    assert!(!s.is_trace_visible(TraceId(0)));
    assert!(!s.is_trace_visible(TraceId(1)));
    assert!(s.is_trace_visible(TraceId(2)));

    // Un-solo trace 2 -> exact pre-solo mask restored (trace 1 STILL muted, 0 & 2 visible!)
    reduce(&mut s, Command::ToggleSoloTrace(TraceId(2), all));
    assert!(s.is_trace_visible(TraceId(0)));
    assert!(!s.is_trace_visible(TraceId(1)));
    assert!(s.is_trace_visible(TraceId(2)));

    // 2-Track CoordinateSpine: scrubbing playhead never alters Cursor A/B
    reduce(&mut s, Command::SetCursorA(Some(1.0e-3)));
    reduce(&mut s, Command::SetCursorB(Some(2.5e-3)));
    reduce(
        &mut s,
        Command::ScrubPlayhead {
            index: 42,
            x: 0.7e-3,
        },
    );
    assert_eq!(s.spine.cursor_a_x, Some(1.0e-3));
    assert_eq!(s.spine.cursor_b_x, Some(2.5e-3));
    assert_eq!(s.spine.playhead_index, 42);
}

#[test]
fn pointer_buffers_external_reload_backspace_never_pops_zoom_and_selector_outputs_f32() {
    let mut s = AppState::default();
    let c1 = ComponentId(1);
    let c2 = ComponentId(2);

    // Multi-select mixed values detection
    let mut base = HashMap::new();
    base.insert(c1, "10k".to_string());
    base.insert(c2, "4.7k".to_string());
    reduce(&mut s, Command::LoadBaselines(base));
    reduce(
        &mut s,
        Command::SelectComponent {
            component: Some(c1),
            additive: false,
        },
    );
    reduce(
        &mut s,
        Command::SelectComponent {
            component: Some(c2),
            additive: true,
        },
    );
    assert!(s.selection_has_mixed_values());

    // Push zoom & set fault: DeleteSelected removes fault and NEVER pops zoom stack!
    reduce(
        &mut s,
        Command::PushZoom(ZoomRect {
            x_min: 0.0,
            x_max: 1e-3,
            y_min: 0.0,
            y_max: 5.0,
        }),
    );
    reduce(
        &mut s,
        Command::SetFault {
            component: c1,
            mode: FaultMode::Open,
        },
    );
    reduce(&mut s, Command::DeleteSelected);
    assert!(s.faults.is_empty());
    assert_eq!(s.zoom_stack.len(), 1);
    reduce(&mut s, Command::PopZoom);
    assert!(s.zoom_stack.is_empty());

    // External KiCad save buffered while pointer is down, applied cleanly on PointerUp!
    reduce(&mut s, Command::PointerDown);
    let fx1 = reduce(&mut s, Command::ExternalKicadFileChanged);
    assert!(fx1.is_empty());
    assert!(s.pending_external_reload);
    let fx2 = reduce(&mut s, Command::PointerUp);
    assert_eq!(fx2, vec![Effect::ReloadSchematicFromDisk]);
    assert!(!s.pending_external_reload);

    // Hover only dirties dynamic_overlay (0% idle CPU / 2-layer invariant)
    reduce(&mut s, Command::ClearDirty);
    reduce(&mut s, Command::HoverNet(Some(NetId(3))));
    assert!(s.dirty.dynamic_overlay);
    assert!(!s.dirty.static_schematic);
    assert!(!s.dirty.waveforms);

    // Memoized f32 vertex selector preserves spikes from f64 input
    let x: Vec<f64> = (0..1_000).map(|i| f64::from(i) * 1e-6).collect();
    let mut y = vec![1.0_f64; 1_000];
    y[500] = 5.0; // 1-sample spike
    let verts = select_decimated_vertices_f32(&x, &y, 0.0, 1e-3, 0.0, 6.0, 800.0, 300.0, 200);
    assert!(!verts.is_empty());
    // Spike at y=5.0 -> screen_y = 300 - (5/6)*300 = 50.0 px must be preserved!
    let min_sy = verts
        .iter()
        .skip(1)
        .step_by(2)
        .copied()
        .fold(f32::INFINITY, f32::min);
    assert!(
        (min_sy - 50.0).abs() < 1.0,
        "expected spike at sy=50px, got {min_sy}"
    );
}

#[test]
fn srs_v230_bypass_cycle_manual_live_bench_pinned_callouts_spotlight_and_mode_rail() {
    use probio_app_core::{LiveBenchState, RailPanel};

    let mut s = AppState::default();
    let r1 = ComponentId(7);

    // 1. Non-destructive Component Bypass (`⌘⇧D`) cycles Normal -> Open -> Short -> Normal
    reduce(&mut s, Command::CycleComponentBypass { component: r1 });
    assert_eq!(s.faults.get(&r1), Some(&FaultMode::Open));
    reduce(&mut s, Command::CycleComponentBypass { component: r1 });
    assert_eq!(s.faults.get(&r1), Some(&FaultMode::Short));
    reduce(&mut s, Command::CycleComponentBypass { component: r1 });
    assert!(!s.faults.contains_key(&r1));

    // 2. Manual-armed Live Bench starts Stopped (zero auto-spin), supports Start -> Freeze -> Resume -> Stop
    assert_eq!(s.live_bench, LiveBenchState::Stopped);
    let fx_start = reduce(&mut s, Command::StartLiveBench);
    assert_eq!(s.live_bench, LiveBenchState::Running);
    assert_eq!(fx_start, vec![Effect::StartLiveBenchSession]);

    let fx_freeze = reduce(&mut s, Command::FreezeLiveBench);
    assert_eq!(s.live_bench, LiveBenchState::Frozen);
    assert!(fx_freeze.is_empty());

    let fx_resume = reduce(&mut s, Command::FreezeLiveBench);
    assert_eq!(s.live_bench, LiveBenchState::Running);
    assert_eq!(fx_resume, vec![Effect::StartLiveBenchSession]);

    let fx_stop = reduce(&mut s, Command::StopLiveBench);
    assert_eq!(s.live_bench, LiveBenchState::Stopped);
    assert_eq!(fx_stop, vec![Effect::StopSimulationOrLive]);

    // 3. User-pinned schematic telemetry callouts strictly capped at 6 (FIFO eviction, unpin toggle)
    for i in 0..8_u32 {
        reduce(&mut s, Command::TogglePinCallout(ComponentId(i)));
    }
    assert_eq!(s.pinned_callouts.len(), 6);
    assert_eq!(s.pinned_callouts[0], ComponentId(2));
    assert_eq!(s.pinned_callouts[5], ComponentId(7));
    reduce(&mut s, Command::TogglePinCallout(ComponentId(7)));
    assert_eq!(s.pinned_callouts.len(), 5);

    // 4. Spotlight sets component + clears cleanly via Esc peel level 9
    reduce(&mut s, Command::SpotlightComponent(Some(r1)));
    assert_eq!(s.spotlight_component, Some(r1));
    assert_eq!(s.primary_selected(), Some(r1));
    reduce(
        &mut s,
        Command::Escape {
            is_composing: false,
        },
    );
    assert_eq!(s.spotlight_component, None);
    assert!(s.selected_components.is_empty());

    // 5. Mode rail panel toggles drawer collapse when clicking active panel
    reduce(&mut s, Command::SelectRailPanel(RailPanel::Calculators));
    assert_eq!(s.active_rail_panel, RailPanel::Calculators);
    assert!(s.rail_drawer_open);
    reduce(&mut s, Command::SelectRailPanel(RailPanel::Calculators));
    assert!(!s.rail_drawer_open);
}
