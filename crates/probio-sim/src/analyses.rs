//! Engine discovery (`probio doctor`), statistical/reliability/device analysis orchestrators
//! (Monte Carlo + Yield/Cpk, Tornado, WCA, PVT Corner Matrix, SOA + Foster/Cauer `Tj(t)`,
//! FMEA, E-Series Goal-Seek Optimizer, Chan Magnetic `B–H` Loop, IBIS `.ibs` parser,
//! Plain-English Circuit Linter, and SPICE Convergence Root-Cause Pinpointer).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use probio_core::dsp::{compute_yield_cpk, YieldReport};
use probio_core::value::{parse_engineering_value, parse_kicad_component_value, ESeries};
use probio_core::ComponentId;
use probio_kicad::{harvest_ratings, ComponentClass, SchematicComponent, SchematicDocument};
use serde::{Deserialize, Serialize};

/// Auto-discovered local simulation & KiCad toolchain environment (`FR-SIM-01`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnvironmentReport {
    pub libngspice_path: Option<PathBuf>,
    pub xspice_codemodels_dir: Option<PathBuf>,
    #[serde(default)]
    pub bundled_runtime_verified: bool,
    #[serde(default)]
    pub verified_codemodels: Vec<PathBuf>,
    pub ngspice_cli_path: Option<PathBuf>,
    pub kicad_cli_path: Option<PathBuf>,
    pub worker_bin_path: Option<PathBuf>,
    pub osdi_available: bool,
    pub degraded_mode_note: Option<String>,
}

/// Discover Probio-bundled SHA-256-verified `libngspice` + XSPICE codemodels first,
/// gracefully falling back to KiCad-bundled or system `libngspice`, `kicad-cli`, and `probio-sim-worker`.
#[must_use]
pub fn discover_environment() -> EnvironmentReport {
    let bundle_dirs = crate::bundled::bundled_spice_candidate_dirs();
    discover_environment_with_bundle_dir(bundle_dirs.first().map(PathBuf::as_path))
}

/// Same as [`discover_environment`], allowing an explicit bundled SPICE directory override for testing.
#[must_use]
pub fn discover_environment_with_bundle_dir(bundle_dir: Option<&Path>) -> EnvironmentReport {
    let mut bundled_runtime_verified = false;
    let mut verified_codemodels = Vec::new();
    let mut bundle_warning: Option<String> = None;
    let mut bundled_lib: Option<PathBuf> = None;
    let mut bundled_cm_dir: Option<PathBuf> = None;

    if let Some(dir) = bundle_dir {
        if dir
            .join(crate::bundled::BUNDLED_MANIFEST_FILENAME)
            .is_file()
        {
            match crate::bundled::verify_bundled_spice_dir(dir) {
                Ok(verified) => {
                    bundled_runtime_verified = true;
                    bundled_lib = Some(verified.libngspice_path);
                    bundled_cm_dir = Some(verified.codemodels_dir);
                    verified_codemodels = verified.verified_codemodels;
                }
                Err(err) => {
                    bundle_warning = Some(format!(
                        "Bundled SPICE runtime failed SHA-256 verification ({err}) and is not used."
                    ));
                }
            }
        }
    }

    let lib_candidates = [
        "/Applications/KiCad.app/Contents/PlugIns/sim/libngspice.0.dylib",
        "/Applications/KiCad.app/Contents/PlugIns/sim/libngspice.dylib",
        "/opt/homebrew/lib/libngspice.dylib",
        "/usr/local/lib/libngspice.dylib",
        "/usr/lib/x86_64-linux-gnu/libngspice.so.0",
        "/usr/lib/aarch64-linux-gnu/libngspice.so.0",
        "/usr/lib64/libngspice.so.0",
        "/usr/lib/libngspice.so.0",
        "/usr/lib/libngspice.so",
        r"C:\Program Files\KiCad\10.0\bin\ngspice.dll",
        r"C:\Program Files\KiCad\9.0\bin\ngspice.dll",
        r"C:\Program Files\KiCad\8.0\bin\ngspice.dll",
        r"C:\Program Files\KiCad\7.0\bin\ngspice.dll",
    ];
    let libngspice_path = std::env::var_os("PROBIO_LIBNGSPICE")
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or(bundled_lib)
        .or_else(|| {
            lib_candidates
                .iter()
                .map(PathBuf::from)
                .find(|p| p.exists())
        });

    let codemodel_candidates = [
        "/Applications/KiCad.app/Contents/PlugIns/sim/ngspice",
        "/opt/homebrew/lib/ngspice",
        "/usr/local/lib/ngspice",
        "/usr/lib/x86_64-linux-gnu/ngspice",
        "/usr/lib/aarch64-linux-gnu/ngspice",
        "/usr/lib64/ngspice",
        "/usr/lib/ngspice",
        r"C:\Program Files\KiCad\10.0\lib\ngspice",
        r"C:\Program Files\KiCad\9.0\lib\ngspice",
        r"C:\Program Files\KiCad\8.0\lib\ngspice",
    ];
    // Those that came with the library itself are sure to fit it, so they are looked for first.
    let beside_library = libngspice_path.iter().flat_map(|lib| {
        let dir = lib.parent().unwrap_or(Path::new(""));
        [dir.join("ngspice"), dir.join("../lib/ngspice")]
    });
    let xspice_codemodels_dir = bundled_cm_dir.or_else(|| {
        beside_library
            .chain(codemodel_candidates.iter().map(PathBuf::from))
            .find(|p| p.join("digital.cm").is_file())
    });

    let kicad_cli_candidates = [
        "/Applications/KiCad.app/Contents/MacOS/kicad-cli",
        "/usr/bin/kicad-cli",
        "/usr/local/bin/kicad-cli",
        r"C:\Program Files\KiCad\10.0\bin\kicad-cli.exe",
        r"C:\Program Files\KiCad\9.0\bin\kicad-cli.exe",
        r"C:\Program Files\KiCad\8.0\bin\kicad-cli.exe",
    ];
    let kicad_cli_path = kicad_cli_candidates
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .or_else(|| which_in_path("kicad-cli"))
        .or_else(|| which_in_path("kicad-cli.exe"));

    let ngspice_cli_path = which_in_path("ngspice").or_else(|| which_in_path("ngspice.exe"));
    let worker_bin_path = find_worker_binary();

    let degraded_mode_note = if let Some(warn) = bundle_warning {
        Some(warn)
    } else if libngspice_path.is_none() && ngspice_cli_path.is_none() {
        Some(
            "No libngspice or ngspice found; schematic inspection and .raw viewing remain active."
                .to_string(),
        )
    } else if xspice_codemodels_dir.is_none() {
        Some(
            "ngspice's code models (*.cm) not found, so op-amps and logic gates cannot be simulated. On Debian and Ubuntu they are in the `ngspice` package."
                .to_string(),
        )
    } else if kicad_cli_path.is_none() {
        Some(
            "kicad-cli not found; using Probio native Rust schematic netlist extractor."
                .to_string(),
        )
    } else {
        None
    };

    EnvironmentReport {
        libngspice_path,
        xspice_codemodels_dir,
        bundled_runtime_verified,
        verified_codemodels,
        ngspice_cli_path,
        kicad_cli_path,
        worker_bin_path,
        osdi_available: which_in_path("openvaf").is_some(),
        degraded_mode_note,
    }
}

fn which_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn find_worker_binary() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("PROBIO_SIM_WORKER").map(PathBuf::from) {
        if p.is_file() {
            return Some(p);
        }
    }
    let bin_name = if cfg!(windows) {
        "probio-sim-worker.exe"
    } else {
        "probio-sim-worker"
    };
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(6) {
            let direct = anc.join(bin_name);
            if direct.is_file() {
                return Some(direct);
            }
            let dbg = anc.join("debug").join(bin_name);
            if dbg.is_file() {
                return Some(dbg);
            }
        }
    }
    which_in_path(bin_name)
}

/// Deterministic XorShift64* PRNG for reproducible Monte Carlo simulations (`FR-SIM-06`).
#[derive(Debug, Clone)]
pub struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform float in `(0, 1)`.
    #[allow(clippy::cast_precision_loss)]
    pub fn next_f64(&mut self) -> f64 {
        let u = (self.next_u64() >> 11) as f64 / ((1_u64 << 53) as f64);
        u.clamp(1e-12, 1.0 - 1e-12)
    }

    /// Standard Gaussian `N(0, 1)` via Box-Muller transform.
    pub fn next_normal(&mut self) -> f64 {
        let u1 = self.next_f64();
        let u2 = self.next_f64();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

/// One component's perturbation entry in Monte Carlo / Tornado / WCA.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TolerancedPart {
    pub id: ComponentId,
    pub reference: String,
    pub nominal: f64,
    pub tolerance_frac: f64,
}

/// Harvest all passive components with numeric values and tolerances (or sensible class defaults).
#[must_use]
pub fn harvest_toleranced_parts(components: &[SchematicComponent]) -> Vec<TolerancedPart> {
    let mut out = Vec::new();
    for c in components {
        let class = ComponentClass::classify(c);
        if !matches!(
            class,
            ComponentClass::Resistor | ComponentClass::Capacitor | ComponentClass::Inductor
        ) {
            continue;
        }
        // The component parser, not the maths one: `1M` is a megohm here, `100nF/10V` is 100 nF.
        let Ok(parsed) = parse_kicad_component_value(&c.value, class == ComponentClass::Resistor)
        else {
            continue;
        };
        let tol = harvest_ratings(c).tolerance_frac.unwrap_or(match class {
            ComponentClass::Resistor => 0.01,
            ComponentClass::Capacitor => 0.10,
            _ => 0.05,
        });
        out.push(TolerancedPart {
            id: c.id,
            reference: c.reference.clone(),
            nominal: parsed.value,
            tolerance_frac: tol,
        });
    }
    out
}

/// Result of a Monte Carlo + Manufacturing Yield (`Cp`/`Cpk`/PPM) run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonteCarloReport {
    pub samples: Vec<f64>,
    pub yield_summary: YieldReport,
    pub top_leverage_part: Option<String>,
}

/// Run `n_runs` Monte Carlo trials over a caller-supplied scalar metric evaluator `eval_metric`.
pub fn run_monte_carlo<F>(
    parts: &[TolerancedPart],
    n_runs: usize,
    seed: u64,
    lsl: Option<f64>,
    usl: Option<f64>,
    mut eval_metric: F,
) -> MonteCarloReport
where
    F: FnMut(&HashMap<ComponentId, f64>) -> f64,
{
    let mut rng = DeterministicRng::new(seed);
    let mut samples = Vec::with_capacity(n_runs);
    let mut part_draws: Vec<Vec<f64>> = vec![Vec::with_capacity(n_runs); parts.len()];

    for _ in 0..n_runs {
        let mut map = HashMap::with_capacity(parts.len());
        for (idx, p) in parts.iter().enumerate() {
            // 3-sigma = tolerance_frac (standard manufacturing Gaussian)
            let z = rng.next_normal().clamp(-3.5, 3.5);
            let val = p.nominal * (1.0 + z * (p.tolerance_frac / 3.0));
            part_draws[idx].push(val);
            map.insert(p.id, val);
        }
        samples.push(eval_metric(&map));
    }

    let yield_summary = compute_yield_cpk(&samples, lsl, usl);

    // Highest-leverage BOM part via Pearson |r| correlation with output metric
    let top_leverage_part = parts
        .iter()
        .enumerate()
        .map(|(idx, p)| {
            let r = pearson_corr(&part_draws[idx], &samples).abs();
            (p.reference.clone(), r)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(name, _)| name);

    MonteCarloReport {
        samples,
        yield_summary,
        top_leverage_part,
    }
}

fn pearson_corr(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len().min(y.len());
    if n < 2 {
        return 0.0;
    }
    let nf = u32::try_from(n).map_or(1.0, f64::from);
    let mx = x.iter().take(n).sum::<f64>() / nf;
    let my = y.iter().take(n).sum::<f64>() / nf;
    let mut num = 0.0;
    let mut dx2 = 0.0;
    let mut dy2 = 0.0;
    for i in 0..n {
        let dx = x[i] - mx;
        let dy = y[i] - my;
        num += dx * dy;
        dx2 += dx * dx;
        dy2 += dy * dy;
    }
    let denom = (dx2 * dy2).sqrt();
    if denom < 1e-18 {
        0.0
    } else {
        num / denom
    }
}

/// One bar of a One-At-A-Time Tornado Sensitivity chart (`FR-SIM-06`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TornadoBar {
    pub reference: String,
    pub metric_at_low: f64,
    pub metric_at_high: f64,
    pub span: f64,
}

pub fn run_tornado_sensitivity<F>(parts: &[TolerancedPart], mut eval_metric: F) -> Vec<TornadoBar>
where
    F: FnMut(&HashMap<ComponentId, f64>) -> f64,
{
    let base: HashMap<ComponentId, f64> = parts.iter().map(|p| (p.id, p.nominal)).collect();
    let mut bars = Vec::with_capacity(parts.len());
    for p in parts {
        let mut lo = base.clone();
        lo.insert(p.id, p.nominal * (1.0 - p.tolerance_frac));
        let mut hi = base.clone();
        hi.insert(p.id, p.nominal * (1.0 + p.tolerance_frac));
        let m_lo = eval_metric(&lo);
        let m_hi = eval_metric(&hi);
        bars.push(TornadoBar {
            reference: p.reference.clone(),
            metric_at_low: m_lo,
            metric_at_high: m_hi,
            span: (m_hi - m_lo).abs(),
        });
    }
    bars.sort_by(|a, b| b.span.total_cmp(&a.span));
    bars
}

/// PVT Corner Matrix entry (`Process × Supply × Temp`, `FR-SIM-11`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PvtCornerResult {
    pub process: String,
    pub supply_v: f64,
    pub temp_c: f64,
    pub metric: f64,
    pub pass: bool,
    pub is_worst: bool,
}

pub fn run_pvt_corner_matrix<F>(
    processes: &[&str],
    supplies_v: &[f64],
    temps_c: &[f64],
    min_spec: Option<f64>,
    max_spec: Option<f64>,
    mut eval: F,
) -> Vec<PvtCornerResult>
where
    F: FnMut(&str, f64, f64) -> f64,
{
    let mut results = Vec::new();
    for &proc in processes {
        for &v in supplies_v {
            for &t in temps_c {
                let m = eval(proc, v, t);
                let pass =
                    min_spec.map_or(true, |lo| m >= lo) && max_spec.map_or(true, |hi| m <= hi);
                results.push(PvtCornerResult {
                    process: proc.to_string(),
                    supply_v: v,
                    temp_c: t,
                    metric: m,
                    pass,
                    is_worst: false,
                });
            }
        }
    }
    // Tag worst corner (lowest margin relative to spec bounds, or minimum metric)
    if let Some((worst_idx, _)) = results.iter().enumerate().min_by(|(_, a), (_, b)| {
        let ma = corner_margin(a.metric, min_spec, max_spec);
        let mb = corner_margin(b.metric, min_spec, max_spec);
        ma.total_cmp(&mb)
    }) {
        results[worst_idx].is_worst = true;
    }
    results
}

fn corner_margin(m: f64, lo: Option<f64>, hi: Option<f64>) -> f64 {
    let mut margin = f64::INFINITY;
    if let Some(l) = lo {
        margin = margin.min(m - l);
    }
    if let Some(h) = hi {
        margin = margin.min(h - m);
    }
    if margin.is_infinite() {
        m
    } else {
        margin
    }
}

/// Per-component Safe Operating Area (SOA) audit result (`FR-SIM-06`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoaComponentReport {
    pub reference: String,
    pub peak_v: f64,
    pub peak_i: f64,
    pub peak_p_w: f64,
    pub max_stress_pct: f64,
    pub violation_time_s: Option<f64>,
    #[serde(default)]
    pub stress_reason: String,
    pub status: String,
}

#[must_use]
pub fn audit_soa_stress(
    comp: &SchematicComponent,
    time_s: &[f64],
    v_across: &[f64],
    i_through: &[f64],
) -> SoaComponentReport {
    let ratings = harvest_ratings(comp);
    let n = time_s.len().min(v_across.len()).min(i_through.len());
    let mut peak_v = 0.0_f64;
    let mut peak_i = 0.0_f64;
    let mut peak_p = 0.0_f64;
    let mut max_pct = 0.0_f64;
    let mut peak_t: Option<f64> = None;
    let mut worst = "";

    for k in 0..n {
        let av = v_across[k].abs();
        let ai = i_through[k].abs();
        let ap = av * ai;
        peak_v = peak_v.max(av);
        peak_i = peak_i.max(ai);
        peak_p = peak_p.max(ap);

        let mut pct = 0.0_f64;
        let mut local_reason = "";
        if let Some(vm) = ratings.v_max_v.filter(|&v| v > 0.0) {
            let p_v = av / vm * 100.0;
            if p_v > pct {
                pct = p_v;
                local_reason = "WVDC/Vmax";
            }
        }
        if let Some(im) = ratings.i_max_a.filter(|&i| i > 0.0) {
            let p_i = ai / im * 100.0;
            if p_i > pct {
                pct = p_i;
                local_reason = "Imax";
            }
        }
        if let Some(pm) = ratings.p_max_w.filter(|&p| p > 0.0) {
            let p_p = ap / pm * 100.0;
            if p_p > pct {
                pct = p_p;
                local_reason = "Power";
            }
        }
        if pct > max_pct {
            max_pct = pct;
            peak_t = Some(time_s[k]);
            worst = local_reason;
        }
    }

    let reason = if peak_t.is_some() {
        format!("{worst} {max_pct:.0}%")
    } else {
        String::new()
    };
    let status = if max_pct > 100.0 {
        "OVER-STRESS"
    } else if max_pct >= 80.0 {
        "DERATING WARN"
    } else {
        "SAFE"
    };
    let violation_time_s = if max_pct >= 80.0 { peak_t } else { None };

    SoaComponentReport {
        reference: comp.reference.clone(),
        peak_v,
        peak_i,
        peak_p_w: peak_p,
        max_stress_pct: max_pct,
        violation_time_s,
        stress_reason: reason,
        status: status.to_string(),
    }
}

/// 2-stage Foster RC electro-thermal network `Tj(t)` solver (`FR-SIM-10`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ThermalPackageModel {
    pub r_th_jc: f64,
    pub c_th_j: f64,
    pub r_th_ca: f64,
    pub c_th_c: f64,
    pub tj_max_c: f64,
}

impl ThermalPackageModel {
    #[must_use]
    pub const fn sot23() -> Self {
        Self {
            r_th_jc: 90.0,
            c_th_j: 0.002,
            r_th_ca: 160.0,
            c_th_c: 0.05,
            tj_max_c: 150.0,
        }
    }

    #[must_use]
    pub const fn to220() -> Self {
        Self {
            r_th_jc: 1.5,
            c_th_j: 0.02,
            r_th_ca: 45.0,
            c_th_c: 1.2,
            tj_max_c: 175.0,
        }
    }

    /// Infer realistic 2-stage Foster RC thermal parameters from any KiCad Footprint or package name!
    #[must_use]
    pub fn from_footprint(name: &str) -> Self {
        let up = name.to_ascii_uppercase();
        if up.contains("0402") {
            Self {
                r_th_jc: 180.0,
                c_th_j: 0.002,
                r_th_ca: 240.0,
                c_th_c: 0.015,
                tj_max_c: 155.0,
            }
        } else if up.contains("0603") {
            Self {
                r_th_jc: 120.0,
                c_th_j: 0.004,
                r_th_ca: 180.0,
                c_th_c: 0.03,
                tj_max_c: 155.0,
            }
        } else if up.contains("0805") {
            Self {
                r_th_jc: 85.0,
                c_th_j: 0.007,
                r_th_ca: 140.0,
                c_th_c: 0.05,
                tj_max_c: 155.0,
            }
        } else if up.contains("1206") {
            Self {
                r_th_jc: 55.0,
                c_th_j: 0.012,
                r_th_ca: 95.0,
                c_th_c: 0.09,
                tj_max_c: 155.0,
            }
        } else if up.contains("SOIC") || up.contains("SOP") {
            Self {
                r_th_jc: 32.0,
                c_th_j: 0.015,
                r_th_ca: 88.0,
                c_th_c: 0.25,
                tj_max_c: 150.0,
            }
        } else if up.contains("DPAK")
            || up.contains("TO-252")
            || up.contains("TO252")
            || up.contains("SOT-223")
        {
            Self {
                r_th_jc: 6.0,
                c_th_j: 0.04,
                r_th_ca: 52.0,
                c_th_c: 0.8,
                tj_max_c: 150.0,
            }
        } else if up.contains("TO-247") || up.contains("TO247") {
            Self {
                r_th_jc: 0.9,
                c_th_j: 0.25,
                r_th_ca: 24.0,
                c_th_c: 4.5,
                tj_max_c: 175.0,
            }
        } else if up.contains("TO-220") || up.contains("TO220") {
            Self::to220()
        } else {
            Self::sot23()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThermalTrajectory {
    pub tj_c: Vec<f64>,
    pub peak_tj_c: f64,
    pub thermal_runaway: bool,
}

/// Integrate dynamic junction temperature `Tj(t)` from instantaneous power `p_w(t)`.
#[must_use]
pub fn simulate_electro_thermal_tj(
    time_s: &[f64],
    p_w: &[f64],
    t_ambient_c: f64,
    pkg: ThermalPackageModel,
) -> ThermalTrajectory {
    let n = time_s.len().min(p_w.len());
    let mut tj_c = Vec::with_capacity(n);
    let mut dt_jc = 0.0_f64;
    let mut dt_ca = 0.0_f64;
    let mut peak = t_ambient_c;

    for i in 0..n {
        if i > 0 {
            let dt = (time_s[i] - time_s[i - 1]).max(0.0);
            let p = p_w[i].max(0.0);
            // Exact exponential Euler update per Foster RC stage (unconditionally stable for any dt!)
            let tau1 = (pkg.r_th_jc * pkg.c_th_j).max(1e-9);
            let tau2 = (pkg.r_th_ca * pkg.c_th_c).max(1e-9);
            let a1 = (-dt / tau1).exp();
            let a2 = (-dt / tau2).exp();
            dt_jc = dt_jc * a1 + p * pkg.r_th_jc * (1.0 - a1);
            dt_ca = dt_ca * a2 + p * pkg.r_th_ca * (1.0 - a2);
        }
        let tj = t_ambient_c + dt_jc + dt_ca;
        peak = peak.max(tj);
        tj_c.push(tj);
    }

    ThermalTrajectory {
        tj_c,
        peak_tj_c: peak,
        thermal_runaway: peak > pkg.tj_max_c,
    }
}

/// Derivative-free E-Series Goal-Seek Optimizer (`FR-SIM-07`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptimizationResult {
    pub best_values: Vec<f64>,
    pub snapped_e_series_values: Vec<f64>,
    pub best_error: f64,
    pub snapped_error: f64,
    pub history: Vec<f64>,
}

/// Coordinate pattern-search optimizer over `initial_values` within `(min, max)` bounds,
/// returning both continuous optimum and `ESeries` snapped manufacturable values.
pub fn run_goal_seek_optimizer<F>(
    initial_values: &[f64],
    bounds: &[(f64, f64)],
    series: ESeries,
    max_iters: usize,
    mut objective: F,
) -> OptimizationResult
where
    F: FnMut(&[f64]) -> f64,
{
    let mut cur = initial_values.to_vec();
    let mut cur_err = objective(&cur);
    let mut step_frac = 0.25_f64;
    let mut history = vec![cur_err];

    for _ in 0..max_iters {
        let mut improved = false;
        for i in 0..cur.len() {
            let (lo, hi) = bounds[i];
            for dir in [-1.0_f64, 1.0_f64] {
                let mut cand = cur.clone();
                cand[i] = (cur[i] * (1.0 + dir * step_frac)).clamp(lo, hi);
                let err = objective(&cand);
                if err < cur_err {
                    cur = cand;
                    cur_err = err;
                    improved = true;
                }
            }
        }
        history.push(cur_err);
        if !improved {
            step_frac *= 0.5;
            if step_frac < 1e-4 {
                break;
            }
        }
    }

    let snapped: Vec<f64> = cur.iter().map(|&v| series.snap(v)).collect();
    let snapped_err = objective(&snapped);

    OptimizationResult {
        best_values: cur,
        snapped_e_series_values: snapped,
        best_error: cur_err,
        snapped_error: snapped_err,
        history,
    }
}

/// Chan nonlinear magnetic core `B–H` hysteresis loop (`FR-SIM-12`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BhLoopResult {
    pub h_a_per_m: Vec<f64>,
    pub b_tesla: Vec<f64>,
    pub core_loss_w: f64,
}

/// Compute a full steady-state Chan magnetic core `B–H` loop + loop-area core loss `P_core`.
#[must_use]
pub fn compute_bh_hysteresis_loop(
    h_peak: f64,
    bs_tesla: f64,
    br_tesla: f64,
    hc_a_per_m: f64,
    freq_hz: f64,
    core_volume_m3: f64,
    points: usize,
) -> BhLoopResult {
    let n = points.max(32);
    let a = hc_a_per_m * (bs_tesla / br_tesla.max(1e-6) - 1.0).max(0.1);
    let mut h_vec = Vec::with_capacity(n);
    let mut b_vec = Vec::with_capacity(n);

    for i in 0..n {
        let theta = std::f64::consts::TAU * (u32::try_from(i).map_or(0.0, f64::from))
            / (u32::try_from(n).map_or(1.0, f64::from));
        let h = h_peak * theta.sin();
        let rising = theta.cos() >= 0.0;
        let h_eff = if rising {
            h - hc_a_per_m
        } else {
            h + hc_a_per_m
        };
        let b = bs_tesla * h_eff / (h_eff.abs() + a);
        h_vec.push(h);
        b_vec.push(b);
    }

    // Shoelace integral `∮ B dH` = energy density per cycle [J/m^3]
    let mut area = 0.0_f64;
    for i in 0..n {
        let j = (i + 1) % n;
        area += 0.5 * (b_vec[i] + b_vec[j]) * (h_vec[j] - h_vec[i]);
    }
    let core_loss_w = area.abs() * freq_hz * core_volume_m3;

    BhLoopResult {
        h_a_per_m: h_vec,
        b_tesla: b_vec,
        core_loss_w,
    }
}

/// `(pulldown_points, pullup_points)` I-V table pair for one IBIS `[Model]` section.
pub type IbisViTablePair = (Vec<(f64, f64)>, Vec<(f64, f64)>);

/// Parsed IBIS `.ibs` I/O buffer model summary (`FR-SIM-13`), preserving separate tables per `[Model]`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IbisModel {
    pub component: String,
    pub models: Vec<String>,
    /// Pulldown `(V, I)` points for the first `[Model]` (for quick access).
    pub pulldown_points: Vec<(f64, f64)>,
    /// Pullup `(V, I)` points for the first `[Model]` (for quick access).
    pub pullup_points: Vec<(f64, f64)>,
    /// Per-`[Model]` `(pulldown, pullup)` I-V tables so multi-model `.ibs` files are NEVER mixed!
    #[serde(default)]
    pub per_model_tables: HashMap<String, IbisViTablePair>,
    pub ramp_dv_dt_rising: Option<String>,
    pub ramp_dv_dt_falling: Option<String>,
}

#[must_use]
pub fn parse_ibis_file(src: &str) -> IbisModel {
    let mut ibis = IbisModel::default();
    let mut section = String::new();
    let mut current_model = String::from("default");
    for raw in src.lines() {
        let line = raw.split('|').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.contains(']') {
            let end = line.find(']').unwrap_or(line.len());
            let tag = line[1..end].trim().to_ascii_lowercase();
            let rest = line[end + 1..].trim();
            if tag == "component" {
                ibis.component = rest.to_string();
            } else if tag == "model" {
                current_model = rest.to_string();
                ibis.models.push(current_model.clone());
                ibis.per_model_tables
                    .entry(current_model.clone())
                    .or_default();
            }
            section = tag;
            continue;
        }
        match section.as_str() {
            "pulldown" | "pullup" => {
                let toks: Vec<&str> = line.split_whitespace().collect();
                if toks.len() >= 2 {
                    if let (Ok(v), Ok(i)) = (
                        parse_engineering_value(toks[0]),
                        parse_engineering_value(toks[1]),
                    ) {
                        let entry = ibis
                            .per_model_tables
                            .entry(current_model.clone())
                            .or_default();
                        let is_first = ibis.models.len() <= 1
                            || ibis.models.first().is_some_and(|m| m == &current_model);
                        if section == "pulldown" {
                            entry.0.push((v.value, i.value));
                            if is_first {
                                ibis.pulldown_points.push((v.value, i.value));
                            }
                        } else {
                            entry.1.push((v.value, i.value));
                            if is_first {
                                ibis.pullup_points.push((v.value, i.value));
                            }
                        }
                    }
                }
            }
            "ramp" => {
                let lower = line.to_ascii_lowercase();
                if lower.starts_with("dv/dt_r") {
                    ibis.ramp_dv_dt_rising = Some(line.to_string());
                } else if lower.starts_with("dv/dt_f") {
                    ibis.ramp_dv_dt_falling = Some(line.to_string());
                }
            }
            _ => {}
        }
    }
    ibis
}

/// Plain-English Circuit Linter diagnostic (`FR-DSP-05`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CircuitLintFinding {
    pub reference: String,
    pub severity: String,
    pub headline: String,
    pub explanation: String,
}

#[must_use]
pub fn lint_circuit_operating_point<S: std::hash::BuildHasher>(
    doc: &SchematicDocument,
    node_voltages: &HashMap<String, f64, S>,
) -> Vec<CircuitLintFinding> {
    let lookup_v = |net_name: &str, is_ground: bool| -> f64 {
        if is_ground {
            return 0.0;
        }
        let sp = crate::deck::sanitize_node_name(net_name);
        node_voltages
            .iter()
            .find(|(k, _)| {
                k.eq_ignore_ascii_case(net_name)
                    || k.eq_ignore_ascii_case(&sp)
                    || k.eq_ignore_ascii_case(&format!("v({sp})"))
            })
            .map_or(0.0, |(_, &v)| v)
    };

    let mut findings = Vec::new();
    for comp in &doc.components {
        let class = ComponentClass::classify(comp);
        if class == ComponentClass::DnpMechanical {
            continue;
        }
        let ordered = crate::deck::resolve_ordered_pin_ids(doc, comp);
        let connected_count = ordered
            .iter()
            .filter_map(|pid| doc.pins.get(pid.0 as usize))
            .filter(|p| p.net.is_some())
            .count();

        if connected_count < comp.pins.len() {
            findings.push(CircuitLintFinding {
                reference: comp.reference.clone(),
                severity: "WARN".to_string(),
                headline: format!("{} has floating/unconnected pin(s)", comp.reference),
                explanation: "Unconnected pins can float to arbitrary DC potentials or cause SPICE singular matrices.".to_string(),
            });
        }

        if class == ComponentClass::Mosfet && ordered.len() >= 3 {
            let pin_v = |pid: probio_core::PinId| -> f64 {
                doc.pins
                    .get(pid.0 as usize)
                    .and_then(|p| p.net)
                    .and_then(|nid| doc.nets.get(nid.0 as usize))
                    .map_or(0.0, |n| lookup_v(&n.name, n.is_ground))
            };
            let vd = pin_v(ordered[0]);
            let vg = pin_v(ordered[1]);
            let vs = pin_v(ordered[2]);
            let vgs = vg - vs;
            let vds = vd - vs;
            let is_pmos = comp.lib_id.to_ascii_uppercase().contains("PMOS")
                || comp.value.to_ascii_uppercase().contains("PMOS")
                || comp.value.eq_ignore_ascii_case("BS250P")
                || comp.value.eq_ignore_ascii_case("IRF9540N");
            let in_cutoff = if is_pmos {
                vgs > -0.2 && vds.abs() > 0.5
            } else {
                vgs < 0.2 && vds.abs() > 0.5
            };
            if in_cutoff {
                findings.push(CircuitLintFinding {
                    reference: comp.reference.clone(),
                    severity: "INFO".to_string(),
                    headline: format!(
                        "{} ({}) is in DC cutoff (Vgs = {vgs:.2} V)",
                        comp.reference,
                        if is_pmos { "PMOS" } else { "NMOS" }
                    ),
                    explanation: "Gate-to-source drive is below conduction threshold at DC operating point; verify gate bias if linear amplification is intended.".to_string(),
                });
            }
        }
    }
    findings
}

/// Real electrical pin-stress linter for AVR microcontrollers (`>40 mA` pin current,
/// `>200 mA` port total, `>VCC+0.5 V` ESD clamp over-voltage, brown-out supply sag).
#[must_use]
pub fn audit_mcu_pin_stress(
    plot: &probio_core::signal::PlotData,
    mcu_specs: &[probio_mcu::McuRunSpec],
) -> Vec<CircuitLintFinding> {
    let mut findings = Vec::new();
    let n = plot.x.len();
    if n == 0 || mcu_specs.is_empty() {
        return findings;
    }

    let trace_real =
        |name: &str| -> Option<Vec<f64>> { plot.find_trace(name).map(|tr| tr.values.magnitude()) };

    for spec in mcu_specs {
        let safe_ref = crate::deck::sanitize_node_name(&spec.reference).to_ascii_lowercase();
        let nom_vdd = spec.variant.nominal_vdd_v();
        let bor_v = spec.variant.bor_threshold_v();
        let abs_max_ma = spec.variant.pin_abs_max_ma();
        let warn_ma = spec.variant.pin_warn_ma();
        let vcc_vec = spec
            .pin_nodes
            .get("VCC")
            .and_then(|node| trace_real(node))
            .unwrap_or_else(|| vec![nom_vdd; n]);
        let gnd_vec = spec
            .pin_nodes
            .get("GND")
            .filter(|node| node.as_str() != "0")
            .and_then(|node| trace_real(node))
            .unwrap_or_else(|| vec![0.0; n]);

        let min_vdd = vcc_vec
            .iter()
            .zip(gnd_vec.iter())
            .map(|(vc, vg)| vc - vg)
            .fold(f64::INFINITY, f64::min);
        if min_vdd.is_finite() && min_vdd < (bor_v + 0.5) {
            findings.push(CircuitLintFinding {
                reference: spec.reference.clone(),
                severity: if min_vdd < bor_v { "ERROR" } else { "WARN" }.to_string(),
                headline: format!(
                    "{} supply rail sagged to {min_vdd:.2} V (BOR < {bor_v:.1} V)",
                    spec.reference
                ),
                explanation: format!(
                    "Minimum VDD−GND dropped below safe {} operating voltage; check decoupling and regulator current limit.",
                    spec.variant.label()
                ),
            });
        }

        let mut port_peak_ma: HashMap<char, f64> = HashMap::new();
        for (pin, node) in &spec.pin_nodes {
            if !probio_mcu::is_mcu_gpio_pin(pin) {
                continue;
            }
            let pin_l = pin.to_ascii_lowercase();
            let Some(v_pin) = trace_real(node) else {
                continue;
            };
            let v_drv = trace_real(&format!("mcu_v_{safe_ref}_{pin_l}"));
            let g_drv = trace_real(&format!("mcu_g_{safe_ref}_{pin_l}"));

            let mut max_i_a = 0.0_f64;
            let mut max_over_v = 0.0_f64;
            let mut min_under_v = 0.0_f64;
            for (i, &vp) in v_pin.iter().enumerate().take(n) {
                let vc = vcc_vec.get(i).copied().unwrap_or(nom_vdd);
                let vg = gnd_vec.get(i).copied().unwrap_or(0.0);
                if vp > vc + 0.5 {
                    max_over_v = max_over_v.max(vp - vc);
                }
                if vp < vg - 0.5 {
                    min_under_v = min_under_v.max(vg - vp);
                }
                if let (Some(ref vd), Some(ref gd)) = (&v_drv, &g_drv) {
                    let g = gd.get(i).copied().unwrap_or(1e-7).max(1e-7);
                    let v_th = vd.get(i).copied().unwrap_or(0.0);
                    let i_pin = ((vp - v_th) * g).abs();
                    if i_pin.is_finite() {
                        max_i_a = max_i_a.max(i_pin);
                    }
                }
            }
            let max_i_ma = max_i_a * 1e3;
            let port_key = if pin.starts_with("GPIO") || pin.starts_with("GP") {
                'G'
            } else {
                pin.chars().nth(1).unwrap_or('A')
            };
            *port_peak_ma.entry(port_key).or_insert(0.0) += max_i_ma;
            if max_i_ma > abs_max_ma {
                findings.push(CircuitLintFinding {
                    reference: spec.reference.clone(),
                    severity: "ERROR".to_string(),
                    headline: format!(
                        "{} pin {pin} over-current: {max_i_ma:.1} mA (abs max {abs_max_ma:.0} mA)",
                        spec.reference
                    ),
                    explanation: format!(
                        "Pin {pin} on net `{node}` exceeded {} absolute maximum DC current rating ({abs_max_ma:.0} mA). Add a series current-limiting resistor or MOSFET driver.",
                        spec.variant.label()
                    ),
                });
            } else if max_i_ma > warn_ma {
                findings.push(CircuitLintFinding {
                    reference: spec.reference.clone(),
                    severity: "WARN".to_string(),
                    headline: format!(
                        "{} pin {pin} high load: {max_i_ma:.1} mA (recommended <= {warn_ma:.0} mA)",
                        spec.reference
                    ),
                    explanation: format!(
                        "Pin {pin} on net `{node}` is sourcing/sinking above nominal CMOS drive; output voltage droop may occur."
                    ),
                });
            }
            if max_over_v > 0.5 || min_under_v > 0.5 {
                findings.push(CircuitLintFinding {
                    reference: spec.reference.clone(),
                    severity: "ERROR".to_string(),
                    headline: format!(
                        "{} pin {pin} ESD clamp violation ({:.2} V outside rails)",
                        spec.reference,
                        max_over_v.max(min_under_v)
                    ),
                    explanation: format!(
                        "Net `{node}` exceeded [GND−0.5 V, VDD+0.5 V], forward-biasing internal {} ESD protection diodes.",
                        spec.variant.label()
                    ),
                });
            }
        }
        for (port_ch, sum_ma) in port_peak_ma {
            if sum_ma > 200.0 {
                findings.push(CircuitLintFinding {
                    reference: spec.reference.clone(),
                    severity: "ERROR".to_string(),
                    headline: format!(
                        "{} PORT{port_ch} total current {sum_ma:.0} mA exceeds 200 mA limit",
                        spec.reference
                    ),
                    explanation: "Aggregate port current exceeds package VCC/GND bondwire rating."
                        .to_string(),
                });
            }
        }
    }
    findings
}

/// Convergence Root-Cause Pinpointer (`FR-SIM-06`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvergenceDiagnosis {
    pub suspect_node: Option<String>,
    pub suspect_components: Vec<String>,
    pub summary: String,
    pub rescue_hint: String,
}

#[must_use]
pub fn pinpoint_convergence_root_cause(
    doc: &SchematicDocument,
    spice_log: &str,
) -> ConvergenceDiagnosis {
    let lower = spice_log.to_ascii_lowercase();
    let mut suspect_node = None;

    for line in spice_log.lines() {
        let l = line.to_ascii_lowercase();
        if let Some(pos) = l.find("check node ") {
            let tok = line[pos + 11..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            if !tok.is_empty() {
                suspect_node = Some(tok.to_string());
                break;
            }
        }
    }

    let mut suspect_components = Vec::new();
    if let Some(ref node) = suspect_node {
        for net in &doc.nets {
            if net.name.eq_ignore_ascii_case(node)
                || crate::deck::sanitize_node_name(&net.name).eq_ignore_ascii_case(node)
            {
                for &pid in &net.pins {
                    if let Some(p) = doc.pins.get(pid.0 as usize) {
                        if let Some(c) = doc.components.get(p.component.0 as usize) {
                            if !suspect_components.contains(&c.reference) {
                                suspect_components.push(c.reference.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    let (summary, rescue_hint) = if lower.contains("singular matrix") {
        (
            "Singular matrix: floating node or loop of ideal voltage sources/inductors."
                .to_string(),
            "Apply 1-click Rescue: gshunt=1e-12 (adds 1 TOhm leak to every node)".to_string(),
        )
    } else if lower.contains("timestep too small") {
        (
            "Transient timestep collapsed at a sharp nonlinear switching edge.".to_string(),
            "Apply 1-click Rescue: uic + reltol=1e-2 + gmin=1e-10".to_string(),
        )
    } else if lower.contains("gmin stepping") || lower.contains("source stepping") {
        (
            "DC operating point struggled to converge.".to_string(),
            "Apply 1-click Rescue: ramp supplies with .tran uic or set gshunt=1e-11".to_string(),
        )
    } else {
        (
            "Simulation reported solver warnings/errors; inspect Console log.".to_string(),
            "Verify ground reference `0`/`GND` and active component pin assignments.".to_string(),
        )
    };

    ConvergenceDiagnosis {
        suspect_node,
        suspect_components,
        summary,
        rescue_hint,
    }
}

/// Helper to check if a path is a valid KiCad project or schematic file.
#[must_use]
pub fn is_kicad_project_path(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("kicad_pro") || e.eq_ignore_ascii_case("kicad_sch"))
}
