//! Pure-Cargo Tauri v2 Desktop Shell for Probio (Probium UI, `ADR-0002`).
//!
//! ZERO DUMMY PROXIES & 100% PROJECT-AGNOSTIC:
//! - Every component current `I(t)` and power `P(t)` comes from real `libngspice` Kirchhoff
//!   ammeter branch currents (`V_AM_<REF>#branch`) resolved via KiCad `Sim.Pins` + pin names.
//! - Async non-blocking Tauri commands with lock-free cancellation, latest-wins live-tune queue,
//!   zero-copy binary waveform IPC, and multi-process `WarmWorkerPool` parallel sweeps.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(clippy::needless_pass_by_value)] // Required by Tauri v2 `#[tauri::command]` macro signatures

mod commands;
mod demos;
mod state;
mod worker_pool;

use crate::commands::{kicad, mcu, sim, sweeps};
use crate::state::AppRuntimeState;

fn main() {
    tauri::Builder::default()
        .manage(AppRuntimeState::default())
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
