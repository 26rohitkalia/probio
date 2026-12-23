//! Crash-isolated out-of-process `probio-sim-worker` client, shared heartbeat crash-attribution
//! slot (`ADR-0003`, `NFR-REL-01`), and warm-worker protocol types.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use probio_core::signal::SignalDatabase;
use probio_mcu::{McuRunSpec, McuTelemetry};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Shared 96-byte binary heartbeat layout written by `probio-sim-worker` and read by parent
/// after `SIGSEGV`/`SIGABRT`/`SIGKILL` for structured Crash Recovery Cards (`SRS §3.9`).
///
/// Format (little-endian):
/// - `[0..4]`:   `u32` sequence counter (even = stable, odd = update in progress)
/// - `[4..12]`:  `f64` simulation time `t` in seconds
/// - `[12..16]`: `u32` suspect string byte length (<= 64)
/// - `[16..80]`: `[u8; 64]` UTF-8 suspect label (e.g. `M1` or `tran_step`)
pub const HEARTBEAT_SLOT_BYTES: usize = 80;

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

/// JSON-RPC response sent from `probio-sim-worker` to parent over stdout.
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
}

/// Persistent warm out-of-process `probio-sim-worker` supervisor.
///
/// Guarantees:
/// - Spawns inside an **isolated empty temp `cwd`** with trusted `SPICE_SCRIPTS` so cloned-repo
///   `.spiceinit` files can NEVER execute (`NFR-SEC-01`).
/// - Keeps `libngspice` warm across runs (`alterparam + reset + destroy all`) for `< 50 ms`
///   Bench Knob responsiveness.
/// - Reads the shared heartbeat slot on unexpected worker death for structured Crash Recovery.
#[derive(Debug)]
pub struct WarmWorkerClient {
    worker_bin: PathBuf,
    libngspice_path: Option<PathBuf>,
    sandbox_dir: PathBuf,
    heartbeat_path: PathBuf,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout_rx: Option<mpsc::Receiver<std::io::Result<String>>>,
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
        let sandbox_dir = std::env::temp_dir().join(format!(
            "probio_worker_sandbox_{}_{}",
            std::process::id(),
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

    fn ensure_spawned(&mut self) -> Result<(), WorkerError> {
        if self.child.is_some() {
            return Ok(());
        }
        // Create an empty trusted SPICE_SCRIPTS directory so ngspice NEVER loads project `.spiceinit`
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
                let mut reader = BufReader::new(out);
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) => {
                            if tx.send(Ok(line)).is_err() {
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

    /// Execute one JSON-RPC command against the live warm worker with timeout enforcement.
    pub fn send(&mut self, req: &WorkerCommand) -> Result<WorkerResponse, WorkerError> {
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

        let resp_line = match self
            .stdout_rx
            .as_ref()
            .map(|rx| rx.recv_timeout(Duration::from_millis(self.timeout_ms)))
        {
            Some(Ok(Ok(l))) => l,
            Some(Ok(Err(e))) => return Err(self.handle_crash_or_io(e)),
            Some(Err(mpsc::RecvTimeoutError::Timeout)) => {
                self.kill_and_reset();
                return Err(WorkerError::Timeout(self.timeout_ms));
            }
            Some(Err(mpsc::RecvTimeoutError::Disconnected)) | None => {
                return Err(self.build_crash_error());
            }
        };

        let resp: WorkerResponse = serde_json::from_str(&resp_line)?;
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

    /// Run a SPICE deck coupled synchronously to zero or more pure-Rust AVR MCUs (`ngSpice_Init_Sync`).
    pub fn run_deck_with_mcus(
        &mut self,
        deck: &str,
        mcus: &[McuRunSpec],
        suspect_hint: &str,
    ) -> Result<(SignalDatabase, String, f64, Vec<McuTelemetry>), WorkerError> {
        match self.send(&WorkerCommand::RunDeck {
            deck: deck.to_string(),
            suspect_hint: suspect_hint.to_string(),
            allowed_roots: self.allowed_roots.clone(),
            project_dir: self.project_dir.clone(),
            mcus: mcus.to_vec(),
        })? {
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
        match self.send(&WorkerCommand::AlterParamAndRerun {
            param_name: param_name.to_string(),
            value,
            suspect_hint: suspect_hint.to_string(),
        })? {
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
