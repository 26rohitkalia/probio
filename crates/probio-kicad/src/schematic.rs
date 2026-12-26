//! KiCad 8/9/10+ schematic parser, embedded `(lib_symbols ...)` vector geometry extractor,
//! exact pin-to-wire net builder, multi-instance hierarchical sheet loader, and `< 0.1 ms`
//! 2D spatial grid hit-test index.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use probio_core::value::value_in_part_name;
use probio_core::{ComponentId, NetId, PinId, WireId};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::bus::{self, aliases_of, buses_of, Bus};
use crate::design_block::limits_in_text;
use crate::drawing::{
    field_spot, is_hidden, letter_size, sheet_notes, sheet_outlines, SheetNote, TextSpot,
};
use crate::library::told_by_symbol;
use crate::pcb_and_config::SpecAssertion;
use crate::reference::settle_reference;
use crate::schema::ComponentClass;
use crate::sexpr::{content_hash_fnv64, parse_sexpr, CstError, SexP};
use crate::sim_fields::{
    params_with_value, read_sheet_text, shown_value, source_settings, SheetAnalysis,
};

#[derive(Debug, Error)]
pub enum SchematicError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("CST parse error: {0}")]
    Cst(#[from] CstError),
    #[error("legacy KiCad 5 `.sch` format is not supported; open and save in KiCad 8/9/10+ first")]
    LegacyFormat,
    #[error("path traversal blocked for sub-sheet `{0}`")]
    PathTraversal(String),
    #[error("cyclic hierarchical sheet reference detected: `{0}`")]
    SheetCycle(String),
}

/// Embedded `(lib_symbols ...)` vector primitive in symbol-local mm coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SymbolGraphic {
    Polyline {
        points: Vec<(f64, f64)>,
        stroke_width: f64,
        fill: bool,
    },
    Rectangle {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        stroke_width: f64,
        fill: bool,
    },
    Circle {
        cx: f64,
        cy: f64,
        radius: f64,
        stroke_width: f64,
        fill: bool,
    },
    Arc {
        start: (f64, f64),
        mid: (f64, f64),
        end: (f64, f64),
        stroke_width: f64,
    },
    /// Words in the symbol itself, centred on a point.
    Text {
        text: String,
        x: f64,
        y: f64,
        angle_deg: f64,
        size: f64,
    },
}

/// How the end of a pin is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinShape {
    /// A bubble: the pin acts when it is low.
    #[serde(default)]
    pub inverted: bool,
    /// A wedge: the pin acts on an edge.
    #[serde(default)]
    pub clock: bool,
}

impl PinShape {
    fn from_kicad(word: &str) -> Self {
        Self {
            inverted: matches!(
                word,
                "inverted"
                    | "inverted_clock"
                    | "input_low"
                    | "output_low"
                    | "clock_low"
                    | "edge_clock_high"
            ),
            clock: word.contains("clock"),
        }
    }
}

/// Pin definition inside a `(lib_symbols ...)` template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibPin {
    pub number: String,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub angle_deg: f64,
    pub length: f64,
    /// KiCad symbol unit (`0` = shared across all units, `1..=N` = unit-specific).
    #[serde(default)]
    pub unit: u32,
    #[serde(default)]
    pub kind: PinKind,
    #[serde(default)]
    pub shape: PinShape,
    #[serde(default)]
    pub hidden: bool,
}

/// What the symbol says a pin does (KiCad's electrical type).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinKind {
    Input,
    Output,
    Bidirectional,
    TriState,
    Passive,
    Free,
    #[default]
    Unspecified,
    PowerIn,
    PowerOut,
    OpenCollector,
    OpenEmitter,
    NoConnect,
}

impl PinKind {
    fn from_kicad(word: &str) -> Self {
        match word {
            "input" => Self::Input,
            "output" => Self::Output,
            "bidirectional" => Self::Bidirectional,
            "tri_state" => Self::TriState,
            "passive" => Self::Passive,
            "free" => Self::Free,
            "power_in" => Self::PowerIn,
            "power_out" => Self::PowerOut,
            "open_collector" => Self::OpenCollector,
            "open_emitter" => Self::OpenEmitter,
            "no_connect" => Self::NoConnect,
            _ => Self::Unspecified,
        }
    }

    /// The pin only listens: it never sets the voltage of its net.
    #[must_use]
    pub const fn only_listens(self) -> bool {
        matches!(self, Self::Input | Self::PowerIn | Self::NoConnect)
    }
}

/// Parsed embedded symbol template from `(lib_symbols ...)`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LibSymbol {
    pub lib_id: String,
    #[serde(default)]
    pub about: String,
    pub graphics: Vec<SymbolGraphic>,
    /// Per-unit graphics (`0` = shared across all units, `1..=N` = unit-specific).
    #[serde(default)]
    pub unit_graphics: HashMap<u32, Vec<SymbolGraphic>>,
    pub pins: Vec<LibPin>,
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub pin_names_hidden: bool,
    #[serde(default)]
    pub pin_numbers_hidden: bool,
    /// How far inside the body a pin's name starts. At zero, names are written along the pins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_names_offset: Option<f64>,
}

impl LibSymbol {
    /// The symbol is drawn in parts, like the two amplifiers of a dual op-amp.
    fn has_several_units(&self) -> bool {
        self.pins.iter().any(|p| p.unit > 1) || self.unit_graphics.keys().any(|&u| u > 1)
    }
}

const fn default_unit_one() -> u32 {
    1
}

/// World-space transformed component pin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlacedPin {
    pub id: PinId,
    pub component: ComponentId,
    pub number: String,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub body_x: f64,
    pub body_y: f64,
    pub net: Option<NetId>,
    #[serde(default)]
    pub kind: PinKind,
    /// The sheet has a no-connect cross on this pin: it is open on purpose.
    #[serde(default)]
    pub no_connect: bool,
    #[serde(default)]
    pub shape: PinShape,
    #[serde(default)]
    pub hidden: bool,
}

/// Placed schematic component in DOD arena storage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchematicComponent {
    pub id: ComponentId,
    pub uuid: String,
    pub sheet_path: String,
    pub source_file: PathBuf,
    pub lib_id: String,
    /// Key of its drawing and pins in `SchematicDocument::lib_symbols`. Usually `lib_id`, but a sheet
    /// can hold its own altered version of a library symbol.
    #[serde(default)]
    pub symbol: String,
    /// Name of this drawn symbol, unique in the project: `R1`, or `IC2A` for unit 1 of a chip that has
    /// several. Readings, edits and links are all keyed by it.
    pub reference: String,
    /// Reference KiCad stores: the same `IC2` for every unit of one chip.
    #[serde(default)]
    pub part: String,
    /// The value inside `value` when that is a whole library name: `10K` for `R1206_10K_1%`.
    #[serde(default)]
    pub short_value: Option<String>,
    pub value: String,
    /// What KiCad's library says about the part: its description and its search words.
    #[serde(default)]
    pub about: String,
    pub x: f64,
    pub y: f64,
    pub rotation_deg: f64,
    pub mirror_x: bool,
    pub mirror_y: bool,
    #[serde(default = "default_unit_one")]
    pub unit: u32,
    pub exclude_from_sim: bool,
    /// Marked "do not populate" in KiCad: the part is not on the board.
    #[serde(default)]
    pub dnp: bool,
    pub properties: HashMap<String, String>,
    pub pins: Vec<PinId>,
    /// Number of hierarchical instances sharing the same underlying symbol UUID in a reused sub-sheet.
    pub shared_instance_count: usize,
    pub bbox_min: (f64, f64),
    pub bbox_max: (f64, f64),
    /// Where KiCad writes the reference and the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_spot: Option<TextSpot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_spot: Option<TextSpot>,
}

impl SchematicComponent {
    /// Another unit of the chip `other` belongs to. Parts not numbered yet (`U?`) are never joined,
    /// nor are two parts that carry one reference by mistake.
    #[must_use]
    pub fn is_other_unit_of(&self, other: &Self) -> bool {
        self.part == other.part
            && self.unit != other.unit
            && !self.part.contains('?')
            && !self.part.starts_with('#')
    }

    #[must_use]
    pub fn prop(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(String::as_str)
    }

    /// Change the value, also where KiCad simulates it from.
    pub fn set_value(&mut self, value: &str) {
        if let Some(params) = params_with_value(self, value) {
            self.properties.insert("Sim.Params".to_string(), params);
        } else if source_settings(self).is_some() {
            // A kind of source its settings can't express: the value alone describes it.
            self.properties.remove("Sim.Params");
            self.properties.remove("Sim.Type");
        }
        self.value = value.to_string();
    }

    /// True for KiCad ERC `power:PWR_FLAG` annotations (`#FLG*`). These are NEVER electrical power
    /// rails and MUST NOT be merged with each other!
    #[must_use]
    pub fn is_pwr_flag(&self) -> bool {
        self.value.eq_ignore_ascii_case("PWR_FLAG")
            || self.lib_id.to_ascii_uppercase().ends_with(":PWR_FLAG")
            || self.reference.to_ascii_uppercase().starts_with("#FLG")
    }

    #[must_use]
    pub fn is_power_symbol(&self) -> bool {
        if self.is_pwr_flag() {
            return false;
        }
        self.reference.starts_with('#') || self.lib_id.starts_with("power:")
    }
}

/// Wire segment in mm schematic coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchematicWire {
    pub id: WireId,
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub net: Option<NetId>,
}

/// Schematic net label (local, global, or hierarchical).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetLabel {
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub kind: LabelKind,
    pub net: Option<NetId>,
    /// Direction it is written away from its wire: 0 right, 90 up, 180 left, 270 down.
    #[serde(default)]
    pub angle_deg: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LabelKind {
    Local,
    Global,
    Hierarchical,
}

/// Resolved logical electrical net connecting touching wires, junctions, labels, and pins.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElectricalNet {
    pub id: NetId,
    pub name: String,
    pub is_ground: bool,
    /// The zero-volt side of something else than `GND`, such as an isolated secondary: `AGND`, `SEC_RET`.
    #[serde(default)]
    pub is_return: bool,
    pub wires: Vec<WireId>,
    pub pins: Vec<PinId>,
}

impl ElectricalNet {
    /// KiCad gave this net no name: `Net_4` on the top sheet, `CH1_Net_4` on a sub-sheet.
    #[must_use]
    pub fn is_unnamed(&self) -> bool {
        self.name.rsplit_once("Net_").is_some_and(|(before, n)| {
            (before.is_empty() || before.ends_with('_'))
                && !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit() || b == b'_')
        })
    }
}

/// Hierarchical sheet instance metadata (`Ch 1..Ch 4`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetInstance {
    pub name: String,
    pub uuid_path: String,
    pub file_path: PathBuf,
    pub instance_index: usize,
    pub total_file_instances: usize,
}

/// Box on a parent sheet that stands for a sub-sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetSymbol {
    /// `sheet_path` of the sub-sheet it opens.
    pub path: String,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub pins: Vec<SheetPin>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetPin {
    pub name: String,
    pub x: f64,
    pub y: f64,
    /// Net it carries, once the sheet behind it has been read.
    #[serde(default)]
    pub net: Option<NetId>,
}

/// What is drawn on one sub-sheet instance. Net ids refer to `SchematicDocument::nets`; parts are in
/// `SchematicDocument::components`, matched by `sheet_path`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetView {
    pub path: String,
    pub parent: String,
    pub name: String,
    pub wires: Vec<SchematicWire>,
    pub junctions: Vec<(f64, f64)>,
    pub labels: Vec<NetLabel>,
    pub sheet_symbols: Vec<SheetSymbol>,
    /// Limits written on it, with the names it uses itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<SpecAssertion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<SheetNote>,
    /// Lines and frames around parts of the circuit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outlines: Vec<SymbolGraphic>,
}

/// Fast uniform 2D spatial grid for `< 0.1 ms` hover/click hit-testing on 2,000+ components.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpatialIndex {
    cell_size_mm: f64,
    component_cells: HashMap<(i32, i32), Vec<ComponentId>>,
    wire_cells: HashMap<(i32, i32), Vec<WireId>>,
}

impl SpatialIndex {
    #[must_use]
    pub fn build(components: &[SchematicComponent], wires: &[SchematicWire]) -> Self {
        let cell = 10.0_f64; // 10 mm cells (~8 KiCad grid steps)
        let mut component_cells: HashMap<(i32, i32), Vec<ComponentId>> = HashMap::new();
        for c in components {
            let x0 = cell_coord(c.bbox_min.0 - 2.0, cell);
            let x1 = cell_coord(c.bbox_max.0 + 2.0, cell);
            let y0 = cell_coord(c.bbox_min.1 - 2.0, cell);
            let y1 = cell_coord(c.bbox_max.1 + 2.0, cell);
            for gx in x0..=x1 {
                for gy in y0..=y1 {
                    component_cells.entry((gx, gy)).or_default().push(c.id);
                }
            }
        }
        let mut wire_cells: HashMap<(i32, i32), Vec<WireId>> = HashMap::new();
        for w in wires {
            let x0 = cell_coord(w.x1.min(w.x2) - 1.5, cell);
            let x1 = cell_coord(w.x1.max(w.x2) + 1.5, cell);
            let y0 = cell_coord(w.y1.min(w.y2) - 1.5, cell);
            let y1 = cell_coord(w.y1.max(w.y2) + 1.5, cell);
            for gx in x0..=x1 {
                for gy in y0..=y1 {
                    wire_cells.entry((gx, gy)).or_default().push(w.id);
                }
            }
        }
        Self {
            cell_size_mm: cell,
            component_cells,
            wire_cells,
        }
    }

    /// Hit-test component body at world `(wx, wy)` in mm.
    #[must_use]
    pub fn hit_test_component(
        &self,
        wx: f64,
        wy: f64,
        components: &[SchematicComponent],
    ) -> Option<ComponentId> {
        let key = (
            cell_coord(wx, self.cell_size_mm),
            cell_coord(wy, self.cell_size_mm),
        );
        let cands = self.component_cells.get(&key)?;
        for &cid in cands {
            if let Some(c) = components.get(cid.0 as usize) {
                if wx >= c.bbox_min.0 - 1.2
                    && wx <= c.bbox_max.0 + 1.2
                    && wy >= c.bbox_min.1 - 1.2
                    && wy <= c.bbox_max.1 + 1.2
                {
                    return Some(cid);
                }
            }
        }
        None
    }

    /// Hit-test wire within `tolerance_mm` of world `(wx, wy)`.
    #[must_use]
    pub fn hit_test_wire(
        &self,
        wx: f64,
        wy: f64,
        tolerance_mm: f64,
        wires: &[SchematicWire],
    ) -> Option<WireId> {
        let key = (
            cell_coord(wx, self.cell_size_mm),
            cell_coord(wy, self.cell_size_mm),
        );
        let cands = self.wire_cells.get(&key)?;
        let mut best: Option<(WireId, f64)> = None;
        for &wid in cands {
            if let Some(w) = wires.get(wid.0 as usize) {
                let d = point_to_segment_dist(wx, wy, w.x1, w.y1, w.x2, w.y2);
                if d <= tolerance_mm && best.map_or(true, |(_, bd)| d < bd) {
                    best = Some((wid, d));
                }
            }
        }
        best.map(|(id, _)| id)
    }
}

#[allow(clippy::cast_possible_truncation)]
fn cell_coord(v: f64, cell: f64) -> i32 {
    (v / cell).floor() as i32
}

fn point_to_segment_dist(px: f64, py: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-12 {
        return (px - x1).hypot(py - y1);
    }
    let t = (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0);
    (px - (x1 + t * dx)).hypot(py - (y1 + t * dy))
}

/// Complete parsed KiCad schematic (single sheet or flattened multi-instance hierarchy).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SchematicDocument {
    pub version: u64,
    pub source_hash: u64,
    /// Content hash of every file this document was read from, keyed like
    /// `SchematicComponent::source_file`. Detects outside edits to any sheet, not just the root.
    #[serde(skip)]
    pub file_hashes: HashMap<PathBuf, u64>,
    pub warnings: Vec<String>,
    pub lib_symbols: HashMap<String, LibSymbol>,
    pub components: Vec<SchematicComponent>,
    pub pins: Vec<PlacedPin>,
    pub wires: Vec<SchematicWire>,
    pub junctions: Vec<(f64, f64)>,
    pub labels: Vec<NetLabel>,
    pub nets: Vec<ElectricalNet>,
    /// The net taken as zero volts because the drawing names none `GND` or `0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assumed_ground: Option<String>,
    pub sheets: Vec<SheetInstance>,
    /// Sub-sheet boxes on the top sheet, whose own drawing is `wires`, `junctions` and `labels`.
    #[serde(default)]
    pub sheet_symbols: Vec<SheetSymbol>,
    #[serde(default)]
    pub sub_sheets: Vec<SheetView>,
    /// SPICE directives extracted from schematic `(text "...")` boxes (`.model`, `.subckt`, `.param`, `.include`, `.lib`, `.ic`).
    #[serde(default)]
    pub spice_directives: Vec<String>,
    /// Analysis written on the sheet, such as `.tran 1u 10m`.
    #[serde(default)]
    pub analysis: Option<SheetAnalysis>,
    /// Limits written on the root sheet by a design block.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<SpecAssertion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<SheetNote>,
    /// Lines and frames around parts of the circuit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outlines: Vec<SymbolGraphic>,
    /// Buses of this sheet, until all sheets are joined.
    #[serde(skip)]
    pub(crate) buses: Vec<Bus>,
    #[serde(skip)]
    pub(crate) bus_aliases: HashMap<String, Vec<String>>,
    #[serde(skip)]
    pub spatial_index: SpatialIndex,
}

/// Parse a `.kicad_sch` string in memory (single sheet).
pub fn parse_kicad_sch_str(
    src: &str,
    source_path: &Path,
) -> Result<SchematicDocument, SchematicError> {
    let mut doc = parse_sheet(src, source_path, None)?;
    name_symbols(&mut doc);
    settle_reference(&mut doc);
    Ok(doc)
}

/// `A` for unit 1, as KiCad writes it: `Z` is followed by `AA`.
fn unit_letters(unit: u32) -> String {
    let mut n = unit.max(1);
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push(b'A' + u8::try_from(n % 26).unwrap_or(0));
        n /= 26;
    }
    out.iter().rev().map(|&b| char::from(b)).collect()
}

/// Give every drawn symbol its own name: units of one chip get KiCad's letters, and symbols that
/// share a name by mistake get a number.
fn name_symbols(doc: &mut SchematicDocument) {
    let mut taken: HashSet<String> = HashSet::new();
    // Names KiCad stores as they are come first, so a lettered unit never takes one of them.
    let lettered = |doc: &SchematicDocument, c: &SchematicComponent| {
        doc.lib_symbols
            .get(&c.symbol)
            .is_some_and(LibSymbol::has_several_units)
    };
    let (units, plain): (Vec<usize>, Vec<usize>) =
        (0..doc.components.len()).partition(|&i| lettered(doc, &doc.components[i]));
    for comp in &mut doc.components {
        if matches!(
            ComponentClass::classify(comp),
            ComponentClass::Resistor | ComponentClass::Capacitor | ComponentClass::Inductor
        ) {
            comp.short_value = value_in_part_name(&comp.value);
        }
        if let Some(shown) = shown_value(comp) {
            comp.short_value = Some(shown);
        }
    }
    for (several, list) in [(false, plain), (true, units)] {
        for i in list {
            let comp = &mut doc.components[i];
            if comp.part.starts_with('#') {
                continue;
            }
            let own = if several {
                format!("{}{}", comp.part, unit_letters(comp.unit))
            } else {
                comp.part.clone()
            };
            let mut name = own.clone();
            let mut n = 2;
            while !taken.insert(name.to_ascii_uppercase()) {
                name = format!("{own}_{n}");
                n += 1;
            }
            comp.reference = name;
        }
    }
}

/// One sheet on its own, with the references as KiCad stores them.
///
/// `copy` is the path of the sheet box it is opened through. A sheet used several times is one file
/// that stores a reference and a unit for each copy.
fn parse_sheet(
    src: &str,
    source_path: &Path,
    copy: Option<&str>,
) -> Result<SchematicDocument, SchematicError> {
    if src.trim_start().starts_with("EESchema Schematic File") {
        return Err(SchematicError::LegacyFormat);
    }
    let root = parse_sexpr(src)?;
    let instance_paths = match copy {
        Some(path) => vec![path.to_string()],
        None => vec![format!("/{}", node_uuid(&root)), "/".to_string()],
    };
    let version = root
        .find_child("version")
        .and_then(SexP::as_list)
        .and_then(|items| items.get(1))
        .and_then(SexP::as_atom)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    let mut warnings = Vec::new();
    if version > 20_260_101 {
        warnings.push(format!(
            "KiCad schema version {version} is newer than tested 2025/2026 releases; forward-compatibility mode active"
        ));
    }

    let mut lib_symbols = HashMap::new();
    if let Some(ls_node) = root.find_child("lib_symbols") {
        for sym_node in ls_node.children_with_head("symbol") {
            if let Some(lib_sym) = parse_lib_symbol(sym_node) {
                lib_symbols.insert(lib_sym.lib_id.clone(), lib_sym);
            }
        }
        // Resolve KiCad `(extends "ParentLibSym")` inheritance (supports optional library prefix)
        let keys: Vec<String> = lib_symbols.keys().cloned().collect();
        for key in keys {
            let parent_name = lib_symbols.get(&key).and_then(|s| s.extends.clone());
            if let Some(pname) = parent_name {
                let lib_prefix = key.split(':').next().unwrap_or("");
                let parent_opt = lib_symbols
                    .get(&pname)
                    .or_else(|| lib_symbols.get(&format!("{lib_prefix}:{pname}")))
                    .cloned();
                if let Some(parent) = parent_opt {
                    if let Some(child) = lib_symbols.get_mut(&key) {
                        if child.graphics.is_empty() {
                            child.graphics = parent.graphics;
                        }
                        if child.unit_graphics.is_empty() {
                            child.unit_graphics = parent.unit_graphics;
                        }
                        if child.pins.is_empty() {
                            child.pins = parent.pins;
                            child.pin_names_hidden = parent.pin_names_hidden;
                            child.pin_numbers_hidden = parent.pin_numbers_hidden;
                            child.pin_names_offset = parent.pin_names_offset;
                        }
                    }
                }
            }
        }
    }

    let crosses: Vec<(f64, f64)> = root
        .children_with_head("no_connect")
        .map(|n| parse_at(n.find_child("at")))
        .map(|(x, y, _)| (x, y))
        .collect();
    let mut components = Vec::new();
    let mut pins = Vec::new();

    for sym_node in root.children_with_head("symbol") {
        let lib_id = sym_node
            .find_child("lib_id")
            .and_then(SexP::as_list)
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
            .unwrap_or("")
            .to_string();
        let symbol = sym_node
            .find_child("lib_name")
            .and_then(SexP::as_list)
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
            .filter(|name| lib_symbols.contains_key(*name))
            .map_or_else(|| lib_id.clone(), str::to_string);
        let uuid = sym_node
            .find_child("uuid")
            .and_then(SexP::as_list)
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
            .unwrap_or("")
            .to_string();
        let (x, y, rot) = parse_at(sym_node.find_child("at"));
        let mirror = sym_node
            .find_child("mirror")
            .and_then(SexP::as_list)
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
            .unwrap_or("");
        let mirror_x = mirror == "x";
        let mirror_y = mirror == "y";
        let mut unit = sym_node
            .find_child("unit")
            .and_then(SexP::as_list)
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1);
        let dnp = sym_node
            .find_child("dnp")
            .and_then(SexP::as_list)
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
            == Some("yes");
        let exclude_from_sim = dnp
            || sym_node
                .find_child("exclude_from_sim")
                .and_then(SexP::as_list)
                .and_then(|items| items.get(1))
                .and_then(SexP::as_atom)
                == Some("yes");

        let mut properties = HashMap::new();
        let (mut reference_spot, mut value_spot) = (None, None);
        for prop in sym_node.children_with_head("property") {
            if let Some(items) = prop.as_list() {
                if let (Some(k), Some(v)) = (
                    items.get(1).and_then(SexP::as_atom),
                    items.get(2).and_then(SexP::as_atom),
                ) {
                    properties.insert(k.to_string(), v.to_string());
                    let spot = || field_spot(prop, rot, mirror_x, mirror_y);
                    match k {
                        "Reference" => reference_spot = spot(),
                        "Value" => value_spot = spot(),
                        _ => {}
                    }
                }
            }
        }
        // Harvest KiCad 7/8/9 `(instances (project ... (path "<p>" (reference "<ref>") (unit N))))`
        let instance_entries = parse_symbol_instances(sym_node);
        for (ipath, iref, iunit) in &instance_entries {
            properties.insert(format!("__inst_ref:{ipath}"), iref.clone());
            if let Some(u) = iunit {
                properties.insert(format!("__inst_unit:{ipath}"), u.to_string());
            }
        }
        let mut reference = properties
            .get("Reference")
            .cloned()
            .unwrap_or_else(|| format!("U{}", components.len() + 1));
        if let Some((_, iref, iunit)) = instance_paths
            .iter()
            .find_map(|path| instance_entries.iter().find(|(p, _, _)| p == path))
        {
            if !iref.is_empty() {
                reference.clone_from(iref);
            }
            if let Some(u) = iunit {
                unit = *u;
            }
        }
        let value = properties.get("Value").cloned().unwrap_or_default();

        let comp_id = ComponentId(u32::try_from(components.len()).unwrap_or(u32::MAX));
        let mut comp_pins = Vec::new();
        let mut min_x = x - 2.54;
        let mut max_x = x + 2.54;
        let mut min_y = y - 2.54;
        let mut max_y = y + 2.54;

        if let Some(template) = lib_symbols.get(&symbol) {
            let has_multi_unit = template.pins.iter().any(|lp| lp.unit > 1);
            for lp in &template.pins {
                // Only attach pins belonging to this placed unit (or shared unit 0)!
                if has_multi_unit && lp.unit != 0 && lp.unit != unit {
                    continue;
                }
                let (wx, wy) = transform_lib_point(lp.x, lp.y, x, y, rot, mirror_x, mirror_y);
                let ang_rad = lp.angle_deg.to_radians();
                let bx_local = lp.x + lp.length * ang_rad.cos();
                let by_local = lp.y + lp.length * ang_rad.sin();
                let (bx, by) =
                    transform_lib_point(bx_local, by_local, x, y, rot, mirror_x, mirror_y);
                min_x = min_x.min(wx).min(bx);
                max_x = max_x.max(wx).max(bx);
                min_y = min_y.min(wy).min(by);
                max_y = max_y.max(wy).max(by);
                let pid = PinId(u32::try_from(pins.len()).unwrap_or(u32::MAX));
                pins.push(PlacedPin {
                    id: pid,
                    component: comp_id,
                    number: lp.number.clone(),
                    name: lp.name.clone(),
                    x: wx,
                    y: wy,
                    body_x: bx,
                    body_y: by,
                    net: None,
                    kind: lp.kind,
                    shape: lp.shape,
                    hidden: lp.hidden,
                    no_connect: crosses
                        .iter()
                        .any(|&(cx, cy)| (cx - wx).hypot(cy - wy) < 0.1),
                });
                comp_pins.push(pid);
            }
        }

        components.push(SchematicComponent {
            id: comp_id,
            uuid,
            sheet_path: "/".to_string(),
            source_file: source_path.to_path_buf(),
            lib_id,
            about: lib_symbols
                .get(&symbol)
                .map(|s| s.about.clone())
                .unwrap_or_default(),
            symbol,
            part: reference.clone(),
            short_value: None,
            reference,
            value,
            x,
            y,
            rotation_deg: rot,
            mirror_x,
            mirror_y,
            unit,
            exclude_from_sim,
            dnp,
            properties,
            pins: comp_pins,
            shared_instance_count: 1,
            bbox_min: (min_x, min_y),
            bbox_max: (max_x, max_y),
            reference_spot,
            value_spot,
        });
        if let Some(comp) = components.last_mut() {
            if let Some(template) = lib_symbols.get(&comp.symbol) {
                let names: Vec<&str> = template.pins.iter().map(|p| p.name.as_str()).collect();
                if let Some(word) = told_by_symbol(comp, &names) {
                    let known = comp.about.to_ascii_uppercase();
                    if !known.contains(&word.to_ascii_uppercase()) {
                        let sep = if known.is_empty() { "" } else { ", " };
                        comp.about = format!("{}{sep}{word}", comp.about);
                    }
                }
            }
        }
    }

    let mut wires = Vec::new();
    for wire_node in root.children_with_head("wire") {
        if let Some(pts) = wire_node.find_child("pts") {
            let coords: Vec<(f64, f64)> = pts
                .children_with_head("xy")
                .filter_map(|xy| Some((xy.f64_at(1)?, xy.f64_at(2)?)))
                .collect();
            for pair in coords.windows(2) {
                let wid = WireId(u32::try_from(wires.len()).unwrap_or(u32::MAX));
                wires.push(SchematicWire {
                    id: wid,
                    x1: pair[0].0,
                    y1: pair[0].1,
                    x2: pair[1].0,
                    y2: pair[1].1,
                    net: None,
                });
            }
        }
    }

    let mut junctions = Vec::new();
    for j in root.children_with_head("junction") {
        let (jx, jy, _) = parse_at(j.find_child("at"));
        junctions.push((jx, jy));
    }

    let mut labels = Vec::new();
    for (tag, kind) in [
        ("label", LabelKind::Local),
        ("global_label", LabelKind::Global),
        ("hierarchical_label", LabelKind::Hierarchical),
    ] {
        for l in root.children_with_head(tag) {
            if let Some(name) = l
                .as_list()
                .and_then(|items| items.get(1))
                .and_then(SexP::as_atom)
            {
                let (lx, ly, angle_deg) = parse_at(l.find_child("at"));
                labels.push(NetLabel {
                    name: name.to_string(),
                    x: lx,
                    y: ly,
                    kind,
                    net: None,
                    angle_deg,
                });
            }
        }
    }

    // Harvest embedded SPICE directives from schematic `(text "...")` boxes
    let mut spice_directives = Vec::new();
    let mut analysis = None;
    let mut limits = Vec::new();
    for txt in root
        .children_with_head("text")
        .chain(root.children_with_head("text_box"))
    {
        if let Some(body) = txt
            .as_list()
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
        {
            let (statements, asked) = read_sheet_text(body);
            spice_directives.extend(statements);
            analysis = analysis.or(asked);
            limits.extend(limits_in_text(body));
        }
    }

    let nets = build_electrical_nets(
        &mut components,
        &mut pins,
        &mut wires,
        &junctions,
        &mut labels,
    );
    let spatial_index = SpatialIndex::build(&components, &wires);
    let sheets = vec![SheetInstance {
        name: "Root".to_string(),
        uuid_path: "/".to_string(),
        file_path: source_path.to_path_buf(),
        instance_index: 1,
        total_file_instances: 1,
    }];

    let sheet_symbols = parse_sheet_symbols(&root);
    let buses = buses_of(&root, &labels, &sheet_symbols, &junctions);
    Ok(SchematicDocument {
        version,
        source_hash: content_hash_fnv64(src.as_bytes()),
        sheet_symbols,
        sub_sheets: Vec::new(),
        file_hashes: HashMap::from([(
            source_path.to_path_buf(),
            content_hash_fnv64(src.as_bytes()),
        )]),
        warnings,
        lib_symbols,
        components,
        pins,
        wires,
        junctions,
        labels,
        nets,
        sheets,
        assumed_ground: None,
        spice_directives,
        analysis,
        limits,
        notes: sheet_notes(&root),
        outlines: sheet_outlines(&root),
        buses,
        bus_aliases: aliases_of(&root),
        spatial_index,
    })
}

#[derive(Debug, Clone)]
struct CollectedSheet {
    name: String,
    uuid_path: String,
    parent_uuid_path: String,
    file_path: PathBuf,
    /// `(pin_name, x, y)` in the parent sheet's coordinate space.
    sheet_pins: Vec<(String, f64, f64)>,
}

impl SchematicDocument {
    /// `id` and the other units of the same chip. They are one part on the board, with one value.
    #[must_use]
    pub fn units_of(&self, id: ComponentId) -> Vec<ComponentId> {
        let Some(comp) = self.components.get(id.0 as usize) else {
            return vec![id];
        };
        let mut units = vec![id];
        units.extend(
            self.components
                .iter()
                .filter(|c| c.is_other_unit_of(comp))
                .map(|c| c.id),
        );
        units
    }

    /// True if both documents were read from byte-identical files.
    #[must_use]
    pub fn same_files_as(&self, other: &Self) -> bool {
        let mut mine: Vec<u64> = self.file_hashes.values().copied().collect();
        let mut theirs: Vec<u64> = other.file_hashes.values().copied().collect();
        mine.sort_unstable();
        theirs.sort_unstable();
        mine == theirs
    }
}

/// Folder containing `path`. `Path::parent` returns an empty path for a bare file name, which
/// cannot be opened or canonicalized.
#[must_use]
pub fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Recursively load a KiCad schematic including multi-instance `(sheet ...)` sub-sheets,
/// preserving sub-sheet electrical nets, resolving `(sheet (pin ...))` ↔ `hierarchical_label`,
/// merging `global_label` & power nets across sheets, applying `(instances ...)` references,
/// and enforcing cycle detection and canonical path-traversal guards (`FR-KICAD-03`).
pub fn load_hierarchical_schematic(root_sch: &Path) -> Result<SchematicDocument, SchematicError> {
    let canonical_root_dir = parent_dir(root_sch).canonicalize()?;
    let src = fs::read_to_string(root_sch)?;
    let mut doc = parse_sheet(&src, root_sch, None)?;

    let mut file_counts: HashMap<PathBuf, usize> = HashMap::new();
    let mut stack = HashSet::new();
    let canonical_root_file = root_sch.canonicalize()?;
    stack.insert(canonical_root_file.clone());
    *file_counts.entry(canonical_root_file).or_insert(0) += 1;

    let root_sexp = parse_sexpr(&src)?;
    let root_uuid = node_uuid(&root_sexp);
    let mut extra_sheets = Vec::new();
    collect_subsheets(
        &root_sexp,
        parent_dir(root_sch),
        &canonical_root_dir,
        "",
        &mut stack,
        &mut file_counts,
        &mut extra_sheets,
    )?;

    // Track `(sheet_uuid_path -> net_id_at_sheet_point)` & global/power net registry across sheets
    let mut sheet_wires_by_path: HashMap<String, Vec<SchematicWire>> = HashMap::new();
    sheet_wires_by_path.insert("/".to_string(), doc.wires.clone());
    let mut global_net_by_key: HashMap<String, usize> = HashMap::new();
    for l in &doc.labels {
        if l.kind == LabelKind::Global {
            if let Some(nid) = l.net {
                global_net_by_key
                    .entry(l.name.clone())
                    .or_insert(nid.0 as usize);
            }
        }
    }
    for comp in &doc.components {
        if comp.is_power_symbol() && !comp.value.is_empty() {
            let key = net_key(&comp.value);
            if let Some(&pid) = comp.pins.first() {
                if let Some(nid) = doc.pins.get(pid.0 as usize).and_then(|p| p.net) {
                    global_net_by_key.entry(key).or_insert(nid.0 as usize);
                }
            }
        }
    }
    for (idx, net) in doc.nets.iter().enumerate() {
        if net.is_ground {
            global_net_by_key.entry("0".to_string()).or_insert(idx);
        }
    }

    // Nets that turn out to be one, by index.
    let mut joins: Vec<(usize, usize)> = Vec::new();
    let mut bus_sheets = vec![bus::Sheet {
        path: "/".to_string(),
        buses: std::mem::take(&mut doc.buses),
        nets: named_nets(&doc.labels),
    }];
    // Pins of sheets that no wire leads to: what they touch, by sheet and place.
    let mut touched: HashMap<(String, (i64, i64)), usize> = HashMap::new();
    for p in &doc.pins {
        if let Some(net) = p.net {
            touched.insert(("/".to_string(), quantize_pt(p.x, p.y)), net.0 as usize);
        }
    }
    let mut prefix_by_path: HashMap<String, String> = HashMap::new();
    let mut net_names: HashSet<String> = doc
        .nets
        .iter()
        .map(|n| n.name.to_ascii_uppercase())
        .collect();
    for sh in extra_sheets {
        let total = *file_counts.get(&sh.file_path).unwrap_or(&1);
        let idx = doc
            .sheets
            .iter()
            .filter(|s| s.file_path == sh.file_path)
            .count()
            + 1;
        doc.sheets.push(SheetInstance {
            name: sh.name.clone(),
            uuid_path: sh.uuid_path.clone(),
            file_path: sh.file_path.clone(),
            instance_index: idx,
            total_file_instances: total,
        });
        let sub_src = fs::read_to_string(&sh.file_path)?;
        // KiCad stores one reference and unit per copy, keyed by `/<root uuid><sheet path>`.
        let copy = format!("/{root_uuid}{}", sh.uuid_path);
        let sub_doc = parse_sheet(&sub_src, &sh.file_path, Some(&copy))?;
        doc.file_hashes.extend(sub_doc.file_hashes);
        // Each file has its own symbols: one name can stand for different drawings.
        let mut renamed: HashMap<String, String> = HashMap::new();
        for (name, symbol) in sub_doc.lib_symbols {
            let mut key = name.clone();
            let mut n = 2;
            while doc.lib_symbols.get(&key).is_some_and(|s| *s != symbol) {
                key = format!("{name}#{n}");
                n += 1;
            }
            if key != name {
                renamed.insert(name, key.clone());
            }
            doc.lib_symbols.insert(key, symbol);
        }
        doc.spice_directives.extend(sub_doc.spice_directives);
        doc.analysis = doc.analysis.or(sub_doc.analysis);
        doc.bus_aliases.extend(sub_doc.bus_aliases);

        // Map each local `sub_doc.nets` index -> unified `doc.nets` index
        let mut sub_net_map: HashMap<usize, usize> = HashMap::new();

        // 1. Bind sub-sheet `hierarchical_label` nets to parent `(sheet (pin "<name>" (at x y)))` nets!
        let parent_wires = sheet_wires_by_path
            .get(&sh.parent_uuid_path)
            .cloned()
            .unwrap_or_default();
        for (pin_name, px, py) in &sh.sheet_pins {
            let parent_net = parent_wires
                .iter()
                .find(|w| point_to_segment_dist(*px, *py, w.x1, w.y1, w.x2, w.y2) < 0.1)
                .and_then(|w| w.net)
                .map(|nid| nid.0 as usize);
            if let Some(p_nid) = parent_net {
                for l in &sub_doc.labels {
                    if l.kind == LabelKind::Hierarchical && l.name.eq_ignore_ascii_case(pin_name) {
                        if let Some(sub_nid) = l.net {
                            // A sheet may join two nets of the one above it.
                            let first = *sub_net_map.entry(sub_nid.0 as usize).or_insert(p_nid);
                            joins.push((first, p_nid));
                        }
                    }
                }
            }
        }

        // 2. Bind sub-sheet `global_label`, ground, and `power:` symbol nets to global nets!
        for l in &sub_doc.labels {
            if l.kind == LabelKind::Global {
                if let Some(sub_nid) = l.net {
                    if let Some(&g_nid) = global_net_by_key.get(&l.name) {
                        let first = *sub_net_map.entry(sub_nid.0 as usize).or_insert(g_nid);
                        joins.push((first, g_nid));
                    }
                }
            }
        }
        for comp in &sub_doc.components {
            if comp.is_power_symbol() && !comp.value.is_empty() {
                let key = net_key(&comp.value);
                for &pid in &comp.pins {
                    if let Some(sub_nid) = sub_doc.pins.get(pid.0 as usize).and_then(|p| p.net) {
                        if let Some(&g_nid) = global_net_by_key.get(&key) {
                            let first = *sub_net_map.entry(sub_nid.0 as usize).or_insert(g_nid);
                            joins.push((first, g_nid));
                        }
                    }
                }
            }
        }

        // 3. Allocate fresh unified `doc.nets` for sub-sheet-local nets (prefixed cleanly by sheet name)
        // Prefix with the whole chain of sheet names: a reused sheet repeats its children's names,
        // and two nets with one name would be shorted together in the SPICE deck.
        let own_name = sh.name.replace('/', "_");
        let prefix = prefix_by_path
            .get(&sh.parent_uuid_path)
            .map_or_else(|| own_name.clone(), |parent| format!("{parent}_{own_name}"));
        prefix_by_path.insert(sh.uuid_path.clone(), prefix.clone());
        for (s_idx, s_net) in sub_doc.nets.iter().enumerate() {
            if let Some(&target_nid) = sub_net_map.get(&s_idx) {
                if s_net.is_ground {
                    doc.nets[target_nid].is_ground = true;
                    let ground = *global_net_by_key
                        .entry("0".to_string())
                        .or_insert(target_nid);
                    joins.push((ground, target_nid));
                }
                continue;
            }
            if s_net.is_ground {
                if let Some(&g_nid) = global_net_by_key.get("0") {
                    sub_net_map.insert(s_idx, g_nid);
                    continue;
                }
            }
            let new_idx = doc.nets.len();
            let scoped_name = if s_net.is_ground {
                s_net.name.clone()
            } else {
                let base = format!("{prefix}_{}", s_net.name);
                let mut name = base.clone();
                let mut n = 2;
                while !net_names.insert(name.to_ascii_uppercase()) {
                    name = format!("{base}_{n}");
                    n += 1;
                }
                name
            };
            doc.nets.push(ElectricalNet {
                id: NetId(u32::try_from(new_idx).unwrap_or(u32::MAX)),
                name: scoped_name,
                is_ground: s_net.is_ground,
                is_return: false,
                wires: Vec::new(),
                pins: Vec::new(),
            });
            if s_net.is_ground {
                global_net_by_key.entry("0".to_string()).or_insert(new_idx);
            }
            sub_net_map.insert(s_idx, new_idx);
        }

        // Register any newly created global/power nets from this sub-sheet for sibling sheets
        for l in &sub_doc.labels {
            if l.kind == LabelKind::Global {
                if let Some(sub_nid) = l.net {
                    if let Some(&u_nid) = sub_net_map.get(&(sub_nid.0 as usize)) {
                        global_net_by_key.entry(l.name.clone()).or_insert(u_nid);
                    }
                }
            }
        }
        for comp in &sub_doc.components {
            if comp.is_power_symbol() && !comp.value.is_empty() {
                let key = net_key(&comp.value);
                if let Some(&pid) = comp.pins.first() {
                    if let Some(sub_nid) = sub_doc.pins.get(pid.0 as usize).and_then(|p| p.net) {
                        if let Some(&u_nid) = sub_net_map.get(&(sub_nid.0 as usize)) {
                            global_net_by_key.entry(key).or_insert(u_nid);
                        }
                    }
                }
            }
        }

        // 4. Record sub-sheet wires with unified net IDs (for nested child sheet pin lookups)
        let remapped_sub_wires: Vec<SchematicWire> = sub_doc
            .wires
            .iter()
            .cloned()
            .map(|mut w| {
                w.net = w
                    .net
                    .and_then(|nid| sub_net_map.get(&(nid.0 as usize)).copied())
                    .map(|u| NetId(u32::try_from(u).unwrap_or(u32::MAX)));
                w
            })
            .collect();
        let mut labels = sub_doc.labels;
        for l in &mut labels {
            l.net = l
                .net
                .and_then(|nid| sub_net_map.get(&(nid.0 as usize)).copied())
                .map(|u| NetId(u32::try_from(u).unwrap_or(u32::MAX)));
        }
        let mut sheet_symbols = sub_doc.sheet_symbols;
        for s in &mut sheet_symbols {
            s.path = format!("{}{}", sh.uuid_path, s.path);
        }
        let mut buses = sub_doc.buses;
        for (path, _) in buses.iter_mut().flat_map(|b| &mut b.pins) {
            *path = format!("{}{path}", sh.uuid_path);
        }
        bus_sheets.push(bus::Sheet {
            path: sh.uuid_path.clone(),
            buses,
            nets: named_nets(&labels),
        });
        for p in &sub_doc.pins {
            let net = p.net.and_then(|n| sub_net_map.get(&(n.0 as usize)));
            if let Some(&net) = net {
                touched.insert((sh.uuid_path.clone(), quantize_pt(p.x, p.y)), net);
            }
        }
        for (name, x, y) in &sh.sheet_pins {
            let own = labels
                .iter()
                .find(|l| l.kind == LabelKind::Hierarchical && l.name.eq_ignore_ascii_case(name))
                .and_then(|l| l.net);
            if let Some(own) = own.map(|n| n.0 as usize) {
                let place = (sh.parent_uuid_path.clone(), quantize_pt(*x, *y));
                let first = *touched.entry(place).or_insert(own);
                joins.push((first, own));
            }
        }
        // The box this sheet is opened through shows what its pins carry.
        let parent_boxes = match doc
            .sub_sheets
            .iter_mut()
            .find(|v| v.path == sh.parent_uuid_path)
        {
            Some(view) => &mut view.sheet_symbols,
            None => &mut doc.sheet_symbols,
        };
        for pin in parent_boxes
            .iter_mut()
            .filter(|b| b.path == sh.uuid_path)
            .flat_map(|b| &mut b.pins)
        {
            pin.net = labels
                .iter()
                .find(|l| {
                    l.kind == LabelKind::Hierarchical && l.name.eq_ignore_ascii_case(&pin.name)
                })
                .and_then(|l| l.net);
        }
        doc.sub_sheets.push(SheetView {
            path: sh.uuid_path.clone(),
            parent: sh.parent_uuid_path.clone(),
            name: sh.name.clone(),
            wires: remapped_sub_wires.clone(),
            junctions: sub_doc.junctions,
            labels,
            sheet_symbols,
            limits: sub_doc.limits,
            notes: sub_doc.notes,
            outlines: sub_doc.outlines,
        });
        sheet_wires_by_path.insert(sh.uuid_path.clone(), remapped_sub_wires);

        // 5. Append sub-sheet pins & components with resolved unified NetIds and `(instances ...)` refs!
        let pin_base = doc.pins.len();
        let comp_base = doc.components.len();
        for mut p in sub_doc.pins {
            let new_pid = PinId(u32::try_from(pin_base + p.id.0 as usize).unwrap_or(u32::MAX));
            p.id = new_pid;
            p.component =
                ComponentId(u32::try_from(comp_base + p.component.0 as usize).unwrap_or(u32::MAX));
            p.net = p
                .net
                .and_then(|nid| sub_net_map.get(&(nid.0 as usize)).copied())
                .map(|u| {
                    let unified = NetId(u32::try_from(u).unwrap_or(u32::MAX));
                    doc.nets[u].pins.push(new_pid);
                    unified
                });
            doc.pins.push(p);
        }
        for mut comp in sub_doc.components {
            let cid = ComponentId(u32::try_from(doc.components.len()).unwrap_or(u32::MAX));
            comp.id = cid;
            comp.sheet_path.clone_from(&sh.uuid_path);
            if let Some(key) = renamed.get(&comp.symbol) {
                comp.symbol.clone_from(key);
            }
            comp.shared_instance_count = total;
            // KiCad stores one reference per copy of a sheet, keyed by `/<root uuid><sheet path>`.
            if let Some(inst_ref) = [
                format!("__inst_ref:/{root_uuid}{}", sh.uuid_path),
                format!("__inst_ref:{}", sh.uuid_path),
            ]
            .iter()
            .find_map(|key| comp.properties.get(key))
            .cloned()
            {
                if !inst_ref.is_empty() {
                    comp.part = inst_ref;
                }
            } else if total > 1 && !comp.is_power_symbol() && !comp.is_pwr_flag() {
                // Disambiguate reused sheet components when `(instances ...)` is absent
                comp.part = format!("{}_{}", comp.part, idx);
            }
            comp.pins = comp
                .pins
                .into_iter()
                .map(|pid| PinId(u32::try_from(pin_base + pid.0 as usize).unwrap_or(u32::MAX)))
                .collect();
            comp.reference.clone_from(&comp.part);
            doc.components.push(comp);
        }
    }
    joins.extend(bus::joins(&bus_sheets, &doc.bus_aliases));
    merge_nets(&mut doc, &joins);
    name_symbols(&mut doc);
    settle_reference(&mut doc);
    // Update spatial index with merged components
    doc.spatial_index = SpatialIndex::build(&doc.components, &doc.wires);
    Ok(doc)
}

/// The net behind each label of a sheet.
fn named_nets(labels: &[NetLabel]) -> HashMap<String, usize> {
    let known = labels
        .iter()
        .filter_map(|l| Some((l.name.clone(), l.net?.0 as usize)));
    known.collect()
}

/// Make nets one that are the same, and number what is left without gaps.
fn merge_nets(doc: &mut SchematicDocument, joins: &[(usize, usize)]) {
    let count = doc.nets.len();
    let mut parent: Vec<usize> = (0..count).collect();
    for &(a, b) in joins {
        uf_union(&mut parent, a, b);
    }
    let roots: Vec<usize> = (0..count).map(|i| uf_find(&mut parent, i)).collect();
    if roots.iter().enumerate().all(|(i, r)| i == *r) {
        return;
    }
    // A name that somebody gave stays before one that was made up, and that of an upper sheet before a lower one.
    let mut best: HashMap<usize, usize> = HashMap::new();
    for (i, &root) in roots.iter().enumerate() {
        let of = best.entry(root).or_insert(i);
        if (doc.nets[*of].is_unnamed() && !doc.nets[i].is_unnamed())
            || (!doc.nets[*of].is_ground && doc.nets[i].is_ground)
        {
            *of = i;
        }
    }
    let mut new_of_root: HashMap<usize, usize> = HashMap::new();
    let mut nets: Vec<ElectricalNet> = Vec::new();
    let mut new = vec![0; count];
    for (i, net) in doc.nets.iter().enumerate() {
        let at = *new_of_root.entry(roots[i]).or_insert_with(|| {
            let kept = &doc.nets[best[&roots[i]]];
            nets.push(ElectricalNet {
                id: NetId(u32::try_from(nets.len()).unwrap_or(u32::MAX)),
                wires: Vec::new(),
                pins: Vec::new(),
                ..kept.clone()
            });
            nets.len() - 1
        });
        nets[at].is_ground |= net.is_ground;
        nets[at].is_return |= net.is_return;
        nets[at].wires.extend(&net.wires);
        nets[at].pins.extend(&net.pins);
        new[i] = at;
    }
    doc.nets = nets;
    let renumber = |net: &mut Option<NetId>| {
        if let Some(n) = net {
            *n = NetId(u32::try_from(new[n.0 as usize]).unwrap_or(u32::MAX));
        }
    };
    doc.pins.iter_mut().for_each(|p| renumber(&mut p.net));
    let own = (&mut doc.wires, &mut doc.labels, &mut doc.sheet_symbols);
    let below = doc
        .sub_sheets
        .iter_mut()
        .map(|v| (&mut v.wires, &mut v.labels, &mut v.sheet_symbols));
    for (wires, labels, boxes) in std::iter::once(own).chain(below) {
        for w in wires {
            renumber(&mut w.net);
        }
        for l in labels {
            renumber(&mut l.net);
        }
        let pins = boxes.iter_mut().flat_map(|b| &mut b.pins);
        pins.for_each(|p| renumber(&mut p.net));
    }
}

fn node_uuid(node: &SexP) -> String {
    node.find_child("uuid")
        .and_then(SexP::as_list)
        .and_then(|items| items.get(1))
        .and_then(SexP::as_atom)
        .unwrap_or_default()
        .to_string()
}

/// Sheet boxes drawn directly on this sheet, with paths relative to it.
fn parse_sheet_symbols(root: &SexP) -> Vec<SheetSymbol> {
    let text = |node: &SexP, idx: usize| {
        node.as_list()
            .and_then(|items| items.get(idx))
            .and_then(SexP::as_atom)
            .map(str::to_string)
    };
    root.children_with_head("sheet")
        .map(|sheet| {
            let (x, y, _) = parse_at(sheet.find_child("at"));
            let size = |idx| {
                sheet
                    .find_child("size")
                    .and_then(|s| text(s, idx))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0)
            };
            let property = |names: [&str; 2]| {
                sheet
                    .children_with_head("property")
                    .find(|p| text(p, 1).is_some_and(|k| names.contains(&k.as_str())))
                    .and_then(|p| text(p, 2))
                    .filter(|v| !v.is_empty())
            };
            let uuid = sheet
                .find_child("uuid")
                .and_then(|u| text(u, 1))
                .unwrap_or_else(|| "sheet".to_string());
            SheetSymbol {
                path: format!("/{uuid}"),
                name: property(["Sheetname", "Sheet name"])
                    .or_else(|| property(["Sheetfile", "Sheet file"]))
                    .unwrap_or_else(|| "Sheet".to_string()),
                x,
                y,
                w: size(1),
                h: size(2),
                pins: sheet
                    .children_with_head("pin")
                    .filter_map(|p| {
                        let (px, py, _) = parse_at(p.find_child("at"));
                        text(p, 1).map(|name| SheetPin {
                            name,
                            x: px,
                            y: py,
                            net: None,
                        })
                    })
                    .collect(),
            }
        })
        .collect()
}

fn collect_subsheets(
    sexp: &SexP,
    current_dir: &Path,
    project_root: &Path,
    parent_path: &str,
    stack: &mut HashSet<PathBuf>,
    file_counts: &mut HashMap<PathBuf, usize>,
    out: &mut Vec<CollectedSheet>,
) -> Result<(), SchematicError> {
    let parent_key = if parent_path.is_empty() {
        "/".to_string()
    } else {
        parent_path.to_string()
    };
    for sheet in sexp.children_with_head("sheet") {
        let mut sheet_name = String::new();
        let mut sheet_file = String::new();
        for prop in sheet.children_with_head("property") {
            if let Some(items) = prop.as_list() {
                let k = items.get(1).and_then(SexP::as_atom).unwrap_or("");
                let v = items.get(2).and_then(SexP::as_atom).unwrap_or("");
                if k == "Sheetname" || k == "Sheet name" {
                    sheet_name = v.to_string();
                } else if k == "Sheetfile" || k == "Sheet file" {
                    sheet_file = v.to_string();
                }
            }
        }
        if sheet_file.is_empty() {
            continue;
        }
        let candidate = current_dir.join(&sheet_file);
        let canonical = candidate
            .canonicalize()
            .map_err(|_| SchematicError::PathTraversal(sheet_file.clone()))?;
        if !canonical.starts_with(project_root) {
            return Err(SchematicError::PathTraversal(sheet_file));
        }
        if !stack.insert(canonical.clone()) {
            return Err(SchematicError::SheetCycle(canonical.display().to_string()));
        }
        let uuid = sheet
            .find_child("uuid")
            .and_then(SexP::as_list)
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
            .unwrap_or("sheet");
        let uuid_path = format!("{parent_path}/{uuid}");
        let mut sheet_pins = Vec::new();
        for sp in sheet.children_with_head("pin") {
            if let Some(pname) = sp
                .as_list()
                .and_then(|items| items.get(1))
                .and_then(SexP::as_atom)
            {
                let (px, py, _) = parse_at(sp.find_child("at"));
                sheet_pins.push((pname.to_string(), px, py));
            }
        }
        *file_counts.entry(canonical.clone()).or_insert(0) += 1;
        out.push(CollectedSheet {
            name: if sheet_name.is_empty() {
                sheet_file.clone()
            } else {
                sheet_name
            },
            uuid_path: uuid_path.clone(),
            parent_uuid_path: parent_key.clone(),
            file_path: canonical.clone(),
            sheet_pins,
        });

        let sub_src = fs::read_to_string(&canonical)?;
        let sub_sexp = parse_sexpr(&sub_src)?;
        collect_subsheets(
            &sub_sexp,
            canonical.parent().unwrap_or(project_root),
            project_root,
            &uuid_path,
            stack,
            file_counts,
            out,
        )?;
        stack.remove(&canonical);
    }
    Ok(())
}

/// Transform KiCad library coordinates (Y-up) into schematic coordinates (Y-down).
/// Matches KiCad `.kicad_sch` transform order: convert Y-up → Y-down, rotate first, then mirror!
#[must_use]
pub fn transform_lib_point(
    lx: f64,
    ly: f64,
    sx: f64,
    sy: f64,
    rot_deg: f64,
    mirror_x: bool,
    mirror_y: bool,
) -> (f64, f64) {
    let px = lx;
    let py = -ly; // KiCad lib_symbols use Y-up; schematic uses Y-down
    let rad = -rot_deg.to_radians();
    let mut rx = px * rad.cos() - py * rad.sin();
    let mut ry = px * rad.sin() + py * rad.cos();
    if mirror_x {
        ry = -ry;
    }
    if mirror_y {
        rx = -rx;
    }
    (sx + rx, sy + ry)
}

pub(crate) fn parse_at(at_node: Option<&SexP>) -> (f64, f64, f64) {
    let Some(node) = at_node else {
        return (0.0, 0.0, 0.0);
    };
    (
        node.f64_at(1).unwrap_or(0.0),
        node.f64_at(2).unwrap_or(0.0),
        node.f64_at(3).unwrap_or(0.0),
    )
}

fn parse_symbol_instances(sym_node: &SexP) -> Vec<(String, String, Option<u32>)> {
    let mut out = Vec::new();
    let Some(insts) = sym_node.find_child("instances") else {
        return out;
    };
    for proj in insts.children_with_head("project") {
        for path_node in proj.children_with_head("path") {
            let Some(p_str) = path_node
                .as_list()
                .and_then(|items| items.get(1))
                .and_then(SexP::as_atom)
            else {
                continue;
            };
            let iref = path_node
                .find_child("reference")
                .and_then(SexP::as_list)
                .and_then(|items| items.get(1))
                .and_then(SexP::as_atom)
                .unwrap_or("")
                .to_string();
            let iunit = path_node
                .find_child("unit")
                .and_then(SexP::as_list)
                .and_then(|items| items.get(1))
                .and_then(SexP::as_atom)
                .and_then(|s| s.parse::<u32>().ok());
            out.push((p_str.to_string(), iref, iunit));
        }
    }
    out
}

fn parse_lib_symbol(sym_node: &SexP) -> Option<LibSymbol> {
    let lib_id = sym_node.as_list()?.get(1)?.as_atom()?.to_string();
    let extends = sym_node
        .find_child("extends")
        .and_then(SexP::as_list)
        .and_then(|items| items.get(1))
        .and_then(SexP::as_atom)
        .map(ToString::to_string);
    let mut graphics = Vec::new();
    let mut unit_graphics: HashMap<u32, Vec<SymbolGraphic>> = HashMap::new();
    let mut pins = Vec::new();

    collect_lib_graphics_and_pins(sym_node, 0, &mut graphics, &mut unit_graphics, &mut pins);
    // Older files have `ki_description`, newer ones `Description`.
    let texts: Vec<&str> = sym_node
        .children_with_head("property")
        .filter_map(SexP::as_list)
        .filter(|p| {
            p.get(1)
                .and_then(SexP::as_atom)
                .is_some_and(|k| matches!(k, "Description" | "ki_description" | "ki_keywords"))
        })
        .filter_map(|p| p.get(2)?.as_atom())
        .filter(|t| !t.is_empty())
        .collect();
    Some(LibSymbol {
        lib_id,
        about: texts.join(", "),
        graphics,
        unit_graphics,
        pins,
        extends,
        pin_names_hidden: sym_node.find_child("pin_names").is_some_and(is_hidden),
        pin_numbers_hidden: sym_node.find_child("pin_numbers").is_some_and(is_hidden),
        pin_names_offset: sym_node
            .find_child("pin_names")
            .and_then(|n| n.find_child("offset"))
            .and_then(|o| o.f64_at(1)),
    })
}

fn parse_subsymbol_unit_and_style(name: &str) -> (u32, u32) {
    let mut parts = name.rsplit('_');
    let style = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1);
    let unit = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    (unit, style)
}

fn collect_lib_graphics_and_pins(
    node: &SexP,
    current_unit: u32,
    graphics: &mut Vec<SymbolGraphic>,
    unit_graphics: &mut HashMap<u32, Vec<SymbolGraphic>>,
    pins: &mut Vec<LibPin>,
) {
    for sub in node.children_with_head("symbol") {
        let sub_name = sub
            .as_list()
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
            .unwrap_or("");
        let (unit, style) = parse_subsymbol_unit_and_style(sub_name);
        // Skip De Morgan alternate body styles (`style > 1`) so pins & graphics aren't duplicated
        if style > 1 {
            continue;
        }
        collect_lib_graphics_and_pins(sub, unit, graphics, unit_graphics, pins);
    }
    let mut push_g = |g: SymbolGraphic| {
        if current_unit <= 1 {
            graphics.push(g.clone());
        }
        unit_graphics.entry(current_unit).or_default().push(g);
    };
    for poly in node.children_with_head("polyline") {
        if let Some(pts) = poly.find_child("pts") {
            let points: Vec<(f64, f64)> = pts
                .children_with_head("xy")
                .filter_map(|xy| Some((xy.f64_at(1)?, xy.f64_at(2)?)))
                .collect();
            if points.len() >= 2 {
                push_g(SymbolGraphic::Polyline {
                    points,
                    stroke_width: parse_stroke_width(poly),
                    fill: parse_fill(poly),
                });
            }
        }
    }
    for rect in node.children_with_head("rectangle") {
        if let (Some(s), Some(e)) = (rect.find_child("start"), rect.find_child("end")) {
            push_g(SymbolGraphic::Rectangle {
                x1: s.f64_at(1).unwrap_or(0.0),
                y1: s.f64_at(2).unwrap_or(0.0),
                x2: e.f64_at(1).unwrap_or(0.0),
                y2: e.f64_at(2).unwrap_or(0.0),
                stroke_width: parse_stroke_width(rect),
                fill: parse_fill(rect),
            });
        }
    }
    for circ in node.children_with_head("circle") {
        if let (Some(c), Some(r)) = (circ.find_child("center"), circ.find_child("radius")) {
            push_g(SymbolGraphic::Circle {
                cx: c.f64_at(1).unwrap_or(0.0),
                cy: c.f64_at(2).unwrap_or(0.0),
                radius: r.f64_at(1).unwrap_or(1.0),
                stroke_width: parse_stroke_width(circ),
                fill: parse_fill(circ),
            });
        }
    }
    for arc in node.children_with_head("arc") {
        if let (Some(s), Some(m), Some(e)) = (
            arc.find_child("start"),
            arc.find_child("mid"),
            arc.find_child("end"),
        ) {
            push_g(SymbolGraphic::Arc {
                start: (s.f64_at(1).unwrap_or(0.0), s.f64_at(2).unwrap_or(0.0)),
                mid: (m.f64_at(1).unwrap_or(0.0), m.f64_at(2).unwrap_or(0.0)),
                end: (e.f64_at(1).unwrap_or(0.0), e.f64_at(2).unwrap_or(0.0)),
                stroke_width: parse_stroke_width(arc),
            });
        }
    }
    for words in node.children_with_head("text") {
        if let Some(text) = words.as_list().and_then(|i| i.get(1)?.as_atom()) {
            let (x, y, tenths) = parse_at(words.find_child("at"));
            push_g(SymbolGraphic::Text {
                text: text.to_string(),
                x,
                y,
                // Texts inside symbols are the one place where KiCad writes tenths of a degree.
                angle_deg: tenths / 10.0,
                size: letter_size(words),
            });
        }
    }
    for pin in node.children_with_head("pin") {
        let (px, py, ang) = parse_at(pin.find_child("at"));
        let length = pin
            .find_child("length")
            .and_then(|l| l.f64_at(1))
            .unwrap_or(2.54);
        let name = pin
            .find_child("name")
            .and_then(SexP::as_list)
            .and_then(|i| i.get(1))
            .and_then(SexP::as_atom)
            .unwrap_or("~")
            .to_string();
        let number = pin
            .find_child("number")
            .and_then(SexP::as_list)
            .and_then(|i| i.get(1))
            .and_then(SexP::as_atom)
            .unwrap_or("1")
            .to_string();
        pins.push(LibPin {
            number,
            name,
            x: px,
            y: py,
            angle_deg: ang,
            length,
            unit: current_unit,
            kind: pin
                .as_list()
                .and_then(|items| items.get(1))
                .and_then(SexP::as_atom)
                .map_or(PinKind::Unspecified, PinKind::from_kicad),
            shape: pin
                .as_list()
                .and_then(|items| items.get(2))
                .and_then(SexP::as_atom)
                .map_or_else(PinShape::default, PinShape::from_kicad),
            hidden: is_hidden(pin),
        });
    }
}

pub(crate) fn parse_stroke_width(node: &SexP) -> f64 {
    node.find_child("stroke")
        .and_then(|s| s.find_child("width"))
        .and_then(|w| w.f64_at(1))
        .unwrap_or(0.254)
}

pub(crate) fn parse_fill(node: &SexP) -> bool {
    node.find_child("fill")
        .and_then(|f| f.find_child("type"))
        .and_then(SexP::as_list)
        .and_then(|i| i.get(1))
        .and_then(SexP::as_atom)
        .is_some_and(|t| t != "none")
}

#[allow(clippy::cast_possible_truncation)]
fn quantize_pt(x: f64, y: f64) -> (i64, i64) {
    // KiCad writes four decimals. A little more than its own step, so that no place is on the edge between two.
    let of = |v: f64| v.mul_add(1000.0, 0.05).round() as i64;
    (of(x), of(y))
}

fn uf_find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn uf_union(parent: &mut [usize], a: usize, b: usize) {
    let ra = uf_find(parent, a);
    let rb = uf_find(parent, b);
    if ra != rb {
        parent[rb] = ra;
    }
}

fn build_electrical_nets(
    components: &mut [SchematicComponent],
    pins: &mut [PlacedPin],
    wires: &mut [SchematicWire],
    junctions: &[(f64, f64)],
    labels: &mut [NetLabel],
) -> Vec<ElectricalNet> {
    // Nodes: 0..wires.len() = wires, wires.len()..+pins.len() = pins
    let w_n = wires.len();
    let p_n = pins.len();
    let total = w_n + p_n;
    if total == 0 {
        return Vec::new();
    }
    let mut parent: Vec<usize> = (0..total).collect();
    let mut pt_owner: HashMap<(i64, i64), usize> = HashMap::new();

    for (wi, w) in wires.iter().enumerate() {
        for q in [quantize_pt(w.x1, w.y1), quantize_pt(w.x2, w.y2)] {
            if let Some(&prev) = pt_owner.get(&q) {
                uf_union(&mut parent, prev, wi);
            } else {
                pt_owner.insert(q, wi);
            }
        }
    }
    // A junction joins every wire that passes through it, and a pin there. Without one KiCad joins ends only.
    for &(jx, jy) in junctions {
        for (wi, w) in wires.iter().enumerate() {
            if point_to_segment_dist(jx, jy, w.x1, w.y1, w.x2, w.y2) < 0.05 {
                match pt_owner.get(&quantize_pt(jx, jy)) {
                    Some(&prev) => uf_union(&mut parent, prev, wi),
                    None => {
                        pt_owner.insert(quantize_pt(jx, jy), wi);
                    }
                }
            }
        }
    }
    for (pi, p) in pins.iter().enumerate() {
        let p_node = w_n + pi;
        let q = quantize_pt(p.x, p.y);
        if let Some(&prev) = pt_owner.get(&q) {
            uf_union(&mut parent, prev, p_node);
        } else {
            pt_owner.insert(q, p_node);
        }
    }
    // Connect matching label names & power symbol names (e.g., all `GND` symbols share one net)
    let mut name_owner: HashMap<String, usize> = HashMap::new();
    for l in labels.iter() {
        let q = quantize_pt(l.x, l.y);
        let target = pt_owner.get(&q).copied().or_else(|| {
            wires
                .iter()
                .position(|w| point_to_segment_dist(l.x, l.y, w.x1, w.y1, w.x2, w.y2) < 0.05)
        });
        if let Some(node) = target {
            let key = net_key(&l.name);
            if let Some(&prev) = name_owner.get(&key) {
                uf_union(&mut parent, prev, node);
            } else {
                name_owner.insert(key, node);
            }
        }
    }
    for comp in components.iter() {
        if comp.is_power_symbol() && !comp.value.is_empty() {
            let key = net_key(&comp.value);
            for &pid in &comp.pins {
                let p_node = w_n + pid.0 as usize;
                if let Some(&prev) = name_owner.get(&key) {
                    uf_union(&mut parent, prev, p_node);
                } else {
                    name_owner.insert(key.clone(), p_node);
                }
            }
        }
    }

    // Group roots into ElectricalNet arenas
    let mut root_to_net: HashMap<usize, usize> = HashMap::new();
    let mut nets: Vec<ElectricalNet> = Vec::new();

    for (wi, wire) in wires.iter_mut().enumerate() {
        let r = uf_find(&mut parent, wi);
        let nid = *root_to_net.entry(r).or_insert_with(|| {
            let idx = nets.len();
            nets.push(ElectricalNet {
                id: NetId(u32::try_from(idx).unwrap_or(u32::MAX)),
                name: format!("Net_{}", idx + 1),
                is_ground: false,
                is_return: false,
                wires: Vec::new(),
                pins: Vec::new(),
            });
            idx
        });
        nets[nid].wires.push(wire.id);
        wire.net = Some(nets[nid].id);
    }
    for (pi, pin) in pins.iter_mut().enumerate() {
        let r = uf_find(&mut parent, w_n + pi);
        let nid = *root_to_net.entry(r).or_insert_with(|| {
            let idx = nets.len();
            nets.push(ElectricalNet {
                id: NetId(u32::try_from(idx).unwrap_or(u32::MAX)),
                name: format!("Net_{}", idx + 1),
                is_ground: false,
                is_return: false,
                wires: Vec::new(),
                pins: Vec::new(),
            });
            idx
        });
        nets[nid].pins.push(pin.id);
        pin.net = Some(nets[nid].id);
    }

    // Assign human-readable net names from labels & power symbols (OR-ing `is_ground`, never clearing it!)
    for l in labels.iter_mut() {
        let q = quantize_pt(l.x, l.y);
        let target = pt_owner.get(&q).copied().or_else(|| {
            wires
                .iter()
                .position(|w| point_to_segment_dist(l.x, l.y, w.x1, w.y1, w.x2, w.y2) < 0.05)
        });
        if let Some(node) = target {
            let r = uf_find(&mut parent, node);
            if let Some(&nid) = root_to_net.get(&r) {
                let lbl_gnd = is_ground_name(&l.name);
                if !nets[nid].is_ground || lbl_gnd {
                    nets[nid].name.clone_from(&l.name);
                }
                nets[nid].is_ground |= lbl_gnd;
                l.net = Some(nets[nid].id);
            }
        }
    }
    for comp in components.iter() {
        if comp.is_power_symbol() && !comp.value.is_empty() {
            let pwr_gnd = is_ground_name(&comp.value);
            for &pid in &comp.pins {
                let r = uf_find(&mut parent, w_n + pid.0 as usize);
                if let Some(&nid) = root_to_net.get(&r) {
                    if !nets[nid].is_ground || pwr_gnd {
                        nets[nid].name.clone_from(&comp.value);
                    }
                    nets[nid].is_ground |= pwr_gnd;
                }
            }
        }
    }

    nets
}

/// Only explicit SPICE reference-zero ground names map automatically to node `0`.
/// Separate analog/digital/chassis grounds (`AGND`, `DGND`, `PGND`, `EARTH`) and negative supply
/// rails (`VSS`) MUST stay distinct nets so shunts, star-grounds, and split rails are never shorted!
#[must_use]
pub fn is_ground_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_uppercase().as_str(),
        "0" | "GND" | "GNDREF"
    )
}

/// What names have in common that name one net. As in KiCad, `SDA` and `sda` are two.
fn net_key(name: &str) -> String {
    if is_ground_name(name) {
        "0".to_string()
    } else {
        name.trim().to_string()
    }
}
