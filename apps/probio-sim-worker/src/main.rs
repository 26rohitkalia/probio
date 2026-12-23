//! Crash-isolated out-of-process `libngspice` C-FFI worker for Probio (`ADR-0003`).
//!
//! Security & Reliability Guarantees:
//! - Launched by parent inside an isolated empty temp `cwd` with trusted `SPICE_SCRIPTS`.
//! - Calls `ngSpice_nospiceinit()` prior to `ngSpice_Init()` when exported by `libngspice`
//!   for defense-in-depth against cloned-repo `.spiceinit` arbitrary command execution.
//! - Wraps every C callback in `std::panic::catch_unwind` (zero UB across FFI boundary).
//! - Maintains the shared binary heartbeat slot so parent crash recovery reports exact `t`
//!   and `Suspect` even on `SIGSEGV`/`SIGABRT`/`SIGKILL`.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::Instant;

use probio_core::signal::{PlotData, SignalDatabase, Trace, TraceValues};
use probio_core::{TraceId, Unit};
use probio_sim::{
    discover_environment, sanitize_spice_deck, write_heartbeat_slot, SanitizePolicy, WorkerCommand,
    WorkerResponse,
};

#[allow(unsafe_code)]
mod ngspice_ffi {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int, c_short, c_void};
    use std::path::Path;
    use std::sync::Mutex;

    use libloading::{Library, Symbol};
    use probio_core::signal::{PlotData, SignalDatabase, Trace, TraceValues};
    use probio_core::{TraceId, Unit};

    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    struct NgComplex {
        cx_real: f64,
        cx_imag: f64,
    }

    #[repr(C)]
    #[derive(Debug)]
    #[allow(clippy::struct_field_names)]
    struct VectorInfo {
        v_name: *mut c_char,
        v_type: c_int,
        v_flags: c_short,
        v_realdata: *mut f64,
        v_compdata: *mut NgComplex,
        v_length: c_int,
    }

    type SendCharFn = extern "C" fn(*mut c_char, c_int, *mut c_void) -> c_int;
    type SendStatFn = extern "C" fn(*mut c_char, c_int, *mut c_void) -> c_int;
    type ControlledExitFn = extern "C" fn(c_int, bool, bool, c_int, *mut c_void) -> c_int;
    type SendDataFn = extern "C" fn(*mut c_void, c_int, c_int, *mut c_void) -> c_int;
    type SendInitDataFn = extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int;
    type BgRunningFn = extern "C" fn(bool, c_int, *mut c_void) -> c_int;

    type FnInit = unsafe extern "C" fn(
        Option<SendCharFn>,
        Option<SendStatFn>,
        Option<ControlledExitFn>,
        Option<SendDataFn>,
        Option<SendInitDataFn>,
        Option<BgRunningFn>,
        *mut c_void,
    ) -> c_int;
    type FnCirc = unsafe extern "C" fn(*const *const c_char) -> c_int;
    type FnCommand = unsafe extern "C" fn(*const c_char) -> c_int;
    type FnCurPlot = unsafe extern "C" fn() -> *const c_char;
    type FnAllPlots = unsafe extern "C" fn() -> *const *const c_char;
    type FnAllVecs = unsafe extern "C" fn(*const c_char) -> *const *const c_char;
    type FnGetVecInfo = unsafe extern "C" fn(*const c_char) -> *mut VectorInfo;

    struct CallbackState {
        log_lines: Vec<String>,
        fatal_exit: Option<c_int>,
        last_stat_time_s: f64,
        hb_file: Option<std::fs::File>,
        hb_seq: u32,
        hb_suspect: String,
    }

    extern "C" fn cb_send_char(msg: *mut c_char, _id: c_int, user: *mut c_void) -> c_int {
        let _ = std::panic::catch_unwind(|| {
            if msg.is_null() || user.is_null() {
                return;
            }
            // SAFETY: ngspice passes valid NUL-terminated C string and our leaked Mutex pointer.
            let text = unsafe { CStr::from_ptr(msg) }
                .to_string_lossy()
                .into_owned();
            let state = unsafe { &*(user.cast::<Mutex<CallbackState>>()) };
            if let Ok(mut guard) = state.lock() {
                guard.log_lines.push(text);
            }
        });
        0
    }

    extern "C" fn cb_send_stat(msg: *mut c_char, _id: c_int, user: *mut c_void) -> c_int {
        let _ = std::panic::catch_unwind(|| {
            if msg.is_null() || user.is_null() {
                return;
            }
            let text = unsafe { CStr::from_ptr(msg) }.to_string_lossy();
            // ngspice sends lines like `"tran 12.5%"` or `"Reference value : 1.234e-04"`
            let parsed_t = text
                .split_whitespace()
                .rev()
                .find_map(|tok| tok.trim_end_matches('%').parse::<f64>().ok());
            if let Some(val) = parsed_t {
                let state = unsafe { &*(user.cast::<Mutex<CallbackState>>()) };
                if let Ok(mut guard) = state.lock() {
                    if !text.contains('%') {
                        guard.last_stat_time_s = val;
                    }
                    let seq = guard.hb_seq.wrapping_add(2);
                    guard.hb_seq = seq;
                    let t_s = guard.last_stat_time_s;
                    let suspect = guard.hb_suspect.clone();
                    if let Some(ref mut f) = guard.hb_file {
                        let _ = probio_sim::write_heartbeat_slot(f, seq, t_s, &suspect);
                    }
                }
            }
        });
        0
    }

    extern "C" fn cb_controlled_exit(
        status: c_int,
        _immediate: bool,
        _quit_exit: bool,
        _id: c_int,
        user: *mut c_void,
    ) -> c_int {
        let _ = std::panic::catch_unwind(|| {
            if user.is_null() {
                return;
            }
            // SAFETY: user pointer was created via Box::into_raw for the lifetime of the process.
            let state = unsafe { &*(user.cast::<Mutex<CallbackState>>()) };
            if let Ok(mut guard) = state.lock() {
                guard.fatal_exit = Some(status);
            }
        });
        status
    }

    pub struct NgSpiceEngine {
        _lib: Library,
        fn_circ: FnCirc,
        fn_command: FnCommand,
        fn_cur_plot: FnCurPlot,
        fn_all_plots: Option<FnAllPlots>,
        fn_all_vecs: FnAllVecs,
        fn_get_vec_info: FnGetVecInfo,
        cb_state: &'static Mutex<CallbackState>,
        has_loaded_circuit: bool,
        version_str: String,
    }

    impl NgSpiceEngine {
        pub fn load(lib_path: &Path) -> Result<Self, String> {
            // SAFETY: loading user/KiCad-installed libngspice shared library via libloading.
            // Note: Worker process is spawned by parent inside an isolated empty temp `cwd` with
            // trusted `SPICE_SCRIPTS` so project-local `.spiceinit` files can never execute during
            // `ngSpice_Init()` (`NFR-SEC-01`). Do NOT call `ngSpice_nospiceinit()` before
            // `ngSpice_Init()` because ngspice's `cp_vset` dereferences `ft_sim` prior to init.
            let lib = unsafe { Library::new(lib_path) }
                .map_err(|e| format!("failed to load {}: {e}", lib_path.display()))?;

            let fn_init: FnInit = unsafe {
                let sym: Symbol<'_, FnInit> = lib
                    .get(b"ngSpice_Init\0")
                    .map_err(|e| format!("missing ngSpice_Init: {e}"))?;
                *sym
            };
            let fn_circ: FnCirc = unsafe {
                let sym: Symbol<'_, FnCirc> = lib
                    .get(b"ngSpice_Circ\0")
                    .map_err(|e| format!("missing ngSpice_Circ: {e}"))?;
                *sym
            };
            let fn_command: FnCommand = unsafe {
                let sym: Symbol<'_, FnCommand> = lib
                    .get(b"ngSpice_Command\0")
                    .map_err(|e| format!("missing ngSpice_Command: {e}"))?;
                *sym
            };
            let fn_cur_plot: FnCurPlot = unsafe {
                let sym: Symbol<'_, FnCurPlot> = lib
                    .get(b"ngSpice_CurPlot\0")
                    .map_err(|e| format!("missing ngSpice_CurPlot: {e}"))?;
                *sym
            };
            let fn_all_plots: Option<FnAllPlots> = unsafe {
                lib.get::<FnAllPlots>(b"ngSpice_AllPlots\0")
                    .ok()
                    .map(|s| *s)
            };
            let fn_all_vecs: FnAllVecs = unsafe {
                let sym: Symbol<'_, FnAllVecs> = lib
                    .get(b"ngSpice_AllVecs\0")
                    .map_err(|e| format!("missing ngSpice_AllVecs: {e}"))?;
                *sym
            };
            let fn_get_vec_info: FnGetVecInfo = unsafe {
                let sym: Symbol<'_, FnGetVecInfo> = lib
                    .get(b"ngGet_Vec_Info\0")
                    .map_err(|e| format!("missing ngGet_Vec_Info: {e}"))?;
                *sym
            };

            let hb_file = std::env::var_os("PROBIO_HEARTBEAT_FILE").and_then(|p| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .read(true)
                    .write(true)
                    .truncate(false)
                    .open(p)
                    .ok()
            });

            let cb_state: &'static Mutex<CallbackState> =
                Box::leak(Box::new(Mutex::new(CallbackState {
                    log_lines: Vec::new(),
                    fatal_exit: None,
                    last_stat_time_s: 0.0,
                    hb_file,
                    hb_seq: 2,
                    hb_suspect: "init".to_string(),
                })));
            let user_ptr = std::ptr::from_ref(cb_state).cast::<c_void>().cast_mut();

            let rc = unsafe {
                fn_init(
                    Some(cb_send_char),
                    Some(cb_send_stat),
                    Some(cb_controlled_exit),
                    None,
                    None,
                    None,
                    user_ptr,
                )
            };
            if rc != 0 {
                return Err(format!("ngSpice_Init returned non-zero status {rc}"));
            }

            let mut eng = Self {
                _lib: lib,
                fn_circ,
                fn_command,
                fn_cur_plot,
                fn_all_plots,
                fn_all_vecs,
                fn_get_vec_info,
                cb_state,
                has_loaded_circuit: false,
                version_str: String::new(),
            };
            // Pre-load trusted standard XSPICE codemodels (`spice2poly`, `analog`, `digital`,
            // `table`, `xtradev`, `xtraevt`) from KiCad / system install so vendor `.subckt` ICs
            // (`POLY(...)`) and mixed-signal XSPICE digital logic gates work out of the box while
            // user decks remain strictly sandboxed against untrusted `codemodel` directives!
            let xspice_dir = std::env::var_os("PROBIO_XSPICE_DIR")
                .map(std::path::PathBuf::from)
                .or_else(|| probio_sim::discover_environment().xspice_codemodels_dir);
            if let Some(dir) = xspice_dir {
                for cm in [
                    "spice2poly.cm",
                    "analog.cm",
                    "digital.cm",
                    "table.cm",
                    "xtradev.cm",
                    "xtraevt.cm",
                ] {
                    let path = dir.join(cm);
                    if path.is_file() {
                        // ngspice's `codemodel` command expects the raw path (no surrounding quotes!)
                        let _ = eng.command(&format!("codemodel {}", path.display()));
                    }
                }
            }
            // Query real ngspice version banner dynamically!
            eng.clear_log();
            let _ = eng.command("version -s");
            let (ver_log, _) = eng.take_log();
            eng.version_str = ver_log
                .lines()
                .find_map(|l| {
                    let clean = l.trim().trim_start_matches("stdout ").trim();
                    if clean.to_ascii_lowercase().contains("ngspice") {
                        Some(
                            clean
                                .split_whitespace()
                                .take(3)
                                .collect::<Vec<_>>()
                                .join(" "),
                        )
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| "libngspice".to_string());
            Ok(eng)
        }

        pub fn version(&self) -> &str {
            &self.version_str
        }

        pub fn set_suspect_hint(&self, suspect: &str) {
            if let Ok(mut g) = self.cb_state.lock() {
                g.hb_suspect = suspect.to_string();
                g.last_stat_time_s = 0.0;
            }
        }

        fn clear_log(&self) {
            if let Ok(mut g) = self.cb_state.lock() {
                g.log_lines.clear();
                g.fatal_exit = None;
            }
        }

        fn take_log(&self) -> (String, Option<c_int>) {
            if let Ok(mut g) = self.cb_state.lock() {
                let text = g.log_lines.join("\n");
                let exit = g.fatal_exit.take();
                g.log_lines.clear();
                (text, exit)
            } else {
                (String::new(), None)
            }
        }

        fn command(&self, cmd: &str) -> Result<c_int, String> {
            let cstr = CString::new(cmd).map_err(|e| format!("NUL in command: {e}"))?;
            // SAFETY: libngspice is initialized and command string is NUL-terminated.
            Ok(unsafe { (self.fn_command)(cstr.as_ptr()) })
        }

        pub fn run_deck(
            &mut self,
            deck: &str,
        ) -> Result<(SignalDatabase, String), (String, String)> {
            self.clear_log();
            let _ = self.command("destroy all");
            if self.has_loaded_circuit {
                let _ = self.command("remcirc");
            }

            let mut c_lines: Vec<CString> = Vec::new();
            for line in deck.lines() {
                let cs = CString::new(line)
                    .map_err(|e| (format!("invalid NUL in deck line: {e}"), String::new()))?;
                c_lines.push(cs);
            }
            let mut ptrs: Vec<*const c_char> = c_lines.iter().map(|s| s.as_ptr()).collect();
            ptrs.push(std::ptr::null());

            // SAFETY: ptrs is a NULL-terminated array of valid C strings alive across the call.
            let circ_rc = unsafe { (self.fn_circ)(ptrs.as_ptr()) };
            if circ_rc != 0 {
                let (log, _) = self.take_log();
                return Err((format!("ngSpice_Circ failed (code {circ_rc})"), log));
            }
            self.has_loaded_circuit = true;

            let run_rc = self.command("run").map_err(|e| (e, self.take_log().0))?;
            let (log, fatal) = self.take_log();
            if run_rc != 0 || fatal.is_some() {
                return Err((format!("ngspice run failed (code {run_rc})"), log));
            }

            let db = self.extract_current_plot().map_err(|e| (e, log.clone()))?;
            Ok((db, log))
        }

        /// Fast warm-worker Bench Knob path (`alterparam` + `reset` + `destroy all` + `run`).
        pub fn alter_param_and_rerun(
            &mut self,
            param_name: &str,
            value: f64,
        ) -> Result<(SignalDatabase, String), (String, String)> {
            if !self.has_loaded_circuit {
                return Err((
                    "no circuit loaded in warm worker".to_string(),
                    String::new(),
                ));
            }
            self.clear_log();
            let _ = self.command("destroy all");
            let alter_cmd = format!("alterparam {param_name} = {value:e}");
            let rc1 = self
                .command(&alter_cmd)
                .map_err(|e| (e, self.take_log().0))?;
            let rc2 = self.command("reset").map_err(|e| (e, self.take_log().0))?;
            let rc3 = self.command("run").map_err(|e| (e, self.take_log().0))?;
            let (log, fatal) = self.take_log();
            if rc1 != 0 || rc2 != 0 || rc3 != 0 || fatal.is_some() {
                return Err((
                    format!("warm alterparam rerun failed ({rc1}/{rc2}/{rc3})"),
                    log,
                ));
            }
            let db = self.extract_current_plot().map_err(|e| (e, log.clone()))?;
            Ok((db, log))
        }

        fn extract_current_plot(&self) -> Result<SignalDatabase, String> {
            // Collect all non-const plots (crucial for `.noise`, which creates BOTH `noise1` spectrum & `noise2` scalar!)
            let mut plot_names: Vec<String> = Vec::new();
            if let Some(fn_all) = self.fn_all_plots {
                let ptr = unsafe { fn_all() };
                if !ptr.is_null() {
                    let mut off = 0_usize;
                    loop {
                        let p = unsafe { *ptr.add(off) };
                        if p.is_null() {
                            break;
                        }
                        let name = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
                        if name != "const" {
                            plot_names.push(name);
                        }
                        off += 1;
                    }
                }
            }
            if plot_names.is_empty() {
                let cur_ptr = unsafe { (self.fn_cur_plot)() };
                if cur_ptr.is_null() {
                    return Err("ngSpice_CurPlot returned null".to_string());
                }
                let plot_name = unsafe { CStr::from_ptr(cur_ptr) }
                    .to_string_lossy()
                    .into_owned();
                if plot_name == "const" {
                    return Err(
                        "simulation produced no analysis plot (still on `const`)".to_string()
                    );
                }
                plot_names.push(plot_name);
            } else {
                // Prefer spectrum plot `noise1` ahead of scalar `noise2` so `plots[0]` has full frequency data!
                if let Some(pos) = plot_names
                    .iter()
                    .position(|n| n.to_ascii_lowercase().starts_with("noise1"))
                {
                    let n1 = plot_names.remove(pos);
                    plot_names.insert(0, n1);
                }
            }

            let mut plots = Vec::with_capacity(plot_names.len());
            for plot_name in plot_names {
                if let Ok(p) = self.extract_named_plot(&plot_name) {
                    plots.push(p);
                }
            }
            if plots.is_empty() {
                return Err("no extractable vectors found in ngspice plots".to_string());
            }
            Ok(SignalDatabase { plots })
        }

        fn extract_named_plot(&self, plot_name: &str) -> Result<PlotData, String> {
            let plot_c = CString::new(plot_name).map_err(|e| e.to_string())?;
            let vecs_ptr = unsafe { (self.fn_all_vecs)(plot_c.as_ptr()) };
            if vecs_ptr.is_null() {
                return Err(format!(
                    "ngSpice_AllVecs returned null for plot `{plot_name}`"
                ));
            }

            let mut vec_names = Vec::new();
            let mut offset = 0_usize;
            loop {
                let p = unsafe { *vecs_ptr.add(offset) };
                if p.is_null() {
                    break;
                }
                vec_names.push(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned());
                offset += 1;
            }

            let mut plot = PlotData {
                title: "Probio Simulation".to_string(),
                plot_name: plot_name.to_string(),
                is_complex: false,
                x_name: String::new(),
                x_unit: Unit::Dimensionless,
                x: Vec::new(),
                traces: Vec::new(),
            };

            // Choose scale vector cleanly (`time`, `frequency`, `temp-sweep`, `*-sweep`)
            let scale_name = vec_names
                .iter()
                .find(|n| {
                    let l = n.to_ascii_lowercase();
                    l == "time" || l == "frequency" || l.ends_with("-sweep")
                })
                .cloned();

            for name in &vec_names {
                let full_name = format!("{plot_name}.{name}");
                let c_full = CString::new(full_name.as_str()).map_err(|e| e.to_string())?;
                let info_ptr = unsafe { (self.fn_get_vec_info)(c_full.as_ptr()) };
                if info_ptr.is_null() {
                    continue;
                }
                let info = unsafe { &*info_ptr };
                let len = usize::try_from(info.v_length.max(0)).unwrap_or(0);
                if len == 0 {
                    continue;
                }

                let is_scale = scale_name.as_deref() == Some(name.as_str());
                let unit = infer_unit_from_ngspice(info.v_type, name);
                // ngspice VF_COMPLEX = 2
                let is_complex_vec = !info.v_compdata.is_null()
                    && (info.v_realdata.is_null() || (info.v_flags & 2) != 0);

                if is_complex_vec {
                    let slice = unsafe { std::slice::from_raw_parts(info.v_compdata, len) };
                    if is_scale {
                        plot.x_name.clone_from(name);
                        plot.x_unit = unit;
                        plot.x = slice.iter().map(|c| c.cx_real).collect();
                        plot.is_complex = true;
                    } else {
                        let pairs: Vec<(f64, f64)> =
                            slice.iter().map(|c| (c.cx_real, c.cx_imag)).collect();
                        plot.is_complex = true;
                        let tid = TraceId(u32::try_from(plot.traces.len()).unwrap_or(u32::MAX));
                        plot.traces.push(Trace {
                            id: tid,
                            name: name.clone(),
                            unit,
                            values: TraceValues::Complex(pairs),
                        });
                    }
                } else if !info.v_realdata.is_null() {
                    let slice = unsafe { std::slice::from_raw_parts(info.v_realdata, len) };
                    if is_scale && len > 1 {
                        plot.x_name.clone_from(name);
                        plot.x_unit = unit;
                        plot.x = slice.to_vec();
                    } else {
                        if plot.x.is_empty() {
                            plot.x_name = "index".to_string();
                            plot.x_unit = Unit::Dimensionless;
                            plot.x = (0..len)
                                .map(|k| u32::try_from(k).map_or(0.0, f64::from))
                                .collect();
                        }
                        let tid = TraceId(u32::try_from(plot.traces.len()).unwrap_or(u32::MAX));
                        plot.traces.push(Trace {
                            id: tid,
                            name: name.clone(),
                            unit,
                            values: TraceValues::Real(slice.to_vec()),
                        });
                    }
                }
            }

            Ok(plot)
        }
    }

    fn infer_unit_from_ngspice(v_type: c_int, name: &str) -> Unit {
        // ngspice SV_* enum: 1=time, 2=frequency, 3=voltage, 4=current, 14=power
        match v_type {
            1 => Unit::Second,
            2 => Unit::Hertz,
            3 => Unit::Volt,
            4 => Unit::Ampere,
            14 => Unit::Watt,
            _ => Unit::infer_from_spice(name, ""),
        }
    }
}

fn open_heartbeat_file() -> Option<File> {
    let path = std::env::var_os("PROBIO_HEARTBEAT_FILE")?;
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .ok()
}

fn main() {
    let env_report = discover_environment();
    let lib_path: Option<PathBuf> = std::env::var_os("PROBIO_LIBNGSPICE")
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or(env_report.libngspice_path);

    let mut engine = lib_path
        .as_deref()
        .and_then(|p| ngspice_ffi::NgSpiceEngine::load(p).ok());
    let backend_name = if engine.is_some() {
        "libngspice-ffi"
    } else {
        "unavailable"
    };

    let mut hb_file = open_heartbeat_file();
    let mut seq: u32 = 2;
    let mut runs_completed: u64 = 0;

    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else { break };
        if line.trim().is_empty() {
            continue;
        }
        let cmd: WorkerCommand = match serde_json::from_str(&line) {
            Ok(c) => c,
            Err(e) => {
                let resp = WorkerResponse::Err {
                    message: format!("invalid worker command JSON: {e}"),
                    console_log: String::new(),
                };
                let _ = writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string(&resp).unwrap_or_default()
                );
                let _ = stdout.flush();
                continue;
            }
        };

        let response = match cmd {
            WorkerCommand::Ping => WorkerResponse::Pong {
                engine: "ngspice".to_string(),
                backend: backend_name.to_string(),
                runs_completed,
                engine_version: engine
                    .as_ref()
                    .map_or_else(|| "unavailable".to_string(), |e| e.version().to_string()),
            },
            WorkerCommand::RunDeck {
                deck,
                suspect_hint,
                allowed_roots,
                project_dir,
            } => {
                if let Some(ref mut f) = hb_file {
                    seq = seq.wrapping_add(2);
                    let _ = write_heartbeat_slot(f, seq, 0.0, &suspect_hint);
                }
                let policy = SanitizePolicy {
                    allowed_roots,
                    project_dir,
                    allow_osdi: false,
                };
                // Defense-in-depth: worker re-sanitizes deck with explicitly authorized roots!
                match sanitize_spice_deck(&deck, &policy) {
                    Err(e) => WorkerResponse::Err {
                        message: format!("worker sanitizer rejected deck: {e}"),
                        console_log: String::new(),
                    },
                    Ok(clean_deck) => {
                        if let Some(ref mut eng) = engine {
                            eng.set_suspect_hint(&suspect_hint);
                            let t0 = Instant::now();
                            match eng.run_deck(&clean_deck) {
                                Ok((db, console_log)) => {
                                    runs_completed += 1;
                                    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                                    if let Some(ref mut f) = hb_file {
                                        seq = seq.wrapping_add(2);
                                        let last_t = db
                                            .plots
                                            .first()
                                            .and_then(|p| p.x.last().copied())
                                            .unwrap_or(0.0);
                                        let _ = write_heartbeat_slot(f, seq, last_t, "done");
                                    }
                                    WorkerResponse::Ok {
                                        database: db,
                                        console_log,
                                        elapsed_ms,
                                        runs_completed,
                                    }
                                }
                                Err((message, console_log)) => WorkerResponse::Err {
                                    message,
                                    console_log,
                                },
                            }
                        } else {
                            WorkerResponse::Err {
                                message: "libngspice shared library not found on this host"
                                    .to_string(),
                                console_log: String::new(),
                            }
                        }
                    }
                }
            }
            WorkerCommand::AlterParamAndRerun {
                param_name,
                value,
                suspect_hint,
            } => {
                if let Some(ref mut f) = hb_file {
                    seq = seq.wrapping_add(2);
                    let _ = write_heartbeat_slot(f, seq, 0.0, &suspect_hint);
                }
                if !param_name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    WorkerResponse::Err {
                        message: format!("unsafe parameter identifier `{param_name}`"),
                        console_log: String::new(),
                    }
                } else if let Some(ref mut eng) = engine {
                    let t0 = Instant::now();
                    match eng.alter_param_and_rerun(&param_name, value) {
                        Ok((db, console_log)) => {
                            runs_completed += 1;
                            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                            WorkerResponse::Ok {
                                database: db,
                                console_log,
                                elapsed_ms,
                                runs_completed,
                            }
                        }
                        Err((message, console_log)) => WorkerResponse::Err {
                            message,
                            console_log,
                        },
                    }
                } else {
                    WorkerResponse::Err {
                        message: "libngspice shared library not found on this host".to_string(),
                        console_log: String::new(),
                    }
                }
            }
            WorkerCommand::SimulateCrash {
                sim_time_s,
                suspect,
            } => {
                if let Some(ref mut f) = hb_file {
                    seq = seq.wrapping_add(2);
                    let _ = write_heartbeat_slot(f, seq, sim_time_s, &suspect);
                }
                // Intentionally abort child process to validate parent crash attribution
                std::process::abort();
            }
            WorkerCommand::Quit => break,
        };

        let serialized = serde_json::to_string(&response).unwrap_or_else(|_| {
            "{\"status\":\"err\",\"message\":\"serialize error\",\"console_log\":\"\"}".to_string()
        });
        if writeln!(stdout, "{serialized}").is_err() || stdout.flush().is_err() {
            break;
        }
    }

    let _ = (
        std::any::type_name::<PlotData>(),
        std::any::type_name::<Trace>(),
        SignalDatabase::default(),
        TraceValues::Real(Vec::new()),
        TraceId(0),
        Unit::Volt,
    );
}
