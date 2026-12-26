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
mod jobs;
mod state;
mod worker_pool;

use std::path::{Path, PathBuf};

use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_window_state::StateFlags;

use crate::commands::{
    analyses, assumptions, blocks, board, crosstalk, effects, emission, heat, impedance, kicad,
    live, magnetics, mcu, pairs, review, share, sim, supplies, supply, sweeps, switching,
};
use crate::state::AppRuntimeState;

const INSTRUMENTS: &[(&str, &[(&str, &str)])] = &[
    ("Overview", &[("review", "Design Review")]),
    (
        "Circuit Analysis",
        &[
            ("bode", "Frequency Response"),
            ("loop", "Loop Gain"),
            ("dcsweep", "DC Sweep"),
            ("noise", "Noise"),
            ("fft", "Spectrum"),
            ("xy", "X-Y Plot"),
            ("eye", "Eye Diagram"),
        ],
    ),
    (
        "Power Integrity",
        &[
            ("pdn", "Supply Impedance"),
            ("switching", "Switching Loop"),
            ("rise", "Power-Up"),
            ("battery", "Battery Life"),
        ],
    ),
    (
        "Thermal",
        &[
            ("heat", "Board Temperature"),
            ("soa", "Component Stress"),
            ("bh", "Magnetic Core"),
        ],
    ),
    ("Signal Integrity", &[("signals", "Signals")]),
    ("EMC", &[("emc", "Radiated Emissions")]),
    (
        "Reliability",
        &[("abuse", "Abuse Tests"), ("fmea", "Fault Sweep")],
    ),
    ("Yield", &[("mc", "Monte Carlo"), ("pvt", "Corners")]),
    (
        "Components",
        &[
            ("opt", "Find Values"),
            ("swap", "Substitute Part"),
            ("curve", "Curve Tracer"),
        ],
    ),
    (
        "Documentation",
        &[
            ("given", "Assumptions"),
            ("deck", "Netlist"),
            ("notes", "Notebook"),
        ],
    ),
];

fn build_native_menu(app: &tauri::App) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let mut demos_sub = SubmenuBuilder::new(app, "Built-in Circuits");
    for d in demos::DEMOS {
        demos_sub =
            demos_sub.item(&MenuItemBuilder::with_id(format!("demo:{}", d.id), d.name).build(app)?);
    }
    let demos_menu = demos_sub.build()?;

    let file_menu = SubmenuBuilder::new(app, "File")
        .item(
            &MenuItemBuilder::with_id("open-kicad", "Open Project…")
                .accelerator("CmdOrCtrl+O")
                .build(app)?,
        )
        .item(&MenuItemBuilder::with_id("import-lib", "Import Model Library…").build(app)?)
        .item(
            &MenuItemBuilder::with_id("diff-sync", "Write Changes to KiCad…")
                .accelerator("Alt+Enter")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("save-snap", "Keep the Latest Run")
                .accelerator("CmdOrCtrl+Shift+S")
                .build(app)?,
        )
        .separator()
        .item(&MenuItemBuilder::with_id("share", "Share Result…").build(app)?)
        .item(&MenuItemBuilder::with_id("save-block", "Save Sheet as KiCad Block…").build(app)?)
        .item(&MenuItemBuilder::with_id("export-svg", "Export Schematic as SVG…").build(app)?)
        .item(&MenuItemBuilder::with_id("export-csv", "Export Waveforms as CSV…").build(app)?)
        .item(&MenuItemBuilder::with_id("export-png", "Export Scope as PNG…").build(app)?)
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
        .item(&MenuItemBuilder::with_id("theme:obsidian", "Obsidian").build(app)?)
        .item(&MenuItemBuilder::with_id("theme:graphite", "Graphite").build(app)?)
        .item(&MenuItemBuilder::with_id("theme:light", "Light").build(app)?)
        .build()?;

    let scale_menu = SubmenuBuilder::new(app, "Interface Scale")
        .item(&MenuItemBuilder::with_id("scale:0.9", "90%").build(app)?)
        .item(&MenuItemBuilder::with_id("scale:1", "100%").build(app)?)
        .item(&MenuItemBuilder::with_id("scale:1.15", "115%").build(app)?)
        .build()?;

    let view_menu = SubmenuBuilder::new(app, "View")
        .item(&theme_menu)
        .item(&scale_menu)
        .separator()
        .item(&MenuItemBuilder::with_id("toggle-board", "Schematic or Board").build(app)?)
        .item(&MenuItemBuilder::with_id("ruler", "Measure on the Board").build(app)?)
        .item(&MenuItemBuilder::with_id("stackup", "Stackup").build(app)?)
        .item(&MenuItemBuilder::with_id("show-in-kicad", "Show Selection in KiCad").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-bias", "Net Voltages").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-flow", "Current Flow").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-legend", "Voltage Colors").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-energy", "Power").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-minimap", "Minimap").build(app)?)
        .separator()
        .item(
            &MenuItemBuilder::with_id("toggle-left", "Left Panel")
                .accelerator("CmdOrCtrl+B")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("toggle-right", "Inspector")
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
            &MenuItemBuilder::with_id("run", "Run")
                .accelerator("CmdOrCtrl+Enter")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("stop", "Stop")
                .accelerator("CmdOrCtrl+.")
                .build(app)?,
        )
        .item(&MenuItemBuilder::with_id("toggle-live", "Live").build(app)?)
        .item(&MenuItemBuilder::with_id("toggle-play", "Play or Pause").build(app)?)
        .separator()
        .item(
            &MenuItemBuilder::with_id("bypass-sel", "Bypass Selected Part")
                .accelerator("CmdOrCtrl+Shift+D")
                .build(app)?,
        )
        .item(&MenuItemBuilder::with_id("pin-base", "Keep Waveforms as Baseline").build(app)?)
        .build()?;

    // The groups and names of `instrument_catalog.js`.
    let mut inst_menu = SubmenuBuilder::new(app, "Instruments");
    for (group, items) in INSTRUMENTS {
        let mut sub = SubmenuBuilder::new(app, *group);
        for (kind, name) in *items {
            sub = sub.item(&MenuItemBuilder::with_id(format!("inst:{kind}"), *name).build(app)?);
        }
        inst_menu = inst_menu.item(&sub.build()?);
    }
    let inst_menu = inst_menu.build()?;

    let help_menu = SubmenuBuilder::new(app, "Help")
        .item(&MenuItemBuilder::with_id("shortcuts", "Keyboard Shortcuts…").build(app)?)
        .item(&MenuItemBuilder::with_id("add-button", "Add Button to KiCad").build(app)?)
        .item(
            &MenuItemBuilder::with_id("settings", "Preferences && Toolchain Doctor…")
                .accelerator("CmdOrCtrl+,")
                .build(app)?,
        )
        .build()?;

    let builder = MenuBuilder::new(app);
    #[cfg(target_os = "macos")]
    let builder = {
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
        builder.item(&app_menu)
    };

    builder
        .item(&file_menu)
        .item(&edit_menu)
        .item(&view_menu)
        .item(&sim_menu)
        .item(&inst_menu)
        .item(&help_menu)
        .build()
}

fn is_kicad_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e == "kicad_sch" || e == "kicad_pro" || e == "kicad_pcb")
}

/// The window may not be up yet, so it also looks for this file when it starts.
fn ask_to_open(app: &AppHandle, path: &Path) {
    if let Ok(mut asked) = app.state::<AppRuntimeState>().asked_to_open.lock() {
        *asked = Some(path.to_path_buf());
    }
    let _ = app.emit("open-file", ());
}

fn main() {
    tauri::Builder::default()
        .manage(AppRuntimeState::default())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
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
            let named = std::env::args_os().skip(1).map(PathBuf::from);
            if let Some(path) = named.into_iter().find(|p| is_kicad_file(p)) {
                ask_to_open(app.handle(), &std::path::absolute(&path).unwrap_or(path));
            }
            Ok(())
        })
        .on_menu_event(|app, event| {
            let id = event.id().as_ref().to_string();
            let _ = app.emit("native-menu-action", id);
        })
        .invoke_handler(tauri::generate_handler![
            review::review_layout,
            review::write_distance_rules,
            live::look_at_kicad,
            live::show_in_kicad,
            live::add_kicad_button,
            kicad::get_environment,
            kicad::list_demos,
            kicad::get_current_project,
            kicad::pick_kicad_file,
            kicad::load_demo,
            kicad::load_project,
            kicad::take_asked_file,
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
            sim::explain_voltage,
            sim::set_virtual_stimulus,
            sim::remove_virtual_stimulus,
            sim::list_virtual_stimuli,
            kicad::search_models,
            kicad::pick_spice_lib_file,
            kicad::import_vendor_library,
            kicad::check_library_part,
            kicad::apply_component_spice_mapping,
            mcu::pick_hex_firmware_file,
            mcu::load_mcu_firmware,
            mcu::check_mcu_firmware_reload,
            mcu::send_mcu_uart_rx,
            mcu::set_mcu_watch,
            mcu::set_pot_wiper,
            mcu::set_sense,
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
            analyses::load_chip_loads,
            assumptions::load_assumptions,
            assumptions::set_assumption,
            review::finding_standings,
            review::accept_finding,
            review::stop_tool,
            analyses::set_chip_load,
            board::get_board,
            board::get_board_flow,
            board::get_track_advice,
            board::set_track_widths,
            board::set_board_wires,
            board::get_wiring,
            sweeps::run_bode_spice,
            sweeps::run_fft_spice,
            sweeps::study_yield,
            sweeps::find_parts_that_matter,
            sweeps::run_pvt_suite,
            sweeps::run_curve_tracer_spice,
            sweeps::run_electro_thermal_cmd,
            sweeps::run_pdn_cmd,
            sweeps::run_fmea_spice,
            share::share_result,
            blocks::design_block_libraries,
            blocks::save_design_block,
            sweeps::find_values,
            supplies::try_substitute,
            supplies::load_battery,
            supplies::run_battery_life,
            supplies::run_power_up,
            supply::supply_loads,
            supply::run_supply_impedance,
            heat::run_board_heat,
            emission::study_emissions,
            impedance::judge_impedance,
            impedance::judge_waveform,
            impedance::judge_memory,
            impedance::pick_ibis_file,
            crosstalk::judge_crosstalk,
            effects::fix_effects,
            pairs::judge_pairs,
            pairs::pick_cable_file,
            switching::switching_stages,
            switching::run_switching_loop,
            supplies::run_abuse,
            magnetics::judge_inductor,
            kicad::read_lab_notebook,
            kicad::write_lab_notebook,
            kicad::preview_kicad_diff,
            kicad::apply_kicad_diff,
            kicad::open_popout_window,
        ])
        .build(tauri::generate_context!())
        .expect("error while running Probio desktop application")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = &event {
                let mut files = urls.iter().filter_map(|u| u.to_file_path().ok());
                if let Some(path) = files.find(|p| is_kicad_file(p)) {
                    ask_to_open(app, &path);
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}
