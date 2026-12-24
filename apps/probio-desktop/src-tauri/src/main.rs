//! Pure-Cargo Tauri v2 Desktop Shell for Probio (Probium UI, `ADR-0002`).
//!
//! ZERO DUMMY PROXIES & 100% PROJECT-AGNOSTIC:
//! - Every component current `I(t)` and power `P(t)` comes from real `libngspice` Kirchhoff
//!   ammeter branch currents (`V_AM_<REF>#branch`) resolved via KiCad `Sim.Pins` + pin names.
//! - Async non-blocking Tauri commands with lock-free cancellation, latest-wins live-tune queue,
//!   zero-copy binary waveform IPC, and multi-process `WarmWorkerPool` parallel sweeps.
//! - Native OS application menu bar (`File`, `Edit`, `View`, `Simulate`, `Instruments`, `Help`)
//!   keeping the window header calm and canvas-first.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(clippy::needless_pass_by_value)] // Required by Tauri v2 `#[tauri::command]` macro signatures

mod commands;
mod demos;
mod state;
mod worker_pool;

use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};
use tauri::Emitter;
use tauri_plugin_window_state::StateFlags;

use crate::commands::{analyses, kicad, mcu, sim, sweeps};
use crate::state::AppRuntimeState;

fn build_native_menu(app: &tauri::App) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let mut demos_sub = SubmenuBuilder::new(app, "Built-in Circuits");
    for d in demos::DEMOS {
        demos_sub =
            demos_sub.item(&MenuItemBuilder::with_id(format!("demo:{}", d.id), d.name).build(app)?);
    }
    let demos_menu = demos_sub.build()?;

    let file_menu = SubmenuBuilder::new(app, "File")
        .item(
            &MenuItemBuilder::with_id("open-kicad", "Open KiCad Project…")
                .accelerator("CmdOrCtrl+O")
                .build(app)?,
        )
        .item(&MenuItemBuilder::with_id("import-lib", "Import SPICE Library (.lib)…").build(app)?)
        .item(
            &MenuItemBuilder::with_id("diff-sync", "Review && Sync KiCad CST…")
                .accelerator("Alt+Enter")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("save-snap", "Save Design Snapshot")
                .accelerator("CmdOrCtrl+Shift+S")
                .build(app)?,
        )
        .separator()
        .item(&MenuItemBuilder::with_id("export-svg", "Export Schematic SVG…").build(app)?)
        .item(&MenuItemBuilder::with_id("export-csv", "Export Scope CSV…").build(app)?)
        .item(&MenuItemBuilder::with_id("export-png", "Export Scope PNG…").build(app)?)
        .separator()
        .item(&demos_menu)
        .build()?;

    let edit_menu = SubmenuBuilder::new(app, "Edit")
        .item(&PredefinedMenuItem::undo(app, None)?)
        .item(&PredefinedMenuItem::redo(app, None)?)
        .separator()
        .item(&PredefinedMenuItem::cut(app, None)?)
        .item(&PredefinedMenuItem::copy(app, None)?)
        .item(&PredefinedMenuItem::paste(app, None)?)
        .item(&PredefinedMenuItem::select_all(app, None)?)
        .build()?;

    let theme_menu = SubmenuBuilder::new(app, "Theme")
        .item(&MenuItemBuilder::with_id("theme:obsidian", "Obsidian (Slate Dark)").build(app)?)
        .item(&MenuItemBuilder::with_id("theme:graphite", "Graphite (Studio Dark)").build(app)?)
        .item(&MenuItemBuilder::with_id("theme:light", "Light (Paper Studio)").build(app)?)
        .build()?;

    let scale_menu = SubmenuBuilder::new(app, "Interface Scale")
        .item(&MenuItemBuilder::with_id("scale:0.9", "90% Compact").build(app)?)
        .item(&MenuItemBuilder::with_id("scale:1", "100% Standard").build(app)?)
        .item(&MenuItemBuilder::with_id("scale:1.15", "115% Large").build(app)?)
        .build()?;

    let view_menu = SubmenuBuilder::new(app, "View")
        .item(&theme_menu)
        .item(&scale_menu)
        .separator()
        .item(&MenuItemBuilder::with_id("toggle-bias", "DC Bias Voltage Flags").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-flow", "Current-Flow Beads").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-legend", "Voltage Color Legend").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-energy", "Energy && Power Loss Ledger").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-minimap", "Sheet Minimap (Always On)").build(app)?)
        .separator()
        .item(
            &MenuItemBuilder::with_id("toggle-left", "Toggle Activity Drawer")
                .accelerator("CmdOrCtrl+B")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("toggle-right", "Toggle Properties Inspector")
                .accelerator("CmdOrCtrl+I")
                .build(app)?,
        )
        .item(&MenuItemBuilder::with_id("zoom-sel", "Zoom to Selection").build(app)?)
        .item(&MenuItemBuilder::with_id("fit-all", "Fit Schematic && Scope").build(app)?)
        .separator()
        .item(
            &MenuItemBuilder::with_id("cmdk", "Command Palette…")
                .accelerator("CmdOrCtrl+K")
                .build(app)?,
        )
        .build()?;

    let sim_menu = SubmenuBuilder::new(app, "Simulate")
        .item(
            &MenuItemBuilder::with_id("run", "Run Simulation")
                .accelerator("CmdOrCtrl+Enter")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("stop", "Stop Active Run")
                .accelerator("CmdOrCtrl+.")
                .build(app)?,
        )
        .item(&MenuItemBuilder::with_id("toggle-live", "Toggle Live Oscilloscope").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-play", "Play / Freeze States").build(app)?)
        .separator()
        .item(
            &MenuItemBuilder::with_id("bypass-sel", "Cycle Component Bypass")
                .accelerator("CmdOrCtrl+Shift+D")
                .build(app)?,
        )
        .item(&MenuItemBuilder::with_id("pin-base", "Pin Wipe Curtain Baseline").build(app)?)
        .build()?;

    let inst_menu = SubmenuBuilder::new(app, "Instruments")
        .item(&MenuItemBuilder::with_id("inst:bode", "Bode / AC Analyzer").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:loop", "Loop Gain && Stability").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:noise", "Noise").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:dcsweep", "DC Sweep").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:fft", "FFT Spectrum && THD").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:pdn", "PDN Impedance Z(f)").build(app)?)
        .separator()
        .item(&MenuItemBuilder::with_id("inst:mc", "Monte Carlo && Tornado").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:pvt", "27-Corner PVT Matrix").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:fmea", "Automated FMEA Sweep").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:soa", "SOA Stress && Thermal Tj(t)").build(app)?)
        .separator()
        .item(&MenuItemBuilder::with_id("inst:curve", "Device Curve Tracer").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:opt", "E24 Goal-Seek Optimizer").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:bh", "Magnetic B–H Core").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:deck", "SPICE Netlist Deck").build(app)?)
        .item(&MenuItemBuilder::with_id("inst:notes", "Lab Notebook").build(app)?)
        .build()?;

    let help_menu = SubmenuBuilder::new(app, "Help")
        .item(&MenuItemBuilder::with_id("shortcuts", "Keyboard Shortcuts…").build(app)?)
        .item(
            &MenuItemBuilder::with_id("settings", "Preferences && Toolchain Doctor…")
                .accelerator("CmdOrCtrl+,")
                .build(app)?,
        )
        .build()?;

    let mut builder = MenuBuilder::new(app);
    #[cfg(target_os = "macos")]
    {
        let app_menu = SubmenuBuilder::new(app, "Probio")
            .item(&PredefinedMenuItem::about(app, None, None)?)
            .separator()
            .item(
                &MenuItemBuilder::with_id("settings", "Preferences && Doctor…")
                    .accelerator("CmdOrCtrl+,")
                    .build(app)?,
            )
            .separator()
            .item(&PredefinedMenuItem::hide(app, None)?)
            .item(&PredefinedMenuItem::hide_others(app, None)?)
            .item(&PredefinedMenuItem::show_all(app, None)?)
            .separator()
            .item(&PredefinedMenuItem::quit(app, None)?)
            .build()?;
        builder = builder.item(&app_menu);
    }

    builder
        .item(&file_menu)
        .item(&edit_menu)
        .item(&view_menu)
        .item(&sim_menu)
        .item(&inst_menu)
        .item(&help_menu)
        .build()
}

fn main() {
    tauri::Builder::default()
        .manage(AppRuntimeState::default())
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(
                    StateFlags::SIZE
                        | StateFlags::POSITION
                        | StateFlags::MAXIMIZED
                        | StateFlags::FULLSCREEN,
                )
                .with_filter(|label| label == "main")
                .build(),
        )
        .setup(|app| {
            let menu = build_native_menu(app)?;
            app.set_menu(menu)?;
            Ok(())
        })
        .on_menu_event(|app, event| {
            let id = event.id().as_ref().to_string();
            let _ = app.emit("native-menu-action", id);
        })
        .invoke_handler(tauri::generate_handler![
            kicad::get_environment,
            kicad::list_demos,
            kicad::get_current_project,
            kicad::pick_kicad_file,
            kicad::load_demo,
            kicad::load_project,
            sim::run_simulation,
            sim::stop_simulation,
            sim::warm_tune_component,
            sim::sample_time_frame,
            sim::step_live_chunk,
            sim::get_plot_raw_traces,
            sim::get_plot_raw_traces_bin,
            kicad::save_export_file,
            sim::get_trace_vertices_bin,
            sim::sample_cursor_readout,
            sim::step_e24_value,
            sim::check_component_value,
            sim::set_virtual_stimulus,
            sim::remove_virtual_stimulus,
            sim::list_virtual_stimuli,
            kicad::search_models,
            kicad::pick_spice_lib_file,
            kicad::import_vendor_library,
            kicad::apply_component_spice_mapping,
            mcu::pick_hex_firmware_file,
            mcu::load_mcu_firmware,
            mcu::check_mcu_firmware_reload,
            mcu::send_mcu_uart_rx,
            mcu::set_pot_wiper,
            mcu::set_switch_state,
            sim::decode_scope_protocol,
            sim::run_design_calculator,
            sweeps::list_curve_tracer_devices,
            analyses::analysis_inputs,
            analyses::run_noise_spice,
            analyses::run_dc_sweep_spice,
            analyses::run_loop_gain_spice,
            analyses::load_limits,
            analyses::save_limits,
            sweeps::run_bode_spice,
            sweeps::run_fft_spice,
            sweeps::run_monte_carlo_suite,
            sweeps::run_pvt_suite,
            sweeps::run_curve_tracer_spice,
            sweeps::run_electro_thermal_cmd,
            sweeps::run_pdn_cmd,
            sweeps::run_fmea_spice,
            sweeps::run_goal_seek_spice,
            sweeps::compute_bh_loop,
            kicad::read_lab_notebook,
            kicad::write_lab_notebook,
            kicad::preview_kicad_diff,
            kicad::apply_kicad_diff,
            kicad::open_popout_window,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Probio desktop application");
}
