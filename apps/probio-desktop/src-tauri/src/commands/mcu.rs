//! Microcontroller firmware loading, ELF auto-reload, interactive UART RX, and bench controls.

use std::fs;
use std::path::{Path, PathBuf};

use probio_mcu::{
    builtin_firmware_hex_for_variant, read_firmware, Firmware, McuWatch, EXAMPLE_FIRMWARE,
};
use probio_sim::mcu_variant;
use serde::Serialize;
use tauri::{AppHandle, State};

use super::kicad::pick_file;
use crate::state::{AppRuntimeState, DesktopRuntime};

#[derive(Debug, Clone, Serialize)]
pub struct FirmwareLoadSummary {
    pub filename: String,
    /// What `Sim.Firmware` has to say for it to be found again.
    pub stored: String,
    pub byte_count: usize,
    pub symbol_count: usize,
}

#[tauri::command]
pub async fn pick_hex_firmware_file(app: AppHandle) -> Result<Option<String>, String> {
    let endings = &["hex", "elf", "ihex", "uf2"];
    pick_file(app, "Load a program for this chip", "Firmware", endings).await
}

/// Within the project's folder a path is written as KiCad does, so that it still holds for someone
/// else who has the project.
fn as_kicad_path(file: &Path, project: Option<&Path>) -> String {
    let real = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let folder = project.and_then(|p| if p.is_dir() { Some(p) } else { p.parent() });
    let file = real(file);
    match folder.and_then(|f| file.strip_prefix(real(f)).ok()) {
        Some(inside) => {
            let steps: Vec<_> = inside.iter().map(|s| s.to_string_lossy()).collect();
            format!("${{KIPRJMOD}}/{}", steps.join("/"))
        }
        None => file.display().to_string(),
    }
}

fn load_firmware_file_into_runtime(
    rt: &mut DesktopRuntime,
    component_id: u32,
    p: &Path,
) -> Result<FirmwareLoadSummary, String> {
    let comp = rt
        .doc
        .as_ref()
        .and_then(|d| d.components.iter().find(|c| c.id.0 == component_id))
        .ok_or("that part is not on this schematic")?;
    let variant =
        mcu_variant(comp).ok_or_else(|| format!("Probio can't run programs for {}", comp.value))?;
    if p.as_os_str() == EXAMPLE_FIRMWARE {
        rt.mcu_firmware_overrides
            .insert(component_id, builtin_firmware_hex_for_variant(variant));
        rt.mcu_symbols.remove(&component_id);
        rt.mcu_firmware_watch.remove(&component_id);
        return Ok(FirmwareLoadSummary {
            filename: "Example program".to_string(),
            stored: EXAMPLE_FIRMWARE.to_string(),
            byte_count: 0,
            symbol_count: 0,
        });
    }
    let raw_bytes =
        fs::read(p).map_err(|e| format!("failed to read firmware `{}`: {e}", p.display()))?;
    let Firmware {
        hex: hex_text,
        byte_count,
        symbols,
    } = read_firmware(&raw_bytes, variant)
        .map_err(|e| format!("can't use `{}`: {e}", p.display()))?;
    let symbol_count = symbols.len();
    let filename = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("firmware.hex")
        .to_string();
    let mtime = fs::metadata(p).and_then(|m| m.modified()).ok();
    rt.mcu_firmware_overrides.insert(component_id, hex_text);
    if symbols.is_empty() {
        rt.mcu_symbols.remove(&component_id);
    } else {
        rt.mcu_symbols.insert(component_id, symbols);
    }
    rt.mcu_firmware_watch
        .insert(component_id, (p.to_path_buf(), mtime));
    Ok(FirmwareLoadSummary {
        filename,
        stored: as_kicad_path(p, rt.current_path.as_deref()),
        byte_count,
        symbol_count,
    })
}

#[tauri::command(async)]
pub fn load_mcu_firmware(
    component_id: u32,
    path: String,
    state: State<'_, AppRuntimeState>,
) -> Result<FirmwareLoadSummary, String> {
    let p = PathBuf::from(&path);
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    load_firmware_file_into_runtime(&mut rt, component_id, &p)
}

#[tauri::command(async)]
pub fn check_mcu_firmware_reload(state: State<'_, AppRuntimeState>) -> Result<Vec<String>, String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let watches: Vec<(u32, PathBuf, Option<std::time::SystemTime>)> = rt
        .mcu_firmware_watch
        .iter()
        .map(|(&id, (p, mt))| (id, p.clone(), *mt))
        .collect();
    let mut reloaded = Vec::new();
    for (id, path, old_mt) in watches {
        let cur_mt = fs::metadata(&path).and_then(|m| m.modified()).ok();
        if cur_mt.is_some() && cur_mt != old_mt {
            if let Ok(summary) = load_firmware_file_into_runtime(&mut rt, id, &path) {
                reloaded.push(summary.filename);
            }
        }
    }
    Ok(reloaded)
}

#[tauri::command]
pub fn send_mcu_uart_rx(
    component_id: u32,
    text: String,
    state: State<'_, AppRuntimeState>,
) -> Result<(), String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    if text.is_empty() {
        rt.mcu_uart_rx.remove(&component_id);
    } else {
        rt.mcu_uart_rx.insert(component_id, text);
    }
    Ok(())
}

/// Note what the chip is doing each time a net passes a level, from the next run on. None: never.
#[tauri::command]
pub fn set_mcu_watch(
    component_id: u32,
    watch: Option<McuWatch>,
    state: State<'_, AppRuntimeState>,
) -> Result<(), String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    match watch {
        Some(w) => rt.mcu_watch.insert(component_id, w),
        None => rt.mcu_watch.remove(&component_id),
    };
    Ok(())
}

#[tauri::command]
pub fn set_pot_wiper(
    component_id: u32,
    wiper: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<f64, String> {
    let w = wiper.clamp(0.01, 0.99);
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.pot_wipers.insert(component_id, w);
    Ok(w)
}

/// What a sensor measures, for the runs from now on.
#[tauri::command]
pub fn set_sense(
    component_id: u32,
    key: String,
    value: f64,
    state: State<'_, AppRuntimeState>,
) -> Result<(), String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.senses
        .entry(component_id)
        .or_default()
        .insert(key, value);
    Ok(())
}

#[tauri::command]
pub fn set_switch_state(
    component_id: u32,
    closed: bool,
    state: State<'_, AppRuntimeState>,
) -> Result<bool, String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.switch_states.insert(component_id, closed);
    Ok(closed)
}
