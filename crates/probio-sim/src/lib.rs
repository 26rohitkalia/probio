//! Simulation ports, sanitized SPICE deck generation, fault injection, and statistical /
//! reliability analysis orchestration.

use probio_core::ComponentId;

/// Supported SPICE simulation analysis kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FaultMode {
    #[default]
    Normal,
    Open,
    Short,
}

/// Request dispatched to a `SimEngine` adapter (e.g. isolated `probio-sim-worker`).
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
    fn run(&self, request: &SimulationRequest) -> Result<String, String>;
}
