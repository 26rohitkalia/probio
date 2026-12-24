//! Multi-process `WarmWorkerPool` for parallel `libngspice` sweeps (Monte Carlo, 27-corner PVT,
//! Automated FMEA, and E24 Goal-Seek) with process-level solver isolation and lock-free
//! `AtomicBool` cancellation.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::worker_client::{WarmWorkerClient, WorkerError};

/// How many simulations to run at once on this machine, from 1 to 6.
#[must_use]
pub fn default_pool_size() -> usize {
    let threads = std::thread::available_parallelism().map_or(2, usize::from);
    pool_size_for(num_cpus::get_physical(), threads)
}

/// One worker per physical core, always leaving a hardware thread for the app. A solver keeps a core
/// busy by itself, so a second one on the same core adds heat and stutter rather than speed.
fn pool_size_for(cores: usize, threads: usize) -> usize {
    cores.min(threads.saturating_sub(1)).clamp(1, 6)
}

/// Pool of warm, crash-isolated `probio-sim-worker` OS processes (`libngspice` uses global C
/// state per process, so multi-process pooling is the only sound parallelization strategy).
#[derive(Debug)]
pub struct WarmWorkerPool {
    workers: Vec<Mutex<WarmWorkerClient>>,
}

impl WarmWorkerPool {
    /// Spawn `size` (clamped to `1..=6`) warm `probio-sim-worker` processes with shared include policy.
    pub fn spawn(
        worker_bin: &Path,
        libngspice_path: Option<&Path>,
        project_dir: Option<&Path>,
        allowed_roots: &[PathBuf],
        requested_size: Option<usize>,
    ) -> Result<Self, WorkerError> {
        let count = requested_size.unwrap_or_else(default_pool_size).clamp(1, 6);
        // Spawn worker processes in parallel so cold startup of N workers takes ~1× instead of N×.
        let results: Vec<Result<WarmWorkerClient, WorkerError>> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(count);
            for _ in 0..count {
                let wb = worker_bin.to_path_buf();
                let lib = libngspice_path.map(Path::to_path_buf);
                let pd = project_dir.map(Path::to_path_buf);
                let roots = allowed_roots.to_vec();
                handles.push(s.spawn(move || {
                    let mut w = WarmWorkerClient::spawn(wb, lib)?;
                    w.set_include_policy(pd, roots);
                    Ok(w)
                }));
            }
            handles
                .into_iter()
                .map(|h| {
                    h.join().unwrap_or_else(|_| {
                        Err(WorkerError::Engine {
                            message: "worker spawn thread panicked".to_string(),
                            console_log: String::new(),
                        })
                    })
                })
                .collect()
        });

        let mut workers = Vec::with_capacity(count);
        for res in results {
            workers.push(Mutex::new(res?));
        }
        Ok(Self { workers })
    }

    /// Number of warm worker processes in this pool.
    #[must_use]
    pub fn size(&self) -> usize {
        self.workers.len()
    }

    /// Execute an indexed slice of jobs in parallel across all warm worker processes.
    ///
    /// - Preserves exact input order in the returned `Vec<Option<R>>` (`None` only if cancelled).
    /// - Invokes `on_complete(job_idx, completed_count, &result)` live from worker threads as each
    ///   job finishes so callers can stream real-time UI progress & partial histograms/heatmaps.
    /// - Checks `cancel` before every job and passes it into each worker's solve loop so
    ///   `stop_simulation` aborts the entire sweep within `<= 25 ms`.
    pub fn execute_batch<J, R, F, P>(
        &self,
        jobs: &[J],
        cancel: &AtomicBool,
        run_job: F,
        on_complete: P,
    ) -> Result<Vec<R>, WorkerError>
    where
        J: Sync,
        R: Send,
        F: Fn(&mut WarmWorkerClient, usize, &J, &AtomicBool) -> Result<R, WorkerError> + Sync,
        P: Fn(usize, usize, &R) + Sync,
    {
        if jobs.is_empty() {
            return Ok(Vec::new());
        }
        let next_idx = AtomicUsize::new(0);
        let completed_count = AtomicUsize::new(0);
        let first_err: Mutex<Option<WorkerError>> = Mutex::new(None);
        let slots: Vec<Mutex<Option<R>>> = (0..jobs.len()).map(|_| Mutex::new(None)).collect();

        let worker_count = self.workers.len().min(jobs.len());
        std::thread::scope(|scope| {
            for worker_slot in self.workers.iter().take(worker_count) {
                let next_idx = &next_idx;
                let completed_count = &completed_count;
                let first_err = &first_err;
                let slots = &slots;
                let run_job = &run_job;
                let on_complete = &on_complete;
                scope.spawn(move || {
                    let Ok(mut worker) = worker_slot.lock() else {
                        return;
                    };
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        if first_err.lock().is_ok_and(|g| g.is_some()) {
                            break;
                        }
                        let idx = next_idx.fetch_add(1, Ordering::AcqRel);
                        if idx >= jobs.len() {
                            break;
                        }
                        match run_job(&mut worker, idx, &jobs[idx], cancel) {
                            Ok(val) => {
                                let done_n = completed_count.fetch_add(1, Ordering::AcqRel) + 1;
                                on_complete(idx, done_n, &val);
                                if let Ok(mut s) = slots[idx].lock() {
                                    *s = Some(val);
                                }
                            }
                            Err(err) => {
                                if let Ok(mut g) = first_err.lock() {
                                    if g.is_none() {
                                        *g = Some(err);
                                    }
                                }
                                break;
                            }
                        }
                    }
                });
            }
        });

        if cancel.load(Ordering::Relaxed) {
            return Err(WorkerError::Cancelled);
        }
        if let Ok(mut g) = first_err.lock() {
            if let Some(err) = g.take() {
                return Err(err);
            }
        }
        let mut out = Vec::with_capacity(jobs.len());
        for s in slots {
            if let Ok(mut guard) = s.lock() {
                if let Some(v) = guard.take() {
                    out.push(v);
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::pool_size_for;

    #[test]
    fn pool_leaves_room_for_the_app() {
        assert_eq!(pool_size_for(2, 4), 2); // 2015 MacBook Air
        assert_eq!(pool_size_for(6, 6), 5);
        assert_eq!(pool_size_for(1, 1), 1);
        assert_eq!(pool_size_for(16, 32), 6);
    }
}
