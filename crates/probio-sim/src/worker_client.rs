//! Crash-isolated out-of-process `probio-sim-worker` client, shared heartbeat crash-attribution
//! slot (`ADR-0003`, `NFR-REL-01`), length-prefixed binary waveform IPC framing, and warm-worker
//! protocol types.

use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use probio_core::signal::{PlotData, SignalDatabase, Trace, TraceValues};
use probio_core::{TraceId, Unit};
use probio_mcu::{McuRunSpec, McuTelemetry};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Shared 80-byte binary heartbeat layout written by `probio-sim-worker` and read by parent
/// after `SIGSEGV`/`SIGABRT`/`SIGKILL` for structured Crash Recovery Cards (`SRS §3.9`).
///
/// Format (little-endian):
/// - `[0..4]`:   `u32` sequence counter (even = stable, odd = update in progress)
/// - `[4..12]`:  `f64` simulation time `t` in seconds
/// - `[12..16]`: `u32` suspect string byte length (<= 64)
/// - `[16..80]`: `[u8; 64]` UTF-8 suspect label (e.g. `M1` or `tran_step`)
pub const HEARTBEAT_SLOT_BYTES: usize = 80;

/// Binary frame magic prefix written by `probio-sim-worker` on stdout.
pub const WORKER_FRAME_MAGIC: [u8; 4] = *b"PRB1";

const FRAME_KIND_PONG: u8 = 1;
const FRAME_KIND_ERR: u8 = 2;
const FRAME_KIND_OK_BIN: u8 = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeartbeatSnapshot {
    pub seq: u32,
    pub sim_time_s: f64,
    pub suspect: String,
}

/// Write a heartbeat update to the shared heartbeat file slot.
pub fn write_heartbeat_slot(
    file: &mut File,
    seq: u32,
    sim_time_s: f64,
    suspect: &str,
) -> std::io::Result<()> {
    let mut buf = [0_u8; HEARTBEAT_SLOT_BYTES];
    let stable_seq = seq & !1_u32;
    buf[0..4].copy_from_slice(&stable_seq.to_le_bytes());
    buf[4..12].copy_from_slice(&sim_time_s.to_le_bytes());
    let sb = suspect.as_bytes();
    let len = sb.len().min(64);
    buf[12..16].copy_from_slice(&(u32::try_from(len).unwrap_or(64)).to_le_bytes());
    buf[16..16 + len].copy_from_slice(&sb[..len]);
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&buf)?;
    file.flush()
}

/// Read the last recorded worker heartbeat from disk after a crash or forced kill.
#[must_use]
pub fn read_heartbeat_slot(path: &Path) -> Option<HeartbeatSnapshot> {
    let mut f = File::open(path).ok()?;
    let mut buf = [0_u8; HEARTBEAT_SLOT_BYTES];
    f.read_exact(&mut buf).ok()?;
    let seq = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let sim_time_s = f64::from_le_bytes([
        buf[4], buf[5], buf[6], buf[7], buf[8], buf[9], buf[10], buf[11],
    ]);
    let len = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
    let clamped = len.min(64);
    let suspect = String::from_utf8_lossy(&buf[16..16 + clamped]).to_string();
    Some(HeartbeatSnapshot {
        seq,
        sim_time_s,
        suspect,
    })
}

/// JSON-RPC request sent from parent to `probio-sim-worker` over stdin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum WorkerCommand {
    Ping,
    RunDeck {
        deck: String,
        suspect_hint: String,
        #[serde(default)]
        allowed_roots: Vec<PathBuf>,
        #[serde(default)]
        project_dir: Option<PathBuf>,
        #[serde(default)]
        mcus: Vec<McuRunSpec>,
    },
    AlterParamAndRerun {
        param_name: String,
        value: f64,
        suspect_hint: String,
    },
    /// Deterministic self-abort command strictly for automated crash-recovery tests.
    SimulateCrash {
        sim_time_s: f64,
        suspect: String,
    },
    Quit,
}

/// Response sent from `probio-sim-worker` to parent over stdout using length-prefixed binary
/// waveform frames (`PRB1`) so `Vec<f64>` trace payloads never undergo ASCII JSON conversion.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WorkerResponse {
    Pong {
        engine: String,
        backend: String,
        runs_completed: u64,
        #[serde(default)]
        engine_version: String,
    },
    Ok {
        database: SignalDatabase,
        console_log: String,
        elapsed_ms: f64,
        runs_completed: u64,
        #[serde(default)]
        mcu_telemetry: Vec<McuTelemetry>,
    },
    Err {
        message: String,
        console_log: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
struct TraceMeta {
    id: TraceId,
    name: String,
    unit: Unit,
    is_complex: bool,
    len: usize,
}

#[derive(Debug, Serialize, Deserialize)]
struct PlotMeta {
    title: String,
    plot_name: String,
    is_complex: bool,
    x_name: String,
    x_unit: Unit,
    x_len: usize,
    traces: Vec<TraceMeta>,
}

#[derive(Debug, Serialize, Deserialize)]
struct OkFrameMeta {
    console_log: String,
    elapsed_ms: f64,
    runs_completed: u64,
    #[serde(default)]
    mcu_telemetry: Vec<McuTelemetry>,
    plots: Vec<PlotMeta>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PongFrameBody {
    engine: String,
    backend: String,
    runs_completed: u64,
    #[serde(default)]
    engine_version: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ErrFrameBody {
    message: String,
    console_log: String,
}

/// Encode a `WorkerResponse` into a length-prefixed binary frame (`PRB1`) with raw little-endian
/// `f64` waveform payloads directly after the compact metadata header.
pub fn write_worker_response_frame<W: Write>(
    writer: &mut W,
    resp: &WorkerResponse,
) -> std::io::Result<()> {
    writer.write_all(&WORKER_FRAME_MAGIC)?;
    match resp {
        WorkerResponse::Pong {
            engine,
            backend,
            runs_completed,
            engine_version,
        } => {
            writer.write_all(&[FRAME_KIND_PONG])?;
            let body = serde_json::to_vec(&PongFrameBody {
                engine: engine.clone(),
                backend: backend.clone(),
                runs_completed: *runs_completed,
                engine_version: engine_version.clone(),
            })
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            let len = u32::try_from(body.len()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "pong frame too large")
            })?;
            writer.write_all(&len.to_le_bytes())?;
            writer.write_all(&body)?;
        }
        WorkerResponse::Err {
            message,
            console_log,
        } => {
            writer.write_all(&[FRAME_KIND_ERR])?;
            let body = serde_json::to_vec(&ErrFrameBody {
                message: message.clone(),
                console_log: console_log.clone(),
            })
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            let len = u32::try_from(body.len()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "err frame too large")
            })?;
            writer.write_all(&len.to_le_bytes())?;
            writer.write_all(&body)?;
        }
        WorkerResponse::Ok {
            database,
            console_log,
            elapsed_ms,
            runs_completed,
            mcu_telemetry,
        } => {
            writer.write_all(&[FRAME_KIND_OK_BIN])?;
            let mut total_f64s: u64 = 0;
            let mut plot_metas = Vec::with_capacity(database.plots.len());
            for p in &database.plots {
                total_f64s = total_f64s.saturating_add(u64::try_from(p.x.len()).unwrap_or(0));
                let mut trace_metas = Vec::with_capacity(p.traces.len());
                for tr in &p.traces {
                    let (is_complex, len, f64_count) = match &tr.values {
                        TraceValues::Real(v) => (false, v.len(), v.len()),
                        TraceValues::Complex(v) => (true, v.len(), v.len().saturating_mul(2)),
                    };
                    total_f64s = total_f64s.saturating_add(u64::try_from(f64_count).unwrap_or(0));
                    trace_metas.push(TraceMeta {
                        id: tr.id,
                        name: tr.name.clone(),
                        unit: tr.unit,
                        is_complex,
                        len,
                    });
                }
                plot_metas.push(PlotMeta {
                    title: p.title.clone(),
                    plot_name: p.plot_name.clone(),
                    is_complex: p.is_complex,
                    x_name: p.x_name.clone(),
                    x_unit: p.x_unit,
                    x_len: p.x.len(),
                    traces: trace_metas,
                });
            }
            let meta = OkFrameMeta {
                console_log: console_log.clone(),
                elapsed_ms: *elapsed_ms,
                runs_completed: *runs_completed,
                mcu_telemetry: mcu_telemetry.clone(),
                plots: plot_metas,
            };
            let meta_bytes = serde_json::to_vec(&meta)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            let meta_len = u32::try_from(meta_bytes.len()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "metadata too large")
            })?;
            let payload_bytes = total_f64s.saturating_mul(8);
            writer.write_all(&meta_len.to_le_bytes())?;
            writer.write_all(&meta_bytes)?;
            writer.write_all(&payload_bytes.to_le_bytes())?;

            let mut scratch = Vec::with_capacity(65_536);
            for p in &database.plots {
                write_f64_slice_le(writer, &p.x, &mut scratch)?;
                for tr in &p.traces {
                    match &tr.values {
                        TraceValues::Real(v) => write_f64_slice_le(writer, v, &mut scratch)?,
                        TraceValues::Complex(pairs) => {
                            scratch.clear();
                            let chunk_pairs = 4096;
                            for chunk in pairs.chunks(chunk_pairs) {
                                scratch.clear();
                                for &(re, im) in chunk {
                                    scratch.extend_from_slice(&re.to_le_bytes());
                                    scratch.extend_from_slice(&im.to_le_bytes());
                                }
                                writer.write_all(&scratch)?;
                            }
                        }
                    }
                }
            }
        }
    }
    writer.flush()
}

fn write_f64_slice_le<W: Write>(
    writer: &mut W,
    vals: &[f64],
    scratch: &mut Vec<u8>,
) -> std::io::Result<()> {
    const CHUNK_FLOATS: usize = 8192;
    for chunk in vals.chunks(CHUNK_FLOATS) {
        scratch.clear();
        for &v in chunk {
            scratch.extend_from_slice(&v.to_le_bytes());
        }
        writer.write_all(scratch)?;
    }
    Ok(())
}

fn read_f64_vec_le<R: Read>(reader: &mut R, len: usize) -> std::io::Result<Vec<f64>> {
    let mut raw = vec![0_u8; len.saturating_mul(8)];
    reader.read_exact(&mut raw)?;
    let mut out = Vec::with_capacity(len);
    for chunk in raw.chunks_exact(8) {
        out.push(f64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]));
    }
    Ok(out)
}

fn read_complex_vec_le<R: Read>(reader: &mut R, len: usize) -> std::io::Result<Vec<(f64, f64)>> {
    let mut raw = vec![0_u8; len.saturating_mul(16)];
    reader.read_exact(&mut raw)?;
    let mut out = Vec::with_capacity(len);
    for chunk in raw.chunks_exact(16) {
        let re = f64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        let im = f64::from_le_bytes([
            chunk[8], chunk[9], chunk[10], chunk[11], chunk[12], chunk[13], chunk[14], chunk[15],
        ]);
        out.push((re, im));
    }
    Ok(out)
}

/// Decode one length-prefixed binary `WorkerResponse` frame (`PRB1`) from a reader.
/// Returns `Ok(None)` on clean EOF at a frame boundary.
pub fn read_worker_response_frame<R: Read>(
    reader: &mut R,
) -> std::io::Result<Option<WorkerResponse>> {
    let mut magic = [0_u8; 4];
    let mut first = [0_u8; 1];
    if reader.read(&mut first)? == 0 {
        return Ok(None);
    }
    magic[0] = first[0];
    reader.read_exact(&mut magic[1..])?;
    if magic != WORKER_FRAME_MAGIC {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid worker binary frame magic: {magic:?}"),
        ));
    }
    let mut kind = [0_u8; 1];
    reader.read_exact(&mut kind)?;
    match kind[0] {
        FRAME_KIND_PONG => {
            let mut len_b = [0_u8; 4];
            reader.read_exact(&mut len_b)?;
            let len = u32::from_le_bytes(len_b) as usize;
            let mut body = vec![0_u8; len];
            reader.read_exact(&mut body)?;
            let parsed: PongFrameBody = serde_json::from_slice(&body)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            Ok(Some(WorkerResponse::Pong {
                engine: parsed.engine,
                backend: parsed.backend,
                runs_completed: parsed.runs_completed,
                engine_version: parsed.engine_version,
            }))
        }
        FRAME_KIND_ERR => {
            let mut len_b = [0_u8; 4];
            reader.read_exact(&mut len_b)?;
            let len = u32::from_le_bytes(len_b) as usize;
            let mut body = vec![0_u8; len];
            reader.read_exact(&mut body)?;
            let parsed: ErrFrameBody = serde_json::from_slice(&body)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            Ok(Some(WorkerResponse::Err {
                message: parsed.message,
                console_log: parsed.console_log,
            }))
        }
        FRAME_KIND_OK_BIN => {
            let mut meta_len_b = [0_u8; 4];
            reader.read_exact(&mut meta_len_b)?;
            let meta_len = u32::from_le_bytes(meta_len_b) as usize;
            let mut meta_buf = vec![0_u8; meta_len];
            reader.read_exact(&mut meta_buf)?;
            let meta: OkFrameMeta = serde_json::from_slice(&meta_buf)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

            let mut payload_len_b = [0_u8; 8];
            reader.read_exact(&mut payload_len_b)?;
            let expected_payload = u64::from_le_bytes(payload_len_b);

            let mut actual_payload: u64 = 0;
            let mut plots = Vec::with_capacity(meta.plots.len());
            for pm in meta.plots {
                let x = read_f64_vec_le(reader, pm.x_len)?;
                actual_payload =
                    actual_payload.saturating_add(u64::try_from(pm.x_len).unwrap_or(0) * 8);
                let mut traces = Vec::with_capacity(pm.traces.len());
                for tm in pm.traces {
                    let values = if tm.is_complex {
                        actual_payload =
                            actual_payload.saturating_add(u64::try_from(tm.len).unwrap_or(0) * 16);
                        TraceValues::Complex(read_complex_vec_le(reader, tm.len)?)
                    } else {
                        actual_payload =
                            actual_payload.saturating_add(u64::try_from(tm.len).unwrap_or(0) * 8);
                        TraceValues::Real(read_f64_vec_le(reader, tm.len)?)
                    };
                    traces.push(Trace {
                        id: tm.id,
                        name: tm.name,
                        unit: tm.unit,
                        values,
                    });
                }
                plots.push(PlotData {
                    title: pm.title,
                    plot_name: pm.plot_name,
                    is_complex: pm.is_complex,
                    x_name: pm.x_name,
                    x_unit: pm.x_unit,
                    x,
                    traces,
                });
            }
            if actual_payload != expected_payload {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "binary frame payload size mismatch: expected {expected_payload}B, read {actual_payload}B"
                    ),
                ));
            }
            Ok(Some(WorkerResponse::Ok {
                database: SignalDatabase { plots },
                console_log: meta.console_log,
                elapsed_ms: meta.elapsed_ms,
                runs_completed: meta.runs_completed,
                mcu_telemetry: meta.mcu_telemetry,
            }))
        }
        other => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("unknown worker frame kind {other}"),
        )),
    }
}

/// Structured crash attribution returned when `probio-sim-worker` dies unexpectedly (`SRS §3.9`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerCrashReport {
    pub exit_detail: String,
    pub sim_time_s: f64,
    pub suspect: String,
}

#[derive(Debug, Error)]
pub enum WorkerError {
    #[error("I/O error communicating with worker: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON protocol error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("simulation engine error: {message}")]
    Engine {
        message: String,
        console_log: String,
    },
    #[error("worker crashed ({}) at t={:e}s, suspect={}", .0.exit_detail, .0.sim_time_s, .0.suspect)]
    Crashed(WorkerCrashReport),
    #[error("simulation timed out after {0} ms (runaway solver terminated)")]
    Timeout(u64),
    #[error("simulation cancelled by user")]
    Cancelled,
}

/// Persistent warm out-of-process `probio-sim-worker` supervisor.
///
/// Guarantees:
/// - Spawns inside an **isolated empty temp `cwd`** with trusted `SPICE_SCRIPTS` so cloned-repo
///   `.spiceinit` files can NEVER execute (`NFR-SEC-01`).
/// - Streams waveform traces over stdout as length-prefixed binary `PRB1` frames (raw LE `f64`).
/// - Keeps `libngspice` warm across runs (`alterparam + reset + destroy all`) for `< 50 ms`
///   Bench Knob responsiveness.
/// - Supports lock-free `AtomicBool` cancellation for instant `stop_simulation`.
/// - Reads the shared heartbeat slot on unexpected worker death for structured Crash Recovery.
#[derive(Debug)]
pub struct WarmWorkerClient {
    worker_bin: PathBuf,
    libngspice_path: Option<PathBuf>,
    sandbox_dir: PathBuf,
    heartbeat_path: PathBuf,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout_rx: Option<mpsc::Receiver<std::io::Result<WorkerResponse>>>,
    runs_since_spawn: u64,
    max_runs_before_recycle: u64,
    timeout_ms: u64,
    allowed_roots: Vec<PathBuf>,
    project_dir: Option<PathBuf>,
}

impl WarmWorkerClient {
    /// Spawn a fresh warm worker process inside an isolated temp sandbox.
    pub fn spawn(
        worker_bin: PathBuf,
        libngspice_path: Option<PathBuf>,
    ) -> Result<Self, WorkerError> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let tid = format!("{:?}", std::thread::current().id())
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>();
        let sandbox_dir = std::env::temp_dir().join(format!(
            "probio_worker_sandbox_{}_{}_{}",
            std::process::id(),
            tid,
            stamp
        ));
        fs::create_dir_all(&sandbox_dir)?;
        let heartbeat_path = sandbox_dir.join("heartbeat.slot");
        let mut hb_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&heartbeat_path)?;
        write_heartbeat_slot(&mut hb_file, 0, 0.0, "idle")?;

        let mut client = Self {
            worker_bin,
            libngspice_path,
            sandbox_dir,
            heartbeat_path,
            child: None,
            stdin: None,
            stdout_rx: None,
            runs_since_spawn: 0,
            max_runs_before_recycle: 250,
            timeout_ms: 30_000,
            allowed_roots: Vec::new(),
            project_dir: None,
        };
        client.ensure_spawned()?;
        Ok(client)
    }

    /// Configure authorized `.include`/`.lib` root directories and `${KIPRJMOD}` project dir.
    pub fn set_include_policy(
        &mut self,
        project_dir: Option<PathBuf>,
        allowed_roots: Vec<PathBuf>,
    ) {
        self.project_dir = project_dir;
        self.allowed_roots = allowed_roots;
    }

    /// Configure per-command solver timeout in milliseconds (default: 30,000 ms).
    pub const fn set_timeout_ms(&mut self, timeout_ms: u64) {
        self.timeout_ms = timeout_ms;
    }

    /// Return the OS PID of the currently spawned worker child process, if alive.
    #[must_use]
    pub fn child_pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    fn ensure_spawned(&mut self) -> Result<(), WorkerError> {
        if self.child.is_some() {
            return Ok(());
        }
        let trusted_scripts = self.sandbox_dir.join("trusted_spinit");
        fs::create_dir_all(&trusted_scripts)?;

        let mut cmd = Command::new(&self.worker_bin);
        cmd.current_dir(&self.sandbox_dir)
            .env("SPICE_SCRIPTS", &trusted_scripts)
            .env("PROBIO_HEARTBEAT_FILE", &self.heartbeat_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(lib) = &self.libngspice_path {
            cmd.env("PROBIO_LIBNGSPICE", lib);
        }
        if let Some(xspice_dir) = crate::discover_environment().xspice_codemodels_dir {
            cmd.env("PROBIO_XSPICE_DIR", xspice_dir);
        }

        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take();
        let stdout: Option<ChildStdout> = child.stdout.take();
        let rx = stdout.map(|out| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut reader = BufReader::with_capacity(128 * 1024, out);
                loop {
                    match read_worker_response_frame(&mut reader) {
                        Ok(None) => break,
                        Ok(Some(resp)) => {
                            if tx.send(Ok(resp)).is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            break;
                        }
                    }
                }
            });
            rx
        });
        self.child = Some(child);
        self.stdin = stdin;
        self.stdout_rx = rx;
        self.runs_since_spawn = 0;
        Ok(())
    }

    /// Execute one command against the live warm worker with timeout enforcement.
    pub fn send(&mut self, req: &WorkerCommand) -> Result<WorkerResponse, WorkerError> {
        self.send_with_cancel(req, None)
    }

    /// Execute one command with optional lock-free cancellation polling (`<= 25 ms` abort latency).
    pub fn send_with_cancel(
        &mut self,
        req: &WorkerCommand,
        cancel: Option<&AtomicBool>,
    ) -> Result<WorkerResponse, WorkerError> {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(WorkerError::Cancelled);
        }
        if self.runs_since_spawn >= self.max_runs_before_recycle {
            self.kill_and_reset();
        }
        self.ensure_spawned()?;

        let line = serde_json::to_string(req)?;
        if let Some(stdin) = self.stdin.as_mut() {
            if let Err(e) = writeln!(stdin, "{line}").and_then(|()| stdin.flush()) {
                return Err(self.handle_crash_or_io(e));
            }
        }

        let deadline = Instant::now() + Duration::from_millis(self.timeout_ms);
        let resp = loop {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                self.kill_and_reset();
                return Err(WorkerError::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline {
                self.kill_and_reset();
                return Err(WorkerError::Timeout(self.timeout_ms));
            }
            let wait = if cancel.is_some() {
                (deadline - now).min(Duration::from_millis(25))
            } else {
                deadline - now
            };
            match self.stdout_rx.as_ref().map(|rx| rx.recv_timeout(wait)) {
                Some(Ok(Ok(r))) => break r,
                Some(Ok(Err(e))) => return Err(self.handle_crash_or_io(e)),
                Some(Err(mpsc::RecvTimeoutError::Timeout)) => {}
                Some(Err(mpsc::RecvTimeoutError::Disconnected)) | None => {
                    return Err(self.build_crash_error());
                }
            }
        };

        if matches!(resp, WorkerResponse::Ok { .. }) {
            self.runs_since_spawn += 1;
        }
        Ok(resp)
    }

    /// Query the live `libngspice` version reported by the worker process.
    pub fn query_engine_version(&mut self) -> Option<String> {
        match self.send(&WorkerCommand::Ping).ok()? {
            WorkerResponse::Pong {
                engine_version,
                backend,
                ..
            } => {
                if engine_version.is_empty() {
                    Some(backend)
                } else {
                    Some(engine_version)
                }
            }
            _ => None,
        }
    }

    /// Run a complete SPICE deck and return the double-precision `SignalDatabase` + console log.
    pub fn run_deck(
        &mut self,
        deck: &str,
        suspect_hint: &str,
    ) -> Result<(SignalDatabase, String, f64), WorkerError> {
        let (db, log, elapsed_ms, _) = self.run_deck_with_mcus(deck, &[], suspect_hint)?;
        Ok((db, log, elapsed_ms))
    }

    /// Run a SPICE deck coupled synchronously to zero or more pure-Rust MCUs (`ngSpice_Init_Sync`).
    pub fn run_deck_with_mcus(
        &mut self,
        deck: &str,
        mcus: &[McuRunSpec],
        suspect_hint: &str,
    ) -> Result<(SignalDatabase, String, f64, Vec<McuTelemetry>), WorkerError> {
        self.run_deck_with_mcus_cancellable(deck, mcus, suspect_hint, None)
    }

    /// Run a SPICE deck with optional lock-free cancellation flag.
    pub fn run_deck_with_mcus_cancellable(
        &mut self,
        deck: &str,
        mcus: &[McuRunSpec],
        suspect_hint: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<(SignalDatabase, String, f64, Vec<McuTelemetry>), WorkerError> {
        match self.send_with_cancel(
            &WorkerCommand::RunDeck {
                deck: deck.to_string(),
                suspect_hint: suspect_hint.to_string(),
                allowed_roots: self.allowed_roots.clone(),
                project_dir: self.project_dir.clone(),
                mcus: mcus.to_vec(),
            },
            cancel,
        )? {
            WorkerResponse::Ok {
                database,
                console_log,
                elapsed_ms,
                mcu_telemetry,
                ..
            } => Ok((database, console_log, elapsed_ms, mcu_telemetry)),
            WorkerResponse::Err {
                message,
                console_log,
            } => Err(WorkerError::Engine {
                message,
                console_log,
            }),
            WorkerResponse::Pong { .. } => Err(WorkerError::Engine {
                message: "unexpected pong response".to_string(),
                console_log: String::new(),
            }),
        }
    }

    /// Fast warm-worker Bench Knob path (`alterparam` + `reset` + `destroy all` + `run`).
    pub fn alter_param_and_rerun(
        &mut self,
        param_name: &str,
        value: f64,
        suspect_hint: &str,
    ) -> Result<(SignalDatabase, String, f64), WorkerError> {
        self.alter_param_and_rerun_cancellable(param_name, value, suspect_hint, None)
    }

    /// Fast warm-worker Bench Knob path with optional cancellation flag.
    pub fn alter_param_and_rerun_cancellable(
        &mut self,
        param_name: &str,
        value: f64,
        suspect_hint: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<(SignalDatabase, String, f64), WorkerError> {
        match self.send_with_cancel(
            &WorkerCommand::AlterParamAndRerun {
                param_name: param_name.to_string(),
                value,
                suspect_hint: suspect_hint.to_string(),
            },
            cancel,
        )? {
            WorkerResponse::Ok {
                database,
                console_log,
                elapsed_ms,
                ..
            } => Ok((database, console_log, elapsed_ms)),
            WorkerResponse::Err {
                message,
                console_log,
            } => Err(WorkerError::Engine {
                message,
                console_log,
            }),
            WorkerResponse::Pong { .. } => Err(WorkerError::Engine {
                message: "unexpected pong response".to_string(),
                console_log: String::new(),
            }),
        }
    }

    /// Force-terminate a runaway worker (`SIGKILL` / `TerminateProcess`) and clean up state.
    pub fn kill_and_reset(&mut self) {
        self.stdin.take();
        self.stdout_rx.take();
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn handle_crash_or_io(&mut self, err: std::io::Error) -> WorkerError {
        if let Some(child) = self.child.as_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                return self.build_crash_error();
            }
        }
        WorkerError::Io(err)
    }

    fn build_crash_error(&mut self) -> WorkerError {
        let exit_detail = self
            .child
            .take()
            .and_then(|mut c| c.wait().ok())
            .map_or_else(
                || "worker terminated unexpectedly".to_string(),
                |s| format!("{s}"),
            );
        self.stdin.take();
        self.stdout_rx.take();
        let hb = read_heartbeat_slot(&self.heartbeat_path).unwrap_or(HeartbeatSnapshot {
            seq: 0,
            sim_time_s: 0.0,
            suspect: "unknown".to_string(),
        });
        WorkerError::Crashed(WorkerCrashReport {
            exit_detail,
            sim_time_s: hb.sim_time_s,
            suspect: hb.suspect,
        })
    }
}

impl Drop for WarmWorkerClient {
    fn drop(&mut self) {
        if let Some(stdin) = self.stdin.as_mut() {
            let _ = writeln!(stdin, "{{\"cmd\":\"quit\"}}");
            let _ = stdin.flush();
        }
        self.kill_and_reset();
        let _ = fs::remove_dir_all(&self.sandbox_dir);
    }
}
