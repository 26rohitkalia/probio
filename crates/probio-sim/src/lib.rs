//! Simulation ports, strict SPICE deck security sanitizer (`NFR-SEC-01`), KiCad-to-SPICE
//! deck builder, statistical/reliability/device analyses, and crash-isolated `probio-sim-worker`
//! warm-worker supervisor (`ADR-0003`).

pub mod analyses;
pub mod battery;
pub mod bench;
pub mod bundled;
pub mod capacitors;
pub mod checks;
pub mod copper;
pub mod deck;
pub mod find_values;
pub mod instruments;
mod parts;
pub mod power_up;
pub mod regulators;
pub mod sanitizer;
pub mod small_signal;
pub mod specs;
mod supply_names;
pub mod worker_client;
pub mod worker_pool;

use probio_core::signal::SignalDatabase;
use probio_core::ComponentId;
use serde::{Deserialize, Serialize};

pub use analyses::{
    audit_mcu_pin_stress, audit_soa_stress, compute_bh_hysteresis_loop, discover_environment,
    discover_environment_with_bundle_dir, harvest_toleranced_parts, parse_ibis_file,
    pinpoint_convergence_root_cause, run_monte_carlo, run_pvt_corner_matrix,
    run_tornado_sensitivity, simulate_electro_thermal_tj, BhLoopResult, CircuitLintFinding,
    ConvergenceDiagnosis, DeterministicRng, EnvironmentReport, IbisModel, MonteCarloReport,
    PvtCornerResult, SoaComponentReport, ThermalPackageModel, ThermalTrajectory, TolerancedPart,
    TornadoBar, ValueChange,
};
pub use battery::{BatteryLife, ModeUse};
pub use bench::{Bench, PartEffect, PartsThatMatter, Solved};
pub use bundled::{
    bundled_spice_candidate_dirs, sha256_bytes, sha256_hex_bytes, sha256_hex_file,
    verify_bundled_spice_dir, verify_file_sha256, BundledArtifactEntry, BundledSpiceManifest,
    VerifiedBundledRuntime, BUNDLED_MANIFEST_FILENAME, REQUIRED_BUNDLED_CODEMODELS,
};
pub use checks::{
    check_board, explain_net, stress_reports, Abuse, AbuseOutcome, AbuseResult, Basis, BoardFlows,
    BoardReport, CheckCoverage, CheckInput, ChipSupply, LimitedBy, PinDrop, Supply, SupplyFrom,
    Taker, Verdict, VerdictLevel, Why, WhyStep,
};
pub use copper::BoardCopper;
pub use deck::{
    build_spice_deck, mcu_variant, name_traces, resolve_ordered_pin_ids, sanitize_node_name,
    suggest_tran_step, AcSweepKind, AnalysisConfig, DeckError, DeckOptions, FunctionGenWaveform,
    GeneratedDeck, ModelNote, NodeFaultMode, Rail, RailSource, SupplyCase, VirtualBenchElement,
};
pub use find_values::{FindValues, FoundValues, ValueChoice, MOST_PARTS};
pub use instruments::{
    extract_real_component_vi, pin_voltage_at_idx, run_bh_core_spice,
    run_bh_core_spice_with_config, run_device_curve_tracer_with_card, run_electro_thermal_spice,
    run_multi_device_curve_tracer_spice, run_pdn_impedance_spice, run_pdn_impedance_spice_range,
    trace_for_pin, BhCoreConfig, DeviceCurve, MultiDeviceCurveResult, PdnSpiceResult,
};
pub use power_up::{ChipOrder, PowerUp, RisingSupply};
pub use probio_mcu::{ChipStates, Chips};
pub use sanitizer::{sanitize_spice_deck, sanitize_spice_token, SanitizeError, SanitizePolicy};
pub use small_signal::{
    bench_signals, loop_break_points, run_dc_sweep, run_loop_gain, run_noise, source_references,
    DcSweepResult, LoopBreakPoint, LoopGainResult, LoopInjection, LoopProbe, NoiseContributor,
    NoiseResult, SweepTrace, SweepVariable,
};
pub use specs::{applies_to, check_spec, required_analysis, Measured, SpecResult};
pub use worker_client::{
    read_heartbeat_slot, read_worker_response_frame, write_heartbeat_slot,
    write_worker_response_frame, HeartbeatSnapshot, WarmWorkerClient, WorkerCommand,
    WorkerCrashReport, WorkerError, WorkerResponse, WORKER_FRAME_MAGIC,
};
pub use worker_pool::{default_pool_size, WarmWorkerPool};

/// Supported SPICE simulation analysis kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnalysisKind {
    OperatingPoint,
    DcSweep,
    AcSmallSignal,
    Transient,
    Noise,
    TransferFunction,
    PoleZero,
    RfSParameters,
}

/// Non-destructive per-component fault override for interactive debugging and FMEA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FaultMode {
    #[default]
    Normal,
    Open,
    Short,
}

/// Request dispatched to a `SimEngine` adapter (e.g., isolated `probio-sim-worker`).
#[derive(Debug, Clone, PartialEq)]
pub struct SimulationRequest {
    pub analysis: AnalysisKind,
    pub netlist_deck: String,
    pub faults: Vec<(ComponentId, FaultMode)>,
    pub include_parasitics: bool,
}

/// Hexagonal simulation engine port implemented by isolated `libngspice` workers or mock engines.
pub trait SimEngine {
    fn engine_name(&self) -> &'static str;
    fn run(&mut self, request: &SimulationRequest) -> Result<SignalDatabase, String>;
}
