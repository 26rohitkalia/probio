//! Desktop helpers for spawning single isolated workers and bounded multi-process
//! `WarmWorkerPool` instances (`min(num_cpus - 1, 6)`) without holding `DesktopRuntime` mutexes.

use std::path::{Path, PathBuf};

use probio_sim::{
    default_pool_size, discover_environment, SanitizePolicy, WarmWorkerClient, WarmWorkerPool,
};

pub fn project_policy_for_path(
    current_path: Option<&Path>,
) -> (Option<PathBuf>, Vec<PathBuf>, SanitizePolicy) {
    let proj_dir = current_path.and_then(|p| p.parent().map(Path::to_path_buf));
    let allowed = proj_dir.iter().cloned().collect::<Vec<_>>();
    let policy = SanitizePolicy {
        allowed_roots: allowed.clone(),
        project_dir: proj_dir.clone(),
        allow_osdi: false,
    };
    (proj_dir, allowed, policy)
}

pub fn spawn_fresh_worker_for(current_path: Option<&Path>) -> Result<WarmWorkerClient, String> {
    let env = discover_environment();
    let worker_bin = env.worker_bin_path.ok_or_else(|| {
        "probio-sim-worker binary not found (run `cargo build -p probio-sim-worker`)".to_string()
    })?;
    let mut client = WarmWorkerClient::spawn(worker_bin, env.libngspice_path)
        .map_err(|e| format!("failed to spawn probio-sim-worker: {e}"))?;
    let (proj_dir, allowed, _) = project_policy_for_path(current_path);
    client.set_include_policy(proj_dir, allowed);
    Ok(client)
}

pub fn spawn_worker_pool_for(
    current_path: Option<&Path>,
    job_count: usize,
) -> Result<WarmWorkerPool, String> {
    let env = discover_environment();
    let worker_bin = env.worker_bin_path.ok_or_else(|| {
        "probio-sim-worker binary not found (run `cargo build -p probio-sim-worker`)".to_string()
    })?;
    let (proj_dir, allowed, _) = project_policy_for_path(current_path);
    let size = default_pool_size().min(job_count.max(1));
    WarmWorkerPool::spawn(
        &worker_bin,
        env.libngspice_path.as_deref(),
        proj_dir.as_deref(),
        &allowed,
        Some(size),
    )
    .map_err(|e| format!("failed to spawn WarmWorkerPool: {e}"))
}

pub fn ensure_primary_worker<'a>(
    slot: &'a mut Option<WarmWorkerClient>,
    current_path: Option<&Path>,
) -> Result<&'a mut WarmWorkerClient, String> {
    if slot.is_none() {
        *slot = Some(spawn_fresh_worker_for(current_path)?);
    }
    let (proj_dir, allowed, _) = project_policy_for_path(current_path);
    let w = slot
        .as_mut()
        .ok_or_else(|| "primary worker unavailable".to_string())?;
    w.set_include_policy(proj_dir, allowed);
    Ok(w)
}
