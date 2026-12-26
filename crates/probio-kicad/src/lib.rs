//! KiCad 8/9/10+ native S-expression CST parsing, embedded `(lib_symbols ...)` vector
//! geometry extraction, 16-class component parameter enforcement, curated SPICE catalog,
//! lossless surgical write-back, `.kicad_pcb` trace parasitics, `probio.toml` config,
//! and hexagonal IPC sync ports.

pub mod accepted;
pub mod design_block;
pub mod drawing;
pub mod layout;
pub mod library;
pub mod live;
pub mod model_match;
pub mod part_data;
pub mod pcb_and_config;
pub mod project_patch;
mod reference;
pub mod schema;
pub mod schematic;
pub mod sexpr;
pub mod sim_fields;

use probio_core::{ComponentId, NetId};

pub use model_match::{curated_model_for_part, match_model, ModelMatch};
pub use pcb_and_config::{
    figure, About, Assumption, Assumptions, Battery, ChipLoad, Figure, PowerMode, ProbioConfig,
    SpecAssertion,
};
pub use project_patch::{
    open_in_kicad, patches_for_whole_parts, plan_project_patches, write_project_patches,
    PlannedFile,
};
pub use schema::{
    audit_component_parameters, find_curated_model, harvest_ratings, is_fitted, parse_vendor_lib,
    raw_spice_letter, search_curated_models, ComponentClass, ComponentRatings, CuratedModel,
    ImportedSpiceModel, ParameterIssue, ParameterSeverity,
};
pub use schematic::{
    load_hierarchical_schematic, parent_dir, parse_kicad_sch_str, ElectricalNet, LabelKind, LibPin,
    LibSymbol, NetLabel, PinKind, PlacedPin, SchematicComponent, SchematicDocument, SchematicError,
    SchematicWire, SheetInstance, SheetPin, SheetSymbol, SheetView, SpatialIndex, SymbolGraphic,
};
pub use sexpr::{
    apply_symbol_patches_in_memory, compute_contextual_diff, content_hash_fnv64, parse_sexpr,
    write_symbol_patches_atomic, ByteSpan, CstError, DiffLine, DiffLineKind, SexP, SymbolPatch,
    WriteBackOutcome, ALLOWED_WRITEBACK_PROPERTIES,
};

pub use sim_fields::{
    model_from_params, params_with_value, sim_params, source_settings, source_wave,
    value_in_params, wave_period, SheetAnalysis, SourceSettings,
};

/// Hexagonal port for optional live KiCad 9+ Protobuf IPC synchronization (`ADR-0004`).
pub trait KicadIpcPort {
    /// Highlight a component inside a running KiCad session.
    fn highlight_component(&self, component: ComponentId) -> Result<(), String>;

    /// Highlight an electrical net inside a running KiCad session.
    fn highlight_net(&self, net: NetId) -> Result<(), String>;

    /// Push per-component SOA/thermal stress percentages to Pcbnew footprint highlighting.
    fn push_pcb_soa_highlights(&self, stress_by_ref: &[(String, f64)]) -> Result<(), String>;
}
