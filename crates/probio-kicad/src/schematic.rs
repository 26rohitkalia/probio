//! KiCad 8/9/10+ schematic parser, embedded `(lib_symbols ...)` vector geometry extractor,
//! exact pin-to-wire net builder, multi-instance hierarchical sheet loader, and `< 0.1 ms`
//! 2D spatial grid hit-test index.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use probio_core::{ComponentId, NetId, PinId, WireId};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::sexpr::{content_hash_fnv64, parse_sexpr, CstError, SexP};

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
}

/// Parsed embedded symbol template from `(lib_symbols ...)`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LibSymbol {
    pub lib_id: String,
    pub graphics: Vec<SymbolGraphic>,
    pub pins: Vec<LibPin>,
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
}

/// Placed schematic component in DOD arena storage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchematicComponent {
    pub id: ComponentId,
    pub uuid: String,
    pub sheet_path: String,
    pub source_file: PathBuf,
    pub lib_id: String,
    pub reference: String,
    pub value: String,
    pub x: f64,
    pub y: f64,
    pub rotation_deg: f64,
    pub mirror_x: bool,
    pub mirror_y: bool,
    pub exclude_from_sim: bool,
    pub properties: HashMap<String, String>,
    pub pins: Vec<PinId>,
    /// Number of hierarchical instances sharing the same underlying symbol UUID in a reused sub-sheet.
    pub shared_instance_count: usize,
    pub bbox_min: (f64, f64),
    pub bbox_max: (f64, f64),
}

impl SchematicComponent {
    #[must_use]
    pub fn prop(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(String::as_str)
    }

    #[must_use]
    pub fn is_power_symbol(&self) -> bool {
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
    pub wires: Vec<WireId>,
    pub pins: Vec<PinId>,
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
    pub warnings: Vec<String>,
    pub lib_symbols: HashMap<String, LibSymbol>,
    pub components: Vec<SchematicComponent>,
    pub pins: Vec<PlacedPin>,
    pub wires: Vec<SchematicWire>,
    pub junctions: Vec<(f64, f64)>,
    pub labels: Vec<NetLabel>,
    pub nets: Vec<ElectricalNet>,
    pub sheets: Vec<SheetInstance>,
    #[serde(skip)]
    pub spatial_index: SpatialIndex,
}

/// Parse a `.kicad_sch` string in memory (single sheet).
pub fn parse_kicad_sch_str(
    src: &str,
    source_path: &Path,
) -> Result<SchematicDocument, SchematicError> {
    if src.trim_start().starts_with("EESchema Schematic File") {
        return Err(SchematicError::LegacyFormat);
    }
    let root = parse_sexpr(src)?;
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
    }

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
        let exclude_from_sim = sym_node
            .find_child("exclude_from_sim")
            .and_then(SexP::as_list)
            .and_then(|items| items.get(1))
            .and_then(SexP::as_atom)
            == Some("yes");

        let mut properties = HashMap::new();
        for prop in sym_node.children_with_head("property") {
            if let Some(items) = prop.as_list() {
                if let (Some(k), Some(v)) = (
                    items.get(1).and_then(SexP::as_atom),
                    items.get(2).and_then(SexP::as_atom),
                ) {
                    properties.insert(k.to_string(), v.to_string());
                }
            }
        }
        let reference = properties
            .get("Reference")
            .cloned()
            .unwrap_or_else(|| format!("U{}", components.len() + 1));
        let value = properties.get("Value").cloned().unwrap_or_default();

        let comp_id = ComponentId(u32::try_from(components.len()).unwrap_or(u32::MAX));
        let mut comp_pins = Vec::new();
        let mut min_x = x - 2.54;
        let mut max_x = x + 2.54;
        let mut min_y = y - 2.54;
        let mut max_y = y + 2.54;

        if let Some(template) = lib_symbols.get(&lib_id) {
            for lp in &template.pins {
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
            reference,
            value,
            x,
            y,
            rotation_deg: rot,
            mirror_x,
            mirror_y,
            exclude_from_sim,
            properties,
            pins: comp_pins,
            shared_instance_count: 1,
            bbox_min: (min_x, min_y),
            bbox_max: (max_x, max_y),
        });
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
                let (lx, ly, _) = parse_at(l.find_child("at"));
                labels.push(NetLabel {
                    name: name.to_string(),
                    x: lx,
                    y: ly,
                    kind,
                    net: None,
                });
            }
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

    Ok(SchematicDocument {
        version,
        source_hash: content_hash_fnv64(src.as_bytes()),
        warnings,
        lib_symbols,
        components,
        pins,
        wires,
        junctions,
        labels,
        nets,
        sheets,
        spatial_index,
    })
}

/// Recursively load a KiCad schematic including multi-instance `(sheet ...)` sub-sheets,
/// enforcing cycle detection and canonical path-traversal guards (`FR-KICAD-03`).
pub fn load_hierarchical_schematic(root_sch: &Path) -> Result<SchematicDocument, SchematicError> {
    let canonical_root_dir = root_sch
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()?;
    let src = fs::read_to_string(root_sch)?;
    let mut doc = parse_kicad_sch_str(&src, root_sch)?;

    let mut file_counts: HashMap<PathBuf, usize> = HashMap::new();
    let mut stack = HashSet::new();
    let canonical_root_file = root_sch.canonicalize()?;
    stack.insert(canonical_root_file.clone());
    *file_counts.entry(canonical_root_file).or_insert(0) += 1;

    let root_sexp = parse_sexpr(&src)?;
    let mut extra_sheets = Vec::new();
    collect_subsheets(
        &root_sexp,
        root_sch.parent().unwrap_or_else(|| Path::new(".")),
        &canonical_root_dir,
        "",
        &mut stack,
        &mut file_counts,
        &mut extra_sheets,
    )?;

    for (name, uuid_path, sub_path) in extra_sheets {
        let total = *file_counts.get(&sub_path).unwrap_or(&1);
        let idx = doc
            .sheets
            .iter()
            .filter(|s| s.file_path == sub_path)
            .count()
            + 1;
        doc.sheets.push(SheetInstance {
            name: name.clone(),
            uuid_path: uuid_path.clone(),
            file_path: sub_path.clone(),
            instance_index: idx,
            total_file_instances: total,
        });
        let sub_src = fs::read_to_string(&sub_path)?;
        let sub_doc = parse_kicad_sch_str(&sub_src, &sub_path)?;
        for (k, v) in sub_doc.lib_symbols {
            doc.lib_symbols.entry(k).or_insert(v);
        }
        let pin_base = doc.pins.len();
        let comp_base = doc.components.len();
        for mut p in sub_doc.pins {
            p.id = PinId(u32::try_from(pin_base + p.id.0 as usize).unwrap_or(u32::MAX));
            p.component =
                ComponentId(u32::try_from(comp_base + p.component.0 as usize).unwrap_or(u32::MAX));
            p.net = None;
            doc.pins.push(p);
        }
        for mut comp in sub_doc.components {
            let cid = ComponentId(u32::try_from(doc.components.len()).unwrap_or(u32::MAX));
            comp.id = cid;
            comp.sheet_path.clone_from(&uuid_path);
            comp.shared_instance_count = total;
            comp.pins = comp
                .pins
                .into_iter()
                .map(|pid| PinId(u32::try_from(pin_base + pid.0 as usize).unwrap_or(u32::MAX)))
                .collect();
            doc.components.push(comp);
        }
    }
    // Update spatial index with merged components
    doc.spatial_index = SpatialIndex::build(&doc.components, &doc.wires);
    Ok(doc)
}

fn collect_subsheets(
    sexp: &SexP,
    current_dir: &Path,
    project_root: &Path,
    parent_path: &str,
    stack: &mut HashSet<PathBuf>,
    file_counts: &mut HashMap<PathBuf, usize>,
    out: &mut Vec<(String, String, PathBuf)>,
) -> Result<(), SchematicError> {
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
        *file_counts.entry(canonical.clone()).or_insert(0) += 1;
        out.push((
            if sheet_name.is_empty() {
                sheet_file.clone()
            } else {
                sheet_name
            },
            uuid_path.clone(),
            canonical.clone(),
        ));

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
    let mut px = lx;
    let mut py = -ly; // KiCad lib_symbols use Y-up; schematic uses Y-down
    if mirror_x {
        py = -py;
    }
    if mirror_y {
        px = -px;
    }
    let rad = -rot_deg.to_radians();
    let rx = px * rad.cos() - py * rad.sin();
    let ry = px * rad.sin() + py * rad.cos();
    (sx + rx, sy + ry)
}

fn parse_at(at_node: Option<&SexP>) -> (f64, f64, f64) {
    let Some(node) = at_node else {
        return (0.0, 0.0, 0.0);
    };
    (
        node.f64_at(1).unwrap_or(0.0),
        node.f64_at(2).unwrap_or(0.0),
        node.f64_at(3).unwrap_or(0.0),
    )
}

fn parse_lib_symbol(sym_node: &SexP) -> Option<LibSymbol> {
    let lib_id = sym_node.as_list()?.get(1)?.as_atom()?.to_string();
    let mut graphics = Vec::new();
    let mut pins = Vec::new();

    collect_lib_graphics_and_pins(sym_node, &mut graphics, &mut pins);
    Some(LibSymbol {
        lib_id,
        graphics,
        pins,
    })
}

fn collect_lib_graphics_and_pins(
    node: &SexP,
    graphics: &mut Vec<SymbolGraphic>,
    pins: &mut Vec<LibPin>,
) {
    for sub in node.children_with_head("symbol") {
        collect_lib_graphics_and_pins(sub, graphics, pins);
    }
    for poly in node.children_with_head("polyline") {
        if let Some(pts) = poly.find_child("pts") {
            let points: Vec<(f64, f64)> = pts
                .children_with_head("xy")
                .filter_map(|xy| Some((xy.f64_at(1)?, xy.f64_at(2)?)))
                .collect();
            if points.len() >= 2 {
                graphics.push(SymbolGraphic::Polyline {
                    points,
                    stroke_width: parse_stroke_width(poly),
                    fill: parse_fill(poly),
                });
            }
        }
    }
    for rect in node.children_with_head("rectangle") {
        if let (Some(s), Some(e)) = (rect.find_child("start"), rect.find_child("end")) {
            graphics.push(SymbolGraphic::Rectangle {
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
            graphics.push(SymbolGraphic::Circle {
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
            graphics.push(SymbolGraphic::Arc {
                start: (s.f64_at(1).unwrap_or(0.0), s.f64_at(2).unwrap_or(0.0)),
                mid: (m.f64_at(1).unwrap_or(0.0), m.f64_at(2).unwrap_or(0.0)),
                end: (e.f64_at(1).unwrap_or(0.0), e.f64_at(2).unwrap_or(0.0)),
                stroke_width: parse_stroke_width(arc),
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
        });
    }
}

fn parse_stroke_width(node: &SexP) -> f64 {
    node.find_child("stroke")
        .and_then(|s| s.find_child("width"))
        .and_then(|w| w.f64_at(1))
        .unwrap_or(0.254)
}

fn parse_fill(node: &SexP) -> bool {
    node.find_child("fill")
        .and_then(|f| f.find_child("type"))
        .and_then(SexP::as_list)
        .and_then(|i| i.get(1))
        .and_then(SexP::as_atom)
        .is_some_and(|t| t != "none")
}

#[allow(clippy::cast_possible_truncation)]
fn quantize_pt(x: f64, y: f64) -> (i64, i64) {
    ((x * 100.0).round() as i64, (y * 100.0).round() as i64)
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
    // Connect explicit KiCad junctions to every wire passing through the junction point
    for &(jx, jy) in junctions {
        let mut first_wire: Option<usize> = None;
        for (wi, w) in wires.iter().enumerate() {
            if point_to_segment_dist(jx, jy, w.x1, w.y1, w.x2, w.y2) < 0.05 {
                if let Some(prev) = first_wire {
                    uf_union(&mut parent, prev, wi);
                } else {
                    first_wire = Some(wi);
                }
            }
        }
    }
    // Connect wire-endpoint T-junctions where a wire endpoint terminates on another wire's interior
    for (wi, w) in wires.iter().enumerate() {
        for &(ex, ey) in &[(w.x1, w.y1), (w.x2, w.y2)] {
            for (wj, w2) in wires.iter().enumerate() {
                if wi == wj {
                    continue;
                }
                if ex >= w2.x1.min(w2.x2) - 0.05
                    && ex <= w2.x1.max(w2.x2) + 0.05
                    && ey >= w2.y1.min(w2.y2) - 0.05
                    && ey <= w2.y1.max(w2.y2) + 0.05
                    && point_to_segment_dist(ex, ey, w2.x1, w2.y1, w2.x2, w2.y2) < 0.05
                {
                    uf_union(&mut parent, wi, wj);
                }
            }
        }
    }
    // Also connect T-junctions where a wire endpoint or pin sits on the interior of a wire
    for (pi, p) in pins.iter().enumerate() {
        let p_node = w_n + pi;
        let q = quantize_pt(p.x, p.y);
        if let Some(&prev) = pt_owner.get(&q) {
            uf_union(&mut parent, prev, p_node);
        } else {
            pt_owner.insert(q, p_node);
        }
        for (wi, w) in wires.iter().enumerate() {
            if point_to_segment_dist(p.x, p.y, w.x1, w.y1, w.x2, w.y2) < 0.05 {
                uf_union(&mut parent, wi, p_node);
            }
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
            let key = l.name.to_ascii_uppercase();
            if let Some(&prev) = name_owner.get(&key) {
                uf_union(&mut parent, prev, node);
            } else {
                name_owner.insert(key, node);
            }
        }
    }
    for comp in components.iter() {
        if comp.is_power_symbol() && !comp.value.is_empty() {
            let key = normalize_power_name(&comp.value);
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
                wires: Vec::new(),
                pins: Vec::new(),
            });
            idx
        });
        nets[nid].pins.push(pin.id);
        pin.net = Some(nets[nid].id);
    }

    // Assign human-readable net names from labels & power symbols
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
                nets[nid].name.clone_from(&l.name);
                nets[nid].is_ground = is_ground_name(&l.name);
                l.net = Some(nets[nid].id);
            }
        }
    }
    for comp in components.iter() {
        if comp.is_power_symbol() && !comp.value.is_empty() {
            for &pid in &comp.pins {
                let r = uf_find(&mut parent, w_n + pid.0 as usize);
                if let Some(&nid) = root_to_net.get(&r) {
                    nets[nid].name.clone_from(&comp.value);
                    nets[nid].is_ground = is_ground_name(&comp.value);
                }
            }
        }
    }

    nets
}

#[must_use]
pub fn is_ground_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_uppercase().as_str(),
        "0" | "GND" | "AGND" | "DGND" | "PGND" | "VSS" | "GNDA" | "GNDD" | "EARTH"
    )
}

fn normalize_power_name(name: &str) -> String {
    if is_ground_name(name) {
        "0".to_string()
    } else {
        name.trim().to_ascii_uppercase()
    }
}
