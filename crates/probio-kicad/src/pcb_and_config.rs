//! `.kicad_pcb` copper trace parasitic extractor (`FR-KICAD-06`) and Git-portable `probio.toml`
//! (`schema_version = 1`, unknown-field preservation) + sibling `probio-notes.md` persistence.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::sexpr::{parse_sexpr, CstError, SexP};

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML parse error: {0}")]
    TomlRead(#[from] toml::de::Error),
    #[error("TOML serialize error: {0}")]
    TomlWrite(#[from] toml::ser::Error),
    #[error("PCB parse error: {0}")]
    Pcb(#[from] CstError),
}

/// Extracted post-layout copper parasitics for one KiCad PCB net (`FR-KICAD-06`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetPcbParasitics {
    pub net_name: String,
    pub total_length_mm: f64,
    pub via_count: usize,
    pub resistance_ohm: f64,
    pub inductance_nh: f64,
    pub approx_z0_ohm: f64,
}

/// Extract copper trace resistance, inductance, via count, and approximate microstrip `Z0`
/// from a `.kicad_pcb` S-expression document (assuming 1 oz / `35 µm` copper default).
pub fn extract_pcb_parasitics(pcb_src: &str) -> Result<Vec<NetPcbParasitics>, ConfigError> {
    let root = parse_sexpr(pcb_src)?;
    let mut net_names: HashMap<i64, String> = HashMap::new();
    for net in root.children_with_head("net") {
        if let Some(items) = net.as_list() {
            if let (Some(id_s), Some(name)) = (
                items.get(1).and_then(SexP::as_atom),
                items.get(2).and_then(SexP::as_atom),
            ) {
                if let Ok(id) = id_s.parse::<i64>() {
                    net_names.insert(id, name.to_string());
                }
            }
        }
    }

    let mut acc: HashMap<i64, (f64, f64, f64, usize)> = HashMap::new(); // (len_mm, res_ohm, width_sum, vias)
    let rho_cu = 1.72e-8_f64; // Ohm*m at 25C
    let thickness_m = 35e-6_f64; // 1 oz copper

    for seg in root.children_with_head("segment") {
        let Some(s) = seg.find_child("start") else {
            continue;
        };
        let Some(e) = seg.find_child("end") else {
            continue;
        };
        let (x1, y1) = (s.f64_at(1).unwrap_or(0.0), s.f64_at(2).unwrap_or(0.0));
        let (x2, y2) = (e.f64_at(1).unwrap_or(0.0), e.f64_at(2).unwrap_or(0.0));
        let len_mm = (x2 - x1).hypot(y2 - y1);
        let width_mm = seg
            .find_child("width")
            .and_then(|w| w.f64_at(1))
            .unwrap_or(0.25)
            .max(0.05);
        let net_id = seg
            .find_child("net")
            .and_then(SexP::as_list)
            .and_then(|i| i.get(1))
            .and_then(SexP::as_atom)
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        if net_id == 0 {
            continue;
        }
        let r_seg = rho_cu * (len_mm * 1e-3) / ((width_mm * 1e-3) * thickness_m);
        let entry = acc.entry(net_id).or_insert((0.0, 0.0, 0.0, 0));
        entry.0 += len_mm;
        entry.1 += r_seg;
        entry.2 += width_mm * len_mm;
    }

    for via in root.children_with_head("via") {
        let net_id = via
            .find_child("net")
            .and_then(SexP::as_list)
            .and_then(|i| i.get(1))
            .and_then(SexP::as_atom)
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        if net_id != 0 {
            let entry = acc.entry(net_id).or_insert((0.0, 0.0, 0.0, 0));
            entry.3 += 1;
        }
    }

    let mut out = Vec::new();
    for (net_id, (len_mm, res_ohm, w_weighted, via_count)) in acc {
        let avg_w = if len_mm > 1e-6 {
            w_weighted / len_mm
        } else {
            0.25
        };
        // Approximate microstrip inductance (~0.75 nH/mm) + 0.5 nH per via
        let inductance_nh = len_mm * 0.75 + u32::try_from(via_count).map_or(0.0, f64::from) * 0.5;
        // Rough FR-4 4-layer microstrip Z0 approximation (h = 0.2mm, er = 4.3)
        let h_mm = 0.2;
        let z0 = (87.0 / (4.3_f64 + 1.41).sqrt()) * ((5.98 * h_mm) / (0.8 * avg_w + 0.035)).ln();
        out.push(NetPcbParasitics {
            net_name: net_names
                .get(&net_id)
                .cloned()
                .unwrap_or_else(|| format!("Net_{net_id}")),
            total_length_mm: len_mm,
            via_count,
            resistance_ohm: res_ohm,
            inductance_nh,
            approx_z0_ohm: z0.clamp(15.0, 150.0),
        });
    }
    out.sort_by(|a, b| a.net_name.cmp(&b.net_name));
    Ok(out)
}

/// Declarative numeric spec assertion persisted in `probio.toml` for `probio verify`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpecAssertion {
    pub name: String,
    pub expression: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub unit: Option<String>,
}

/// Named Scope View Preset persisted in `probio.toml` (`SRS §3.10`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScopeViewPreset {
    pub name: String,
    pub traces: Vec<String>,
    pub x_min: Option<f64>,
    pub x_max: Option<f64>,
    pub log_x: bool,
}

/// Git-portable Probio project configuration stored in `probio.toml` beside `.kicad_pro`.
/// Preserves unknown fields across future Probio versions via `#[serde(flatten)]` (`ADR-0004`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbioConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_notes_file")]
    pub notes_file: String,
    #[serde(default)]
    pub probes: Vec<String>,
    #[serde(default)]
    pub specs: Vec<SpecAssertion>,
    #[serde(default)]
    pub view_presets: Vec<ScopeViewPreset>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

const fn default_schema_version() -> u32 {
    1
}

fn default_notes_file() -> String {
    "probio-notes.md".to_string()
}

impl Default for ProbioConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            notes_file: default_notes_file(),
            probes: Vec::new(),
            specs: Vec::new(),
            view_presets: Vec::new(),
            extra: toml::Table::new(),
        }
    }
}

impl ProbioConfig {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path)?;
        Ok(toml::from_str(&text)?)
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string_pretty(self)?;
        fs::write(path, text)?;
        Ok(())
    }
}
