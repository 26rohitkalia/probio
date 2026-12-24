//! KiCad project loading, environment discovery, vendor SPICE library import, Lab Notebook,
//! lossless CST diff/sync, file exports, and popout windows.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command as StdCommand;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};
use probio_kicad::{
    apply_symbol_patches_in_memory, audit_component_parameters, compute_contextual_diff,
    layout::write_track_widths, load_hierarchical_schematic, open_in_kicad, parent_dir,
    parse_kicad_sch_str, parse_vendor_lib, patches_for_whole_parts, plan_project_patches,
    search_curated_models, write_project_patches, DiffLine, ImportedSpiceModel, ParameterIssue,
    SchematicDocument, SheetAnalysis, SymbolPatch,
};
use probio_sim::{discover_environment, sanitize_spice_deck, SanitizePolicy};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

use super::board::planned_change;
use crate::demos::{demo_schematic_source, DemoMetadata, DEMOS};
use crate::state::{
    compute_readiness_summary, infer_default_stop_s, AppRuntimeState, DesktopEnvironmentPayload,
    LoadedProjectPayload, SimulationReadinessSummary,
};
use crate::worker_pool::ensure_primary_worker;

#[derive(Debug, Clone, Serialize)]
pub struct ModelSearchItem {
    pub name: String,
    pub summary: String,
    pub pins: Vec<String>,
    pub from_vendor_lib: bool,
}

#[derive(Debug, Deserialize)]
pub struct PatchRequest {
    pub symbol_uuid: String,
    pub property_name: String,
    pub new_value: String,
}

#[derive(Debug, Serialize)]
pub struct FileDiff {
    pub target_file: String,
    pub diff: Vec<DiffLine>,
}

#[derive(Debug, Serialize)]
pub struct DiffPreviewPayload {
    /// One entry per sheet file that would change.
    pub files: Vec<FileDiff>,
    /// Edited parts whose sheet is used more than once, so every copy changes.
    pub shared_parts: Vec<String>,
    /// KiCad seems to have this schematic open, and would not notice the change.
    pub open_in_kicad: bool,
}

#[derive(Debug, Serialize)]
pub struct SyncPayload {
    pub message: String,
    pub schematic: SchematicDocument,
    pub issues: Vec<ParameterIssue>,
    pub readiness: SimulationReadinessSummary,
}

#[derive(Debug, Serialize)]
pub struct NotebookPayload {
    /// False while `content` is only a suggestion to start from.
    pub written: bool,
    pub content: String,
    pub backing_path: Option<String>,
}

#[tauri::command]
pub async fn get_environment(
    state: State<'_, AppRuntimeState>,
) -> Result<DesktopEnvironmentPayload, String> {
    let rt_arc = Arc::clone(&state.rt);
    let worker_arc = Arc::clone(&state.primary_worker);
    tauri::async_runtime::spawn_blocking(move || {
        let env = discover_environment();
        let (cached_ver, cur_path) = {
            let rt = rt_arc
                .lock()
                .map_err(|_| "state lock poisoned".to_string())?;
            (rt.engine_version.clone(), rt.current_path.clone())
        };
        let version = if cached_ver.is_some() {
            cached_ver
        } else if env.libngspice_path.is_some() {
            let queried = if let Ok(mut w_slot) = worker_arc.lock() {
                ensure_primary_worker(&mut w_slot, cur_path.as_deref())
                    .ok()
                    .and_then(probio_sim::WarmWorkerClient::query_engine_version)
            } else {
                None
            };
            if let Ok(mut rt) = rt_arc.lock() {
                rt.engine_version.clone_from(&queried);
            }
            queried
        } else {
            None
        };
        Ok(DesktopEnvironmentPayload {
            env,
            engine_version: version,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn list_demos() -> Vec<DemoMetadata> {
    DEMOS.to_vec()
}

#[tauri::command]
pub fn get_current_project(
    state: State<'_, AppRuntimeState>,
) -> Result<Option<LoadedProjectPayload>, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let Some(doc) = rt.doc.clone() else {
        return Ok(None);
    };
    let issues = audit_component_parameters(&doc.components);
    let readiness = compute_readiness_summary(&doc, &issues);
    Ok(Some(LoadedProjectPayload {
        title: rt.project_title.clone(),
        path: rt.current_path.as_ref().map(|p| p.display().to_string()),
        is_demo: rt.is_demo,
        schematic: doc,
        issues,
        readiness,
        default_analysis: if rt.default_analysis.is_empty() {
            "tran".to_string()
        } else {
            rt.default_analysis.clone()
        },
        default_stop_s: if rt.last_stop_s > 0.0 {
            rt.last_stop_s
        } else {
            rt.default_stop_s.max(1e-6)
        },
        default_probes: rt.default_probes.clone(),
    }))
}

#[tauri::command]
pub async fn pick_kicad_file() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(target_os = "macos")]
        {
            let out = StdCommand::new("osascript")
                .args([
                    "-e",
                    "POSIX path of (choose file with prompt \"Open KiCad Schematic or Project (.kicad_sch / .kicad_pro)\" of type {\"kicad_sch\", \"kicad_pro\", \"public.item\"})",
                ])
                .output()
                .map_err(|e| format!("failed to open file picker: {e}"))?;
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

#[tauri::command(async)]
pub fn load_demo(
    demo_id: String,
    state: State<'_, AppRuntimeState>,
) -> Result<LoadedProjectPayload, String> {
    let meta = DEMOS
        .iter()
        .find(|d| d.id == demo_id)
        .ok_or_else(|| format!("unknown demo `{demo_id}`"))?;
    let src = demo_schematic_source(&demo_id).ok_or_else(|| "missing demo source".to_string())?;
    let fake_path = PathBuf::from(format!("{demo_id}.kicad_sch"));
    let doc = parse_kicad_sch_str(src, &fake_path).map_err(|e| e.to_string())?;
    let issues = audit_component_parameters(&doc.components);
    let readiness = compute_readiness_summary(&doc, &issues);
    let default_probes: Vec<String> = meta
        .default_probes
        .iter()
        .map(|s| (*s).to_string())
        .collect();

    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    rt.project_title = meta.name.to_string();
    rt.is_demo = true;
    rt.current_path = None;
    rt.current_source = src.to_string();
    rt.doc = Some(doc.clone());
    rt.default_analysis = meta.default_analysis.to_string();
    rt.default_stop_s = meta.default_stop_s;
    rt.last_stop_s = meta.default_stop_s;
    rt.default_probes.clone_from(&default_probes);
    rt.last_plot = None;
    rt.last_flows = None;
    rt.board_file = None;
    rt.limits.clear();
    rt.loads.clear();
    rt.mcu_firmware_overrides.clear();
    rt.mcu_uart_rx.clear();
    rt.mcu_watch.clear();
    rt.mcu_symbols.clear();
    rt.mcu_firmware_watch.clear();
    rt.pot_wipers.clear();
    rt.switch_states.clear();
    rt.last_mcu_telemetry.clear();
    rt.last_value_overrides.clear();
    rt.last_faults.clear();
    rt.last_scope_probe_nets.clear();
    rt.virtual_stimuli.clear();

    if let Ok(mut w) = state.watcher.lock() {
        *w = None;
    }

    Ok(LoadedProjectPayload {
        title: meta.name.to_string(),
        path: None,
        is_demo: true,
        schematic: doc,
        issues,
        readiness,
        default_analysis: meta.default_analysis.to_string(),
        default_stop_s: meta.default_stop_s,
        default_probes,
    })
}

/// Start a debounced `notify` file watcher on the root `.kicad_sch` and every referenced
/// hierarchical sub-sheet so hitting `⌘S` in KiCad automatically reloads & re-runs `< 200 ms`!
fn start_schematic_watcher(
    app: AppHandle,
    state: &AppRuntimeState,
    root_sch: &Path,
    sub_sheets: &[PathBuf],
) {
    let mut watched_files: HashSet<PathBuf> = HashSet::new();
    let mut watch_dirs: HashSet<PathBuf> = HashSet::new();
    let canon = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let root_c = canon(root_sch);
    if let Some(dir) = root_c.parent() {
        watch_dirs.insert(dir.to_path_buf());
    }
    watched_files.insert(root_c.clone());
    for sub in sub_sheets {
        let sc = canon(sub);
        if let Some(dir) = sc.parent() {
            watch_dirs.insert(dir.to_path_buf());
        }
        watched_files.insert(sc);
    }

    let rt_arc = Arc::clone(&state.rt);
    let last_fire: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));

    let watcher_res = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        let matches = ev.paths.iter().any(|p| {
            let p_canon = fs::canonicalize(p).unwrap_or_else(|_| p.clone());
            watched_files.contains(&p_canon)
                || p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("kicad_sch"))
                    && watched_files.iter().any(|w| w.file_name() == p.file_name())
        });
        if !matches {
            return;
        }
        if let Ok(mut ts) = last_fire.lock() {
            if ts.is_some_and(|prev| prev.elapsed() < Duration::from_millis(90)) {
                return;
            }
            *ts = Some(Instant::now());
        }
        // Small settle delay for KiCad's atomic write-rename cycle
        std::thread::sleep(Duration::from_millis(35));
        let Ok(raw_src) = fs::read_to_string(&root_c) else {
            return;
        };
        let Ok(new_doc) = load_hierarchical_schematic(&root_c) else {
            return;
        };
        let issues = audit_component_parameters(&new_doc.components);
        let readiness = compute_readiness_summary(&new_doc, &issues);
        let payload_opt = if let Ok(mut rt) = rt_arc.lock() {
            // Compare every sheet: an edit on a sub-sheet leaves the root file untouched.
            let unchanged = rt.doc.as_ref().is_some_and(|d| d.same_files_as(&new_doc));
            if unchanged {
                None
            } else {
                rt.current_source = raw_src;
                rt.doc = Some(new_doc.clone());
                Some(LoadedProjectPayload {
                    title: rt.project_title.clone(),
                    path: Some(root_c.display().to_string()),
                    is_demo: false,
                    schematic: new_doc,
                    issues,
                    readiness,
                    default_analysis: if rt.default_analysis.is_empty() {
                        "tran".to_string()
                    } else {
                        rt.default_analysis.clone()
                    },
                    default_stop_s: if rt.last_stop_s > 0.0 {
                        rt.last_stop_s
                    } else {
                        rt.default_stop_s.max(1e-6)
                    },
                    default_probes: rt.default_probes.clone(),
                })
            }
        } else {
            None
        };
        if let Some(payload) = payload_opt {
            let _ = app.emit("kicad-schematic-reloaded", payload);
        }
    });

    if let Ok(mut w) = watcher_res {
        for dir in watch_dirs {
            let _ = w.watch(&dir, RecursiveMode::NonRecursive);
        }
        if let Ok(mut slot) = state.watcher.lock() {
            *slot = Some(w);
        }
    }
}

/// The analysis written on the sheet, else a time simulation.
fn asked_analysis(doc: &SchematicDocument) -> &'static str {
    match doc.analysis {
        Some(SheetAnalysis::Ac { .. }) => "ac",
        Some(SheetAnalysis::Op) => "op",
        _ => "tran",
    }
}

#[tauri::command(async)]
pub fn load_project(
    app: AppHandle,
    path: String,
    state: State<'_, AppRuntimeState>,
) -> Result<LoadedProjectPayload, String> {
    let p = PathBuf::from(&path);
    let sch_path = if p
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("kicad_pro"))
    {
        p.with_extension("kicad_sch")
    } else {
        p
    };
    let raw_src = fs::read_to_string(&sch_path)
        .map_err(|e| format!("failed to read `{}`: {e}", sch_path.display()))?;
    let doc = load_hierarchical_schematic(&sch_path).map_err(|e| e.to_string())?;
    let issues = audit_component_parameters(&doc.components);
    let readiness = compute_readiness_summary(&doc, &issues);
    let title = sch_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("KiCad Project")
        .to_string();
    let mut default_probes: Vec<String> = doc
        .nets
        .iter()
        .filter(|n| !n.is_ground && !n.is_unnamed())
        .take(4)
        .map(|n| n.name.clone())
        .collect();
    if default_probes.is_empty() {
        default_probes = doc
            .nets
            .iter()
            .filter(|n| !n.is_ground)
            .take(4)
            .map(|n| n.name.clone())
            .collect();
    }
    let inferred_stop = infer_default_stop_s(&doc);
    let default_analysis = asked_analysis(&doc).to_string();

    let sub_paths: Vec<PathBuf> = doc.sheets.iter().map(|s| s.file_path.clone()).collect();
    {
        let mut rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        rt.project_title.clone_from(&title);
        rt.is_demo = false;
        rt.current_path = Some(sch_path.clone());
        rt.current_source = raw_src;
        rt.doc = Some(doc.clone());
        rt.default_analysis = asked_analysis(&doc).to_string();
        rt.default_stop_s = inferred_stop;
        rt.last_stop_s = inferred_stop;
        rt.default_probes.clone_from(&default_probes);
        rt.last_plot = None;
        rt.last_flows = None;
        rt.board_file = None;
        rt.limits.clear();
        rt.loads.clear();
        rt.mcu_firmware_overrides.clear();
        rt.mcu_uart_rx.clear();
        rt.mcu_watch.clear();
        rt.mcu_symbols.clear();
        rt.mcu_firmware_watch.clear();
        rt.pot_wipers.clear();
        rt.switch_states.clear();
        rt.last_mcu_telemetry.clear();
        rt.last_value_overrides.clear();
        rt.last_faults.clear();
        rt.last_scope_probe_nets.clear();
        rt.virtual_stimuli.clear();
    }

    start_schematic_watcher(app, &state, &sch_path, &sub_paths);

    Ok(LoadedProjectPayload {
        title,
        path: Some(sch_path.display().to_string()),
        is_demo: false,
        schematic: doc,
        issues,
        readiness,
        default_analysis,
        default_stop_s: inferred_stop,
        default_probes,
    })
}

#[tauri::command(async)]
pub fn search_models(
    query: String,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<ModelSearchItem>, String> {
    let q_low = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    {
        let rt = state
            .rt
            .lock()
            .map_err(|_| "state lock poisoned".to_string())?;
        for m in &rt.imported_models {
            let hay = format!(
                "{} {} {}",
                m.name.to_ascii_lowercase(),
                m.pins.join(" ").to_ascii_lowercase(),
                m.header_comments.to_ascii_lowercase()
            );
            if q_low.is_empty() || q_low.split_whitespace().all(|tok| hay.contains(tok)) {
                out.push(ModelSearchItem {
                    name: m.name.clone(),
                    summary: format!(
                        "Vendor {} ({})",
                        if m.is_subckt { ".subckt" } else { ".model" },
                        if m.pins.is_empty() {
                            "device".to_string()
                        } else {
                            format!("pins: {}", m.pins.join(" "))
                        }
                    ),
                    pins: m.pins.clone(),
                    from_vendor_lib: true,
                });
            }
        }
    }
    for m in search_curated_models(&query) {
        out.push(ModelSearchItem {
            name: m.name.to_string(),
            summary: m.summary.to_string(),
            pins: m.pins.iter().map(|s| (*s).to_string()).collect(),
            from_vendor_lib: false,
        });
    }
    Ok(out)
}

#[tauri::command]
pub async fn pick_spice_lib_file() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(target_os = "macos")]
        {
            let script = r#"POSIX path of (choose file with prompt "Import Vendor SPICE Library (.lib / .mod / .cir / .sub)")"#;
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

#[tauri::command(async)]
pub fn import_vendor_library(
    path: String,
    state: State<'_, AppRuntimeState>,
) -> Result<Vec<ImportedSpiceModel>, String> {
    let p = PathBuf::from(&path);
    let raw = fs::read_to_string(&p)
        .map_err(|e| format!("failed to read SPICE library `{}`: {e}", p.display()))?;
    let parsed = parse_vendor_lib(&raw);
    if parsed.is_empty() {
        return Err(format!(
            "no `.subckt` or `.model` cards found in `{}`",
            p.display()
        ));
    }
    let policy = SanitizePolicy::default();
    let mut sanitized_blocks = Vec::with_capacity(parsed.len());
    for m in &parsed {
        let probe_deck = format!("* vendor import\n{}\n.end\n", m.raw_block);
        let clean = sanitize_spice_deck(&probe_deck, &policy)
            .map_err(|e| format!("vendor model `{}` rejected by sanitizer: {e}", m.name))?;
        let body: String = clean
            .lines()
            .skip(1)
            .take_while(|l| !l.trim().eq_ignore_ascii_case(".end"))
            .collect::<Vec<_>>()
            .join("\n");
        sanitized_blocks.push(body);
    }

    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    for (m, block) in parsed.iter().zip(sanitized_blocks) {
        if let Some(pos) = rt
            .imported_models
            .iter()
            .position(|e| e.name.eq_ignore_ascii_case(&m.name))
        {
            rt.imported_models[pos] = m.clone();
            if pos < rt.extra_models.len() {
                rt.extra_models[pos] = block;
            }
        } else {
            rt.imported_models.push(m.clone());
            rt.extra_models.push(block);
        }
    }
    Ok(parsed)
}

/// Bind a vendor `.SUBCKT`/`.MODEL` and verified `Sim.Pins` pin-mapping onto a schematic component
/// in memory (ready for immediate `libngspice` execution & lossless KiCad CST diff sync).
#[tauri::command]
pub fn apply_component_spice_mapping(
    component_id: u32,
    model_name: String,
    sim_pins: String,
    is_subckt: bool,
    state: State<'_, AppRuntimeState>,
) -> Result<String, String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt
        .doc
        .as_mut()
        .ok_or_else(|| "no schematic loaded".to_string())?;
    let comp = doc
        .components
        .iter_mut()
        .find(|c| c.id.0 == component_id)
        .ok_or_else(|| format!("component #{component_id} not found"))?;
    comp.properties
        .insert("Sim.Name".to_string(), model_name.clone());
    if !sim_pins.trim().is_empty() {
        comp.properties
            .insert("Sim.Pins".to_string(), sim_pins.trim().to_string());
    }
    if is_subckt {
        comp.properties
            .insert("Sim.Device".to_string(), "SUBCKT".to_string());
    }
    Ok(format!(
        "Mapped {} → {} (Sim.Pins: {})",
        comp.reference,
        model_name,
        if sim_pins.trim().is_empty() {
            "default"
        } else {
            sim_pins.trim()
        }
    ))
}

#[tauri::command]
pub fn read_lab_notebook(state: State<'_, AppRuntimeState>) -> Result<NotebookPayload, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let default_net = rt
        .default_probes
        .first()
        .cloned()
        .unwrap_or_else(|| "net".to_string());
    let default_md = format!(
        "# {}\n\n- Goal:\n- V({default_net}): highest {{{{{default_net}.max}}}}, RMS {{{{{default_net}.rms}}}}, peak to peak {{{{{default_net}.vpp}}}}\n",
        rt.project_title
    );
    if let Some(ref sch_path) = rt.current_path {
        let notes_path = sch_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("probio-notes.md");
        let written = fs::read_to_string(&notes_path).ok();
        return Ok(NotebookPayload {
            written: written.is_some(),
            content: written.unwrap_or(default_md),
            backing_path: Some(notes_path.display().to_string()),
        });
    }
    let key = rt.project_title.clone();
    let written = rt.demo_notes.get(&key).cloned();
    Ok(NotebookPayload {
        written: written.is_some(),
        content: written.unwrap_or(default_md),
        backing_path: None,
    })
}

#[tauri::command]
pub fn write_lab_notebook(
    content: String,
    state: State<'_, AppRuntimeState>,
) -> Result<String, String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    if let Some(ref sch_path) = rt.current_path {
        let notes_path = sch_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("probio-notes.md");
        fs::write(&notes_path, &content)
            .map_err(|e| format!("failed to save `{}`: {e}", notes_path.display()))?;
        return Ok(format!("Saved {}", notes_path.display()));
    }
    let key = rt.project_title.clone();
    rt.demo_notes.insert(key, content);
    Ok("Saved in session".to_string())
}

fn to_symbol_patches(patches: Vec<PatchRequest>) -> Vec<SymbolPatch> {
    patches
        .into_iter()
        .map(|p| SymbolPatch::SetProperty {
            symbol_uuid: p.symbol_uuid,
            property_name: p.property_name,
            new_value: p.new_value,
        })
        .collect()
}

#[tauri::command(async)]
pub fn preview_kicad_diff(
    patches: Vec<PatchRequest>,
    state: State<'_, AppRuntimeState>,
) -> Result<DiffPreviewPayload, String> {
    let rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let doc = rt.doc.as_ref().ok_or("no schematic loaded")?;
    let shared_parts = doc
        .components
        .iter()
        .filter(|c| c.shared_instance_count > 1)
        .filter(|c| patches.iter().any(|p| p.symbol_uuid == c.uuid))
        .map(|c| c.reference.clone())
        .collect();
    let sym_patches = patches_for_whole_parts(doc, &to_symbol_patches(patches));
    let board = planned_change(&rt)?;
    let sheets = doc.sheets.iter().map(|s| s.file_path.as_path());
    let written = sheets.chain(board.as_ref().map(|b| b.to.path.as_path()));
    let open_in_kicad = rt.current_path.is_some() && open_in_kicad(written).is_some();

    let mut files: Vec<FileDiff> = if rt.current_path.is_some() {
        plan_project_patches(doc, &sym_patches)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|f| FileDiff {
                target_file: f.path.display().to_string(),
                diff: f.diff,
            })
            .collect()
    } else {
        let patched = apply_symbol_patches_in_memory(&rt.current_source, &sym_patches)
            .map_err(|e| e.to_string())?;
        vec![FileDiff {
            target_file: "Built-in circuit (changes stay in this session)".to_string(),
            diff: compute_contextual_diff(&rt.current_source, &patched, 3),
        }]
    };
    files.extend(board.map(|b| b.diff));
    Ok(DiffPreviewPayload {
        files,
        shared_parts,
        open_in_kicad,
    })
}

#[tauri::command(async)]
pub fn apply_kicad_diff(
    patches: Vec<PatchRequest>,
    state: State<'_, AppRuntimeState>,
) -> Result<SyncPayload, String> {
    let mut rt = state
        .rt
        .lock()
        .map_err(|_| "state lock poisoned".to_string())?;
    let sym_patches = to_symbol_patches(patches);
    let (message, doc) = if let Some(sch_path) = rt.current_path.clone() {
        let doc = rt.doc.as_ref().ok_or("no schematic loaded")?;
        let project_root = parent_dir(&sch_path);
        let plan = plan_project_patches(doc, &sym_patches).map_err(|e| e.to_string())?;
        // Everything that can go wrong with either file is known before the first is written.
        let board = planned_change(&rt)?;
        if let Some(b) = &board {
            write_track_widths(&b.to.path, project_root, b.to.hash, &b.to.widths)
                .map_err(|e| e.to_string())?;
        }
        write_project_patches(project_root, &plan).map_err(|e| e.to_string())?;
        rt.current_source = fs::read_to_string(&sch_path).map_err(|e| e.to_string())?;
        let count = plan.len();
        let sheets = match count {
            0 => String::new(),
            1 => "1 KiCad sheet".to_string(),
            n => format!("{n} KiCad sheets"),
        };
        let what = match (count, board.is_some()) {
            (0, true) => "the board".to_string(),
            (_, true) => format!("{sheets} and the board"),
            _ => sheets,
        };
        // Read again, and draw it as it is now.
        if board.is_some() {
            rt.board_file = None;
        }
        (
            format!(
                "Wrote {what} · backup in {}",
                project_root.join(".probio").join("backups").display()
            ),
            load_hierarchical_schematic(&sch_path).map_err(|e| e.to_string())?,
        )
    } else {
        let whole = rt.doc.as_ref().map_or_else(
            || sym_patches.clone(),
            |doc| patches_for_whole_parts(doc, &sym_patches),
        );
        rt.current_source = apply_symbol_patches_in_memory(&rt.current_source, &whole)
            .map_err(|e| e.to_string())?;
        (
            "Applied to this session. Open a KiCad project to write to disk.".to_string(),
            parse_kicad_sch_str(&rt.current_source, Path::new("demo.kicad_sch"))
                .map_err(|e| e.to_string())?,
        )
    };
    let issues = audit_component_parameters(&doc.components);
    let readiness = compute_readiness_summary(&doc, &issues);
    // The saved values are now the schematic's own, so nothing is overridden any more.
    rt.last_value_overrides.clear();
    rt.doc = Some(doc.clone());
    Ok(SyncPayload {
        message,
        schematic: doc,
        issues,
        readiness,
    })
}

#[tauri::command]
pub async fn save_export_file(
    default_name: String,
    content: String,
    is_base64: Option<bool>,
) -> Result<Option<String>, String> {
    let safe_name = default_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect::<String>();
    let target_name = if safe_name.is_empty() {
        "probio_export.txt".to_string()
    } else {
        safe_name
    };
    let chosen: Option<PathBuf> = tauri::async_runtime::spawn_blocking(move || {
        #[cfg(target_os = "macos")]
        {
            let script = format!(
                "POSIX path of (choose file name with prompt \"Export from Probio\" default name \"{target_name}\")"
            );
            let out = std::process::Command::new("osascript")
                .args(["-e", &script])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Ok::<Option<PathBuf>, String>(None);
            }
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if p.is_empty() {
                Ok(None)
            } else {
                Ok(Some(PathBuf::from(p)))
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok::<Option<PathBuf>, String>(Some(std::env::temp_dir().join(target_name)))
        }
    })
    .await
    .map_err(|e| e.to_string())??;

    let Some(path) = chosen else {
        return Ok(None);
    };
    if is_base64.unwrap_or(false) {
        let bytes = decode_base64_str(&content)?;
        fs::write(&path, bytes).map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    } else {
        fs::write(&path, content.as_bytes())
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    }
    Ok(Some(path.display().to_string()))
}

fn decode_base64_str(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 byte {b}")),
        }
    };
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk.len() > 2 && chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk.len() > 3 && chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

#[tauri::command]
pub async fn open_popout_window(app: AppHandle, tab: String) -> Result<(), String> {
    let label = format!("popout-{tab}");
    if let Some(win) = app.get_webview_window(&label) {
        let _ = win.set_focus();
        return Ok(());
    }
    let url = WebviewUrl::App(PathBuf::from(format!("index.html?popout={tab}")));
    WebviewWindowBuilder::new(&app, &label, url)
        .title(format!("Probio — {tab}"))
        .inner_size(960.0, 620.0)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}
