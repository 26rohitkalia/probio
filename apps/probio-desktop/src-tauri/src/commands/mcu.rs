//! Microcontroller firmware loading, ELF auto-reload, interactive UART RX, and bench controls.

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command as StdCommand;

use probio_mcu::{encode_bytes_to_ihex, parse_ihex_to_bytes, parse_mcu_elf, McuWatch};
use serde::Serialize;
use tauri::State;

use crate::state::{AppRuntimeState, DesktopRuntime};

#[derive(Debug, Clone, Serialize)]
pub struct FirmwareLoadSummary {
    pub filename: String,
    pub byte_count: usize,
    pub word_count: usize,
    pub symbol_count: usize,
}

#[tauri::command]
pub async fn pick_hex_firmware_file() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(target_os = "macos")]
        {
            let script =
                r#"POSIX path of (choose file with prompt "Load MCU Firmware (.hex or .elf)")"#;
            let out = StdCommand::new("osascript")
                .args(["-e", script])
                .output()
                .map_err(|e| format!("failed to launch native file dialog: {e}"))?;
            if !out.status.success() {
                return Ok(None);
            }
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if p.is_empty() {
                Ok(None)
            } else {
                Ok(Some(p))
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(None)
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

fn load_firmware_file_into_runtime(
    rt: &mut DesktopRuntime,
    component_id: u32,
    p: &Path,
) -> Result<FirmwareLoadSummary, String> {
    let raw_bytes =
        fs::read(p).map_err(|e| format!("failed to read firmware `{}`: {e}", p.display()))?;
    let is_elf = raw_bytes.len() >= 4 && raw_bytes[0..4] == [0x7F, b'E', b'L', b'F'];
    let (hex_text, byte_count, word_count, symbols) = if is_elf {
        let loaded = parse_mcu_elf(&raw_bytes, 131_072)
            .map_err(|e| format!("invalid ELF firmware `{}`: {e}", p.display()))?;
        let byte_count = loaded.image_bytes.len();
        let hex = encode_bytes_to_ihex(loaded.base_addr, &loaded.image_bytes);
        (hex, byte_count, byte_count.div_ceil(2), loaded.symbols)
    } else {
        let text = String::from_utf8(raw_bytes).map_err(|e| {
            format!(
                "firmware `{}` is not valid UTF-8 Intel HEX: {e}",
                p.display()
            )
        })?;
        let (_base, bytes) = parse_ihex_to_bytes(&text, 131_072)
            .map_err(|e| format!("invalid Intel HEX firmware `{}`: {e}", p.display()))?;
        let byte_count = bytes.len();
        (text, byte_count, byte_count.div_ceil(2), Vec::new())
    };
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
        byte_count,
        word_count,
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
