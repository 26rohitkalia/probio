//! KiCad 8/9/10+ native S-expression CST parsing, embedded `(lib_symbols ...)` vector
//! geometry extraction, component parameter enforcement, lossless surgical write-back,
//! and hexagonal sync ports.

use probio_core::{ComponentId, NetId};

/// Exact byte span inside an original `.kicad_sch` source buffer for lossless CST patching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteSpan {
    pub start: usize,
    pub end: usize,
}

/// Severity level for declarative component parameter enforcement rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParameterSeverity {
    RequiredBeforeRun,
    RequiredForMcSoa,
    OptionalParasitic,
}

/// Hexagonal port for optional live KiCad 9+ Protobuf IPC synchronization.
pub trait KicadIpcPort {
    /// Highlight a component inside a running KiCad Eeschema session.
    fn highlight_component(&self, component: ComponentId) -> Result<(), String>;

    /// Highlight an electrical net inside a running KiCad session.
    fn highlight_net(&self, net: NetId) -> Result<(), String>;
}
