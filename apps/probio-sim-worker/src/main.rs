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
use std::io::{self, BufRead, BufWriter};
use std::path::PathBuf;
use std::time::Instant;

use probio_core::signal::{PlotData, SignalDatabase, Trace, TraceValues};
use probio_core::{TraceId, Unit};
use probio_sim::{
    discover_environment, sanitize_spice_deck, write_heartbeat_slot, write_worker_response_frame,
    SanitizePolicy, WorkerCommand, WorkerResponse,
};

#[allow(unsafe_code)]
mod ngspice_ffi {
    use std::collections::HashMap;
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int, c_short, c_void};
    use std::path::Path;
    use std::sync::Mutex;

    use libloading::{Library, Symbol};
    use probio_core::signal::{PlotData, SignalDatabase, Trace, TraceValues};
    use probio_core::{TraceId, Unit};
    use probio_mcu::{
        is_mcu_gpio_pin, resolve_symbol_for_pc, ChipStates, Chips, Device, ElfSymbol, McuCore,
        McuMoment, McuPin, McuWatch,
    };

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

    /// Exact `sharedspice.h` `vecvalues` struct passed to `cb_send_data` on every accepted timestep.
    #[repr(C)]
    struct VecValues {
        name: *mut c_char,
        creal: f64,
        cimag: f64,
        is_scale: bool,
        is_complex: bool,
    }

    /// Exact `sharedspice.h` `vecvaluesall` struct passed to `cb_send_data`.
    #[repr(C)]
    struct VecValuesAll {
        veccount: c_int,
        vecindex: c_int,
        vecsa: *mut *mut VecValues,
    }

    type SendCharFn = extern "C" fn(*mut c_char, c_int, *mut c_void) -> c_int;
    type SendStatFn = extern "C" fn(*mut c_char, c_int, *mut c_void) -> c_int;
    type ControlledExitFn = extern "C" fn(c_int, bool, bool, c_int, *mut c_void) -> c_int;
    type SendDataFn = extern "C" fn(*mut VecValuesAll, c_int, c_int, *mut c_void) -> c_int;
    type SendInitDataFn = extern "C" fn(*mut c_void, c_int, *mut c_void) -> c_int;
    type BgRunningFn = extern "C" fn(bool, c_int, *mut c_void) -> c_int;

    type GetVsrcDataFn = extern "C" fn(*mut f64, f64, *mut c_char, c_int, *mut c_void) -> c_int;
    type GetIsrcDataFn = extern "C" fn(*mut f64, f64, *mut c_char, c_int, *mut c_void) -> c_int;
    type GetSyncDataFn =
        extern "C" fn(f64, *mut f64, f64, c_int, c_int, c_int, *mut c_void) -> c_int;

    type FnInit = unsafe extern "C" fn(
        Option<SendCharFn>,
        Option<SendStatFn>,
        Option<ControlledExitFn>,
        Option<SendDataFn>,
        Option<SendInitDataFn>,
        Option<BgRunningFn>,
        *mut c_void,
    ) -> c_int;
    type FnInitSync = unsafe extern "C" fn(
        Option<GetVsrcDataFn>,
        Option<GetIsrcDataFn>,
        Option<GetSyncDataFn>,
        *mut c_int,
        *mut c_void,
    ) -> c_int;
    type FnCirc = unsafe extern "C" fn(*const *const c_char) -> c_int;
    type FnCommand = unsafe extern "C" fn(*const c_char) -> c_int;
    type FnCurPlot = unsafe extern "C" fn() -> *const c_char;
    type FnAllPlots = unsafe extern "C" fn() -> *const *const c_char;
    type FnAllVecs = unsafe extern "C" fn(*const c_char) -> *const *const c_char;
    type FnGetVecInfo = unsafe extern "C" fn(*const c_char) -> *mut VectorInfo;

    struct ActiveMcuInstance {
        reference: String,
        mcu: McuCore,
        /// The chip as it will be at a time the solver is trying out. It asks for each pin on its own.
        ahead: Option<(f64, McuCore)>,
        /// The pins that are in the circuit.
        pins: Vec<McuPin>,
        typed: String,
        watched_pins: Vec<String>,
        symbols: Vec<ElfSymbol>,
        watch: Option<McuWatch>,
        /// When the watched net was last sampled, and at how many volts.
        watched: Option<(f64, f64)>,
        moments: Vec<McuMoment>,
        moment_count: usize,
        short_steps: usize,
    }

    /// So many moments are kept. A net that passes its level all the time would fill the memory.
    const MOST_MOMENTS: usize = 50;

    /// How wide the edge of a pin is in the circuit.
    const EDGE_S: f64 = 125e-9;

    /// A chip that switches a pin all the time, as on a fast SPI bus, would take forever. After so
    /// many edges they are only as sharp as the solver's steps.
    const MOST_SHORT_STEPS: usize = 100_000;

    impl ActiveMcuInstance {
        /// Run the chip up to `t`, stopping on the way to look at it if the watched net passed its level.
        /// `volts` is what the watched net is at.
        fn advance_watching(&mut self, t: f64, volts: Option<f64>) {
            if let Some((watch, now)) = self.watch.as_ref().zip(volts) {
                let at = self
                    .watched
                    .filter(|(before, _)| *before < t)
                    .and_then(|(t0, v0)| Some(t0 + watch.passed(v0, now)? * (t - t0)));
                self.watched = Some((t, now));
                if let Some(at) = at {
                    self.moment_count += 1;
                    if self.moments.len() < MOST_MOMENTS {
                        self.mcu.advance_to_time(at);
                        // If it was the chip that did it, its pin may only switch a moment later in
                        // this step: the solver draws a slope from one end of a step to the other.
                        let end = self.at(t).clone();
                        let differs = |mcu: &McuCore| {
                            self.pins.iter().any(|p| mcu.drive(*p) != end.drive(*p))
                        };
                        for k in 1..=16 {
                            if !differs(&self.mcu) {
                                break;
                            }
                            self.mcu
                                .advance_to_time(at + (t - at) * f64::from(k) / 16.0);
                        }
                        let state = self.mcu.telemetry(&self.reference, &self.watched_pins);
                        self.moments.push(McuMoment::new(at, state, &self.symbols));
                    }
                }
            }
            self.mcu.advance_to_time(t);
            self.ahead = None;
        }

        /// How long the next step from `t` may be, so that no pin switches within it but right at
        /// its start. Without this, an edge would be as wide as a step.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        fn until_a_pin_switches(&mut self, t: f64, step: f64, edge: f64) -> f64 {
            let slices = (step / edge).ceil().min(64.0);
            if slices < 2.0 || self.short_steps >= MOST_SHORT_STEPS {
                return step;
            }
            let mut ahead = self.mcu.clone();
            let before: Vec<_> = self.pins.iter().map(|p| ahead.drive(*p)).collect();
            for k in 1..=slices as u32 {
                let after = step * f64::from(k) / slices;
                ahead.advance_to_time(t + after);
                let mut now = self.pins.iter().map(|p| ahead.drive(*p));
                if !now.by_ref().eq(before.iter().copied()) {
                    self.short_steps += 1;
                    return step * f64::from(k.max(2) - 1) / slices;
                }
            }
            self.ahead = Some((t + step, ahead));
            step
        }

        /// The chip at a time that may still be rejected.
        fn at(&mut self, t: f64) -> &McuCore {
            if t <= self.mcu.sim_time_s() + 1e-12 {
                return &self.mcu;
            }
            if self
                .ahead
                .as_ref()
                .is_some_and(|(at, _)| at.to_bits() != t.to_bits())
            {
                self.ahead = None;
            }
            let mcu = &self.mcu;
            let (_, ahead) = self.ahead.get_or_insert_with(|| {
                let mut ahead = mcu.clone();
                ahead.advance_to_time(t);
                (t, ahead)
            });
            ahead
        }
    }

    /// A pin whose voltage a chip wants to know.
    #[derive(Debug, Clone)]
    enum Listener {
        /// By its canonical name: `VCC`, `PC0`, `PA6`, `GPIO6`.
        Mcu(usize, String),
        Device(usize, usize),
        Watch(usize),
    }

    /// Where the solver keeps what the chips listen to. The same for every step of a run.
    #[derive(Default)]
    struct Heard {
        count: usize,
        time: Option<usize>,
        volts: Vec<(usize, Listener)>,
    }

    #[derive(Debug, Clone, Copy)]
    enum Speaker {
        Mcu(usize, McuPin),
        Device(usize, usize),
    }

    struct CallbackState {
        log_lines: Vec<String>,
        fatal_exit: Option<c_int>,
        last_stat_time_s: f64,
        hb_file: Option<std::fs::File>,
        hb_seq: u32,
        hb_suspect: String,
        mcus: Vec<ActiveMcuInstance>,
        devices: Vec<Device>,
        /// Lowercased external source name (`v_mcu_v_u1_pd6`), whose pin it is, and whether it is its
        /// conductance.
        vsrc_map: HashMap<String, (Speaker, bool)>,
        /// By the lowercased name of the node.
        listeners: HashMap<String, Vec<Listener>>,
        heard: Heard,
        /// How wide the edge of a pin is in the circuit.
        edge_s: f64,
        /// What the chips were made from.
        chips: Chips,
        /// The time of the chips when that of the circuit is 0.
        base_s: f64,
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

    /// Required by `libngspice` (`outitf.c`) so `cb_send_data` is armed for every plot!
    extern "C" fn cb_send_init_data(
        _init_data: *mut c_void,
        _id: c_int,
        _user: *mut c_void,
    ) -> c_int {
        0
    }

    /// Invoked by `libngspice` on EVERY accepted transient timestep with live converged node voltages!
    /// Feeds exact continuous analog voltages (VCC, GND, ADC0..5, GPIO inputs) into every active AVR
    /// and commits the AVR's execution cleanly to `t_accepted`.
    extern "C" fn cb_send_data(
        vdata: *mut VecValuesAll,
        _count: c_int,
        _id: c_int,
        user: *mut c_void,
    ) -> c_int {
        let _ = std::panic::catch_unwind(|| {
            if vdata.is_null() || user.is_null() {
                return;
            }
            let state = unsafe { &*(user.cast::<Mutex<CallbackState>>()) };
            let Ok(mut guard) = state.lock() else {
                return;
            };
            if guard.mcus.is_empty() && guard.devices.is_empty() {
                return;
            }
            let all = unsafe { &*vdata };
            if all.vecsa.is_null() || all.veccount <= 0 {
                return;
            }
            let n = usize::try_from(all.veccount).unwrap_or(0);
            let value = |i: usize| -> Option<f64> {
                let v = unsafe { (*all.vecsa.add(i)).as_ref() }?;
                v.creal.is_finite().then_some(v.creal)
            };
            let CallbackState {
                mcus,
                devices,
                listeners,
                heard,
                base_s,
                ..
            } = &mut *guard;
            if heard.count != n {
                *heard = Heard {
                    count: n,
                    ..Heard::default()
                };
                for i in 0..n {
                    let Some(v) = (unsafe { (*all.vecsa.add(i)).as_ref() }) else {
                        continue;
                    };
                    if v.name.is_null() {
                        continue;
                    }
                    let name = unsafe { CStr::from_ptr(v.name) }
                        .to_string_lossy()
                        .to_ascii_lowercase();
                    let leaf = name.rsplit('.').next().unwrap_or(&name).trim();
                    if v.is_scale || leaf == "time" {
                        heard.time = Some(i);
                        continue;
                    }
                    let node = leaf
                        .strip_prefix("v(")
                        .and_then(|s| s.strip_suffix(')'))
                        .unwrap_or(leaf);
                    let all = listeners.get(node).into_iter().flatten();
                    heard.volts.extend(all.map(|l| (i, l.clone())));
                }
            }
            let mut watched = vec![None; mcus.len()];
            for (i, listener) in &heard.volts {
                let Some(volts) = value(*i) else { continue };
                match listener {
                    Listener::Mcu(k, pin) => {
                        mcus[*k].mcu.set_analog_pin_voltage(pin, volts);
                        mcus[*k].ahead = None;
                    }
                    Listener::Device(k, pin) => devices[*k].set_volts(*pin, volts),
                    Listener::Watch(k) => watched[*k] = Some(volts),
                }
            }
            if let Some(t) = heard.time.and_then(value) {
                let t = t + *base_s;
                for (inst, volts) in mcus.iter_mut().zip(watched) {
                    inst.advance_watching(t, volts);
                }
                for device in devices {
                    device.advance_to(t);
                }
            }
        });
        0
    }

    /// Invoked by `libngspice` during Newton solve for every `V_MCU_* external` source!
    /// Uses a scratch preview clone when `actual_time > committed_time` so rejected SPICE steps NEVER
    /// double-advance the AVR CPU!
    extern "C" fn cb_get_vsrc_data(
        v_out: *mut f64,
        actual_time: f64,
        src_name: *mut c_char,
        _id: c_int,
        user: *mut c_void,
    ) -> c_int {
        let _ = std::panic::catch_unwind(|| {
            if v_out.is_null() || src_name.is_null() || user.is_null() {
                return;
            }
            let name = unsafe { CStr::from_ptr(src_name) }
                .to_string_lossy()
                .to_ascii_lowercase();
            let state = unsafe { &*(user.cast::<Mutex<CallbackState>>()) };
            let Ok(mut guard) = state.lock() else {
                return;
            };
            let CallbackState {
                mcus,
                devices,
                vsrc_map,
                base_s,
                ..
            } = &mut *guard;
            let actual_time = actual_time + *base_s;
            let Some(&(speaker, is_conductance)) = vsrc_map.get(&name) else {
                return;
            };
            let drive = match speaker {
                Speaker::Mcu(k, pin) => mcus[k].at(actual_time).drive(pin),
                Speaker::Device(k, pin) => devices[k].drive(pin, actual_time),
            };
            unsafe {
                *v_out = if is_conductance {
                    drive.conductance_s
                } else {
                    drive.voltage_v
                };
            }
        });
        0
    }

    /// Asked before each step how long it may be. The time so far is settled (`loc` 0, no redo).
    extern "C" fn cb_get_sync_data(
        actual_time: f64,
        delta_time: *mut f64,
        _old_delta: f64,
        redostep: c_int,
        _id: c_int,
        loc: c_int,
        user: *mut c_void,
    ) -> c_int {
        let _ = std::panic::catch_unwind(|| {
            if user.is_null() || redostep != 0 || loc != 0 || actual_time <= 0.0 {
                return;
            }
            let state = unsafe { &*(user.cast::<Mutex<CallbackState>>()) };
            if let Ok(mut guard) = state.lock() {
                let actual_time = actual_time + guard.base_s;
                for inst in &mut guard.mcus {
                    if actual_time > inst.mcu.sim_time_s() {
                        inst.mcu.advance_to_time(actual_time);
                        inst.ahead = None;
                    }
                }
                if !delta_time.is_null() {
                    let step = unsafe { *delta_time };
                    let edge = guard.edge_s;
                    let shorter = guard.devices.iter().fold(step, |s, d| d.step(s, edge));
                    let shorter = guard.mcus.iter_mut().fold(shorter, |step, inst| {
                        inst.until_a_pin_switches(actual_time, step, edge)
                    });
                    if shorter > 0.0 && shorter < step {
                        unsafe { *delta_time = shorter };
                    }
                }
            }
        });
        0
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
        /// End of the loaded circuit's transient analysis.
        stop_s: Option<f64>,
        version_str: String,
    }

    /// The command that loads a code model. Unquoted, ngspice would split a path at its spaces, as in
    /// `C:\Program Files`, and it reads a backslash as an escape.
    fn load_codemodel(path: &Path) -> String {
        let path = path.display().to_string();
        let path = if cfg!(windows) {
            path.replace('\\', "/")
        } else {
            path
        };
        format!("codemodel '{path}'")
    }

    /// Windows looks for the libraries that `ngspice.dll` needs next to this program and not next to
    /// the DLL, where KiCad and ngspice put them, unless asked to.
    #[cfg(windows)]
    unsafe fn open_library(path: &Path) -> Result<Library, libloading::Error> {
        use libloading::os::windows;
        // SAFETY: the caller vouches for the library.
        unsafe { windows::Library::load_with_flags(path, windows::LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map(Library::from)
    }

    #[cfg(not(windows))]
    unsafe fn open_library(path: &Path) -> Result<Library, libloading::Error> {
        // SAFETY: the caller vouches for the library.
        unsafe { Library::new(path) }
    }

    impl NgSpiceEngine {
        pub fn load(lib_path: &Path) -> Result<Self, String> {
            // SAFETY: loading user/KiCad-installed libngspice shared library via libloading.
            // Note: Worker process is spawned by parent inside an isolated empty temp `cwd` with
            // trusted `SPICE_SCRIPTS` so project-local `.spiceinit` files can never execute during
            // `ngSpice_Init()` (`NFR-SEC-01`). Do NOT call `ngSpice_nospiceinit()` before
            // `ngSpice_Init()` because ngspice's `cp_vset` dereferences `ft_sim` prior to init.
            let lib = unsafe { open_library(lib_path) }
                .map_err(|e| format!("failed to load {}: {e}", lib_path.display()))?;

            let fn_init: FnInit = unsafe {
                let sym: Symbol<'_, FnInit> = lib
                    .get(b"ngSpice_Init\0")
                    .map_err(|e| format!("missing ngSpice_Init: {e}"))?;
                *sym
            };
            let fn_init_sync: Option<FnInitSync> = unsafe {
                lib.get::<FnInitSync>(b"ngSpice_Init_Sync\0")
                    .ok()
                    .map(|s| *s)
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
                    mcus: Vec::new(),
                    devices: Vec::new(),
                    vsrc_map: HashMap::new(),
                    listeners: HashMap::new(),
                    heard: Heard::default(),
                    edge_s: EDGE_S,
                    chips: Chips::default(),
                    base_s: 0.0,
                })));
            let user_ptr = std::ptr::from_ref(cb_state).cast::<c_void>().cast_mut();

            let rc = unsafe {
                fn_init(
                    Some(cb_send_char),
                    Some(cb_send_stat),
                    Some(cb_controlled_exit),
                    Some(cb_send_data),
                    Some(cb_send_init_data),
                    None,
                    user_ptr,
                )
            };
            if rc != 0 {
                return Err(format!("ngSpice_Init returned non-zero status {rc}"));
            }
            if let Some(init_sync) = fn_init_sync {
                let mut ident: c_int = 0;
                let _ = unsafe {
                    init_sync(
                        Some(cb_get_vsrc_data),
                        None,
                        Some(cb_get_sync_data),
                        &raw mut ident,
                        user_ptr,
                    )
                };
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
                stop_s: None,
                version_str: String::new(),
            };
            // Pre-load trusted standard XSPICE codemodels (`spice2poly`, `analog`, `digital`,
            // `table`, `xtradev`, `xtraevt`). When Probio's zero-setup bundled runtime is active,
            // load ONLY the SHA-256-verified codemodel list; otherwise fall back to KiCad / system.
            let env = probio_sim::discover_environment();
            if env.bundled_runtime_verified && !env.verified_codemodels.is_empty() {
                for path in &env.verified_codemodels {
                    if path.is_file() {
                        let _ = eng.command(&load_codemodel(path));
                    }
                }
            } else {
                let xspice_dir = std::env::var_os("PROBIO_XSPICE_DIR")
                    .map(std::path::PathBuf::from)
                    .or(env.xspice_codemodels_dir);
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
                            let _ = eng.command(&load_codemodel(&path));
                        }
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
            chips: &Chips,
        ) -> Result<(SignalDatabase, String, ChipStates), (String, String)> {
            self.clear_log();
            self.install_chips(chips).map_err(|e| (e, String::new()))?;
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
            self.stop_s = stop_time(deck);

            let run_rc = self.command("run").map_err(|e| (e, self.take_log().0))?;
            let (log, fatal) = self.take_log();
            if run_rc != 0 || fatal.is_some() {
                return Err((format!("ngspice run failed (code {run_rc})"), log));
            }

            let db = self
                .extract_current_plot()
                .and_then(|db| gave_up(&log, &db, self.stop_s).map_or(Ok(db), Err))
                .map_err(|e| (solver_failure(&log).unwrap_or(e), log.clone()))?;
            let states = self.chip_states();
            Ok((db, log, states))
        }

        fn install_chips(&self, chips: &Chips) -> Result<(), String> {
            if chips.resume && self.resume_chips(chips) {
                return Ok(());
            }
            let mut mcus = Vec::with_capacity(chips.mcus.len());
            let mut vsrc_map = HashMap::new();
            let mut listeners: HashMap<String, Vec<Listener>> = HashMap::new();
            let mut listen = |node: &str, listener| {
                let node = node.to_ascii_lowercase();
                listeners.entry(node).or_default().push(listener);
            };
            for (idx, spec) in chips.mcus.iter().enumerate() {
                let mcu = McuCore::from_spec(spec)
                    .map_err(|e| format!("MCU `{}` Intel HEX load error: {e}", spec.reference))?;
                let mut watched_pins = Vec::new();
                let mut pins = Vec::new();
                let safe_ref = probio_sim::sanitize_node_name(&spec.reference).to_ascii_lowercase();
                for (pin, node) in &spec.pin_nodes {
                    listen(node, Listener::Mcu(idx, pin.clone()));
                    watched_pins.push(pin.clone());
                    if is_mcu_gpio_pin(pin) {
                        let pin_l = pin.to_ascii_lowercase();
                        let id = mcu.pin(pin);
                        pins.push(id);
                        vsrc_map.insert(
                            format!("v_mcu_v_{safe_ref}_{pin_l}"),
                            (Speaker::Mcu(idx, id), false),
                        );
                        vsrc_map.insert(
                            format!("v_mcu_g_{safe_ref}_{pin_l}"),
                            (Speaker::Mcu(idx, id), true),
                        );
                    }
                }
                if let Some(watch) = &spec.watch {
                    listen(&watch.net, Listener::Watch(idx));
                }
                mcus.push(ActiveMcuInstance {
                    reference: spec.reference.clone(),
                    mcu,
                    ahead: None,
                    pins,
                    typed: spec.uart_rx_input.clone(),
                    watched_pins,
                    symbols: spec.symbols.clone(),
                    watch: spec.watch.clone(),
                    watched: None,
                    moments: Vec::new(),
                    moment_count: 0,
                    short_steps: 0,
                });
            }
            let mut devices = Vec::with_capacity(chips.devices.len());
            for spec in &chips.devices {
                let idx = devices.len();
                let Some(device) = Device::new(spec) else {
                    continue;
                };
                let safe_ref = probio_sim::sanitize_node_name(&spec.reference).to_ascii_lowercase();
                for (pin, (_, node)) in spec.pins.iter().enumerate() {
                    listen(node, Listener::Device(idx, pin));
                    let speaker = Speaker::Device(idx, pin);
                    vsrc_map.insert(format!("v_mcu_v_{safe_ref}_p{pin}"), (speaker, false));
                    vsrc_map.insert(format!("v_mcu_g_{safe_ref}_p{pin}"), (speaker, true));
                }
                devices.push(device);
            }
            // What answers has to see each clock of the fastest bus the chips have.
            let clock = chips.mcus.iter().map(|m| m.f_cpu_hz).fold(0.0, f64::max);
            let edge_s = if devices.is_empty() || clock <= 0.0 {
                EDGE_S
            } else {
                (0.25 / clock).clamp(8e-9, EDGE_S)
            };
            if let Ok(mut g) = self.cb_state.lock() {
                g.mcus = mcus;
                g.devices = devices;
                g.vsrc_map = vsrc_map;
                g.listeners = listeners;
                g.heard = Heard::default();
                g.edge_s = edge_s;
                g.chips = chips.clone();
                g.base_s = 0.0;
            }
            Ok(())
        }

        /// Whether the chips of the last run could go on in this one.
        fn resume_chips(&self, chips: &Chips) -> bool {
            let Ok(mut guard) = self.cb_state.lock() else {
                return false;
            };
            let g = &mut *guard;
            if !chips.are_those_of(&g.chips) || g.devices.len() != chips.devices.len() {
                return false;
            }
            let times = g.mcus.iter().map(|m| m.mcu.sim_time_s());
            g.base_s = times
                .chain(g.devices.iter().map(Device::time_s))
                .fold(0.0, f64::max);
            for (inst, spec) in g.mcus.iter_mut().zip(&chips.mcus) {
                inst.mcu.queue_uart_rx(spec.uart_rx_input.as_bytes());
                inst.watch.clone_from(&spec.watch);
                inst.ahead = None;
                inst.watched = None;
                inst.short_steps = 0;
            }
            for (device, spec) in g.devices.iter_mut().zip(&chips.devices) {
                device.set_senses(&spec.settings);
            }
            // A net may be watched that was not before.
            for all in g.listeners.values_mut() {
                all.retain(|l| !matches!(l, Listener::Watch(_)));
            }
            for (idx, spec) in chips.mcus.iter().enumerate() {
                if let Some(watch) = &spec.watch {
                    let node = watch.net.to_ascii_lowercase();
                    let heard = g.listeners.entry(node).or_default();
                    heard.push(Listener::Watch(idx));
                }
            }
            g.heard = Heard::default();
            true
        }

        fn reset_chips_for_rerun(&self) {
            if let Ok(mut g) = self.cb_state.lock() {
                g.heard = Heard::default();
                g.base_s = 0.0;
                for device in &mut g.devices {
                    device.reset();
                }
                for inst in &mut g.mcus {
                    inst.mcu.reset_epoch();
                    inst.mcu.queue_uart_rx(inst.typed.as_bytes());
                    inst.ahead = None;
                    inst.watched = None;
                    inst.moments.clear();
                    inst.moment_count = 0;
                    inst.short_steps = 0;
                }
            }
        }

        fn chip_states(&self) -> ChipStates {
            let Ok(g) = self.cb_state.lock() else {
                return ChipStates::default();
            };
            ChipStates {
                devices: g.devices.iter().map(Device::state).collect(),
                mcus: g
                    .mcus
                    .iter()
                    .map(|i| {
                        let mut t = i.mcu.telemetry(&i.reference, &i.watched_pins);
                        if !i.symbols.is_empty() {
                            t.pc_symbol = resolve_symbol_for_pc(&i.symbols, t.pc_word);
                        }
                        t.moments.clone_from(&i.moments);
                        t.moment_count = i.moment_count;
                        if i.short_steps >= MOST_SHORT_STEPS {
                            t.not_simulated.push(
                                "Sharp edges on its pins, after the first 100000. Run a shorter time to see them"
                                    .to_string(),
                            );
                        }
                        t
                    })
                    .collect(),
            }
        }

        /// Fast warm-worker Bench Knob path (`alterparam` + `reset` + `destroy all` + `run`).
        pub fn alter_param_and_rerun(
            &mut self,
            param_name: &str,
            value: f64,
        ) -> Result<(SignalDatabase, String, ChipStates), (String, String)> {
            if !self.has_loaded_circuit {
                return Err((
                    "no circuit loaded in warm worker".to_string(),
                    String::new(),
                ));
            }
            self.clear_log();
            self.reset_chips_for_rerun();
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
            let db = self
                .extract_current_plot()
                .and_then(|db| gave_up(&log, &db, self.stop_s).map_or(Ok(db), Err))
                .map_err(|e| (solver_failure(&log).unwrap_or(e), log.clone()))?;
            let states = self.chip_states();
            Ok((db, log, states))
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
                // A failed analysis leaves an empty plot behind; that is not a result.
                if let Ok(mut p) = self.extract_named_plot(&plot_name) {
                    p.drop_end_sliver();
                    if !p.x.is_empty() {
                        plots.push(p);
                    }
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

    /// What to say when the run ended before its time. ngspice reports success all the same, and the
    /// part it did solve would pass for the whole. Rounding also makes it give up at the very end,
    /// which is harmless.
    fn gave_up(log: &str, db: &SignalDatabase, stop_s: Option<f64>) -> Option<String> {
        let stop_s = stop_s.filter(|_| log.contains("simulation(s) aborted"))?;
        let at = db.plots.first()?.x.last().copied()?;
        (at < 0.99 * stop_s).then(|| format!("the simulation stopped at {at:e} of {stop_s:e} s"))
    }

    /// The end time of a transient analysis.
    fn stop_time(deck: &str) -> Option<f64> {
        let line = deck.lines().find(|l| l.starts_with(".tran "))?;
        let stop = line.split_whitespace().nth(2)?;
        probio_core::value::parse_engineering_value(stop)
            .ok()
            .map(|v| v.value)
    }

    /// The reason ngspice gave for not producing data, if it gave one.
    fn solver_failure(log: &str) -> Option<String> {
        let line = |needle: &str| {
            log.lines()
                .map(|l| l.trim_start_matches("stderr ").trim())
                .find(|l| l.contains(needle))
        };
        let reason = line("doAnalyses:").or_else(|| line("Error:"))?;
        Some(format!("ngspice could not solve this circuit: {reason}"))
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

    #[cfg(test)]
    mod tests {
        use super::{gave_up, stop_time, SignalDatabase};

        #[test]
        fn only_a_run_that_ends_early_gave_up() {
            let deck = "* t\nR1 a 0 1k\n.tran 1e-6 2m 0\n.end";
            assert_eq!(stop_time(deck), Some(2e-3));
            assert_eq!(stop_time("* t\n.ac dec 10 1 1k\n.end"), None);
            let upto = |x: f64| -> SignalDatabase {
                serde_json::from_value(serde_json::json!({"plots": [{
                    "title": "", "plot_name": "tran1", "is_complex": false, "x_name": "time",
                    "x_unit": "Second", "x": [0.0, x], "traces": []
                }]}))
                .unwrap()
            };
            let log = "doAnalyses: TRAN:  Timestep too small\nrun simulation(s) aborted";
            assert!(gave_up(log, &upto(1e-3), Some(2e-3)).is_some());
            assert!(gave_up(log, &upto(0.0), Some(2e-3)).is_some());
            assert!(gave_up(log, &upto(1.9999e-3), Some(2e-3)).is_none());
            assert!(gave_up("fine", &upto(1e-3), Some(2e-3)).is_none());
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

    let loaded = lib_path.as_deref().map_or_else(
        || Err("libngspice shared library not found on this host".to_string()),
        ngspice_ffi::NgSpiceEngine::load,
    );
    // Why there is no engine is told to whoever asks for a simulation.
    let (mut engine, no_engine) = match loaded {
        Ok(engine) => (Some(engine), String::new()),
        Err(reason) => (None, reason),
    };
    let backend_name = if engine.is_some() {
        "libngspice-ffi"
    } else {
        "unavailable"
    };

    let mut hb_file = open_heartbeat_file();
    let mut seq: u32 = 2;
    let mut runs_completed: u64 = 0;

    let stdin = io::stdin();
    let mut stdout = BufWriter::with_capacity(128 * 1024, io::stdout());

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
                if write_worker_response_frame(&mut stdout, &resp).is_err() {
                    break;
                }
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
                chips,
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
                            match eng.run_deck(&clean_deck, &chips) {
                                Ok((db, console_log, chip_states)) => {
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
                                        chip_states,
                                    }
                                }
                                Err((message, console_log)) => WorkerResponse::Err {
                                    message,
                                    console_log,
                                },
                            }
                        } else {
                            WorkerResponse::Err {
                                message: no_engine.clone(),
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
                        Ok((db, console_log, chip_states)) => {
                            runs_completed += 1;
                            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                            WorkerResponse::Ok {
                                database: db,
                                console_log,
                                elapsed_ms,
                                runs_completed,
                                chip_states,
                            }
                        }
                        Err((message, console_log)) => WorkerResponse::Err {
                            message,
                            console_log,
                        },
                    }
                } else {
                    WorkerResponse::Err {
                        message: no_engine.clone(),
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

        if write_worker_response_frame(&mut stdout, &response).is_err() {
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
