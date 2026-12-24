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
    #[error("TOML syntax error: {0}")]
    Edit(#[from] toml_edit::TomlError),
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
    /// Analysis this limit is about: `tran`, `ac` or `op`. Unset means whichever one is run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<String>,
}

/// What a chip draws from one of its supplies, for chips that are not simulated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChipLoad {
    pub part: String,
    pub net: String,
    pub amps: f64,
}

/// Something the board does for a while, and what its chips draw meanwhile. A chip that is not
/// listed draws what `[[loads]]` says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PowerMode {
    pub name: String,
    /// How long it lasts in each round.
    pub seconds: f64,
    #[serde(default)]
    pub loads: Vec<ChipLoad>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Battery {
    pub amp_hours: f64,
    /// Drawn all the time by parts the simulation knows nothing about, such as a regulator itself.
    #[serde(default)]
    pub always_amps: f64,
    /// The supply it feeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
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
    pub loads: Vec<ChipLoad>,
    #[serde(default)]
    pub modes: Vec<PowerMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<Battery>,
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
            loads: Vec::new(),
            modes: Vec::new(),
            battery: None,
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

    /// Replace only the `[[specs]]` in a config file. Every other setting, and the comments on
    /// specs that are still there, stay as the user wrote them. Creates the file if needed.
    pub fn save_specs(path: &Path, specs: &[SpecAssertion]) -> Result<(), ConfigError> {
        let mut file = open_for_edit(path)?;
        let mut old: Vec<toml_edit::Table> = file
            .get("specs")
            .and_then(toml_edit::Item::as_array_of_tables)
            .map(|a| a.iter().cloned().collect())
            .unwrap_or_default();
        let mut tables = toml_edit::ArrayOfTables::new();
        for spec in specs {
            let is = |t: &toml_edit::Table, key: &str, text: &str| {
                t.get(key).and_then(toml_edit::Item::as_str) == Some(text)
            };
            let mut t = old
                .iter()
                .position(|t| is(t, "name", &spec.name) && is(t, "expression", &spec.expression))
                .or_else(|| old.iter().position(|t| is(t, "name", &spec.name)))
                .map(|i| old.remove(i))
                .unwrap_or_default();
            set_text(&mut t, "name", Some(&spec.name));
            set_text(&mut t, "expression", Some(&spec.expression));
            set_number(&mut t, "min", spec.min);
            set_number(&mut t, "max", spec.max);
            set_text(&mut t, "unit", spec.unit.as_deref());
            set_text(&mut t, "analysis", spec.analysis.as_deref());
            tables.push(t);
        }
        if tables.is_empty() {
            file.remove("specs");
        } else {
            file["specs"] = toml_edit::Item::ArrayOfTables(tables);
        }
        fs::write(path, file.to_string())?;
        Ok(())
    }

    /// Replace only the `[[loads]]` in a config file, as [`Self::save_specs`] does the specs.
    pub fn save_loads(path: &Path, loads: &[ChipLoad]) -> Result<(), ConfigError> {
        let mut file = open_for_edit(path)?;
        let old: Vec<toml_edit::Table> = file
            .get("loads")
            .and_then(toml_edit::Item::as_array_of_tables)
            .map(|a| a.iter().cloned().collect())
            .unwrap_or_default();
        let mut tables = toml_edit::ArrayOfTables::new();
        for load in loads {
            let is = |t: &toml_edit::Table, key: &str, text: &str| {
                t.get(key).and_then(toml_edit::Item::as_str) == Some(text)
            };
            let mut t = old
                .iter()
                .find(|t| is(t, "part", &load.part) && is(t, "net", &load.net))
                .cloned()
                .unwrap_or_default();
            set_text(&mut t, "part", Some(&load.part));
            set_text(&mut t, "net", Some(&load.net));
            set_number(&mut t, "amps", Some(load.amps));
            tables.push(t);
        }
        if tables.is_empty() {
            file.remove("loads");
        } else {
            file["loads"] = toml_edit::Item::ArrayOfTables(tables);
        }
        fs::write(path, file.to_string())?;
        Ok(())
    }

    /// Replace only the `[battery]` and the `[[modes]]` in a config file.
    pub fn save_battery(
        path: &Path,
        battery: &Battery,
        modes: &[PowerMode],
    ) -> Result<(), ConfigError> {
        let mut file = open_for_edit(path)?;
        let old: Vec<toml_edit::Table> = file
            .get("modes")
            .and_then(toml_edit::Item::as_array_of_tables)
            .map(|a| a.iter().cloned().collect())
            .unwrap_or_default();
        let mut tables = toml_edit::ArrayOfTables::new();
        for mode in modes {
            let mut t = old
                .iter()
                .find(|t| t.get("name").and_then(toml_edit::Item::as_str) == Some(&mode.name))
                .cloned()
                .unwrap_or_default();
            set_text(&mut t, "name", Some(&mode.name));
            set_number(&mut t, "seconds", Some(mode.seconds));
            let loads: toml_edit::Array = mode
                .loads
                .iter()
                .map(|l| {
                    let mut row = toml_edit::InlineTable::new();
                    row.insert("part", l.part.as_str().into());
                    row.insert("net", l.net.as_str().into());
                    row.insert("amps", l.amps.into());
                    toml_edit::Value::InlineTable(row)
                })
                .collect();
            t["loads"] = toml_edit::value(loads);
            tables.push(t);
        }
        file["modes"] = toml_edit::Item::ArrayOfTables(tables);
        if !file.get("battery").is_some_and(toml_edit::Item::is_table) {
            file["battery"] = toml_edit::table();
        }
        if let Some(t) = file["battery"].as_table_mut() {
            set_number(t, "amp_hours", Some(battery.amp_hours));
            set_number(
                t,
                "always_amps",
                Some(battery.always_amps).filter(|a| *a > 0.0),
            );
            set_text(t, "net", battery.net.as_deref());
        }
        fs::write(path, file.to_string())?;
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string_pretty(self)?;
        fs::write(path, text)?;
        Ok(())
    }
}

/// The file as written, or a new one.
fn open_for_edit(path: &Path) -> Result<toml_edit::DocumentMut, ConfigError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.parse()?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok("schema_version = 1\n".parse()?),
        Err(e) => Err(e.into()),
    }
}

/// Set a key only if its value differs, so an untouched line keeps its formatting.
fn set_text(t: &mut toml_edit::Table, key: &str, text: Option<&str>) {
    match text {
        None => drop(t.remove(key)),
        Some(v) if t.get(key).and_then(toml_edit::Item::as_str) == Some(v) => {}
        Some(v) => t[key] = toml_edit::value(v),
    }
}

fn set_number(t: &mut toml_edit::Table, key: &str, number: Option<f64>) {
    #[allow(clippy::cast_precision_loss)]
    let current = t
        .get(key)
        .and_then(|i| i.as_float().or_else(|| i.as_integer().map(|n| n as f64)));
    match number {
        None => drop(t.remove(key)),
        Some(v) if current == Some(v) => {}
        Some(v) => t[key] = toml_edit::value(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, max: f64) -> SpecAssertion {
        SpecAssertion {
            name: name.to_string(),
            expression: "Vpp(out)".to_string(),
            min: None,
            max: Some(max),
            unit: None,
            analysis: Some("tran".to_string()),
        }
    }

    #[test]
    fn loads_are_kept_next_to_the_limits() {
        let path = std::env::temp_dir().join(format!("probio_loads_{}.toml", std::process::id()));
        fs::write(
            &path,
            "schema_version = 1\n# mine\n[[specs]]\nname = \"a\"\nexpression = \"V(a)\"\n",
        )
        .unwrap();
        let load = |amps| ChipLoad {
            part: "U3".to_string(),
            net: "+3V3".to_string(),
            amps,
        };
        ProbioConfig::save_loads(&path, &[load(0.12)]).unwrap();
        ProbioConfig::save_specs(&path, &[spec("a", 1.0)]).unwrap();
        assert_eq!(ProbioConfig::load(&path).unwrap().loads, [load(0.12)]);
        ProbioConfig::save_loads(&path, &[]).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# mine") && !text.contains("loads"), "{text}");
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_battery_and_its_modes_are_kept() {
        let path = std::env::temp_dir().join(format!("probio_modes_{}.toml", std::process::id()));
        fs::write(
            &path,
            "schema_version = 1\n# mine\n[[specs]]\nname = \"a\"\nexpression = \"V(a)\"\n\n\
             [[modes]]\nname = \"Sleep\" # most of the time\nseconds = 1.0\n",
        )
        .unwrap();
        let mode = |name: &str, seconds, amps| PowerMode {
            name: name.to_string(),
            seconds,
            loads: vec![ChipLoad {
                part: "U1".to_string(),
                net: "+3V3".to_string(),
                amps,
            }],
        };
        let modes = [mode("Sleep", 59.0, 1e-5), mode("Send", 1.0, 0.2)];
        let battery = Battery {
            amp_hours: 2.0,
            always_amps: 5e-6,
            net: Some("VBAT".to_string()),
        };
        ProbioConfig::save_battery(&path, &battery, &modes).unwrap();
        let read = ProbioConfig::load(&path).unwrap();
        assert_eq!(read.modes, modes);
        assert_eq!(read.battery, Some(battery));
        assert_eq!(read.specs.len(), 1);
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# mine") && text.contains("# most of the time"),
            "{text}"
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn saving_limits_leaves_the_rest_of_the_file_alone() {
        let dir = std::env::temp_dir().join(format!("probio_save_specs_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("probio.toml");
        let _ = fs::remove_file(&path);

        // No file yet: it is created.
        ProbioConfig::save_specs(&path, &[spec("Ripple", 0.05)]).unwrap();
        assert_eq!(
            ProbioConfig::load(&path).unwrap().specs,
            [spec("Ripple", 0.05)]
        );

        fs::write(
            &path,
            "# bench setup\nschema_version = 1\nprobes = [\"V(out)\"] # the rail\n\n\
             # The ADC needs this\n[[specs]]\nname = \"Ripple\"\nexpression = \"Vpp(out)\"\nmax = 5 # volts\n\n\
             [[specs]]\nname = \"Old\"\nexpression = \"V(out)\"\nmin = 1.0\n\n[future]\nkey = 1\n",
        )
        .unwrap();
        let wanted = [spec("Ripple", 5.0), spec("New", 2.0)];
        ProbioConfig::save_specs(&path, &wanted).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        for kept in [
            "# bench setup",
            "# the rail",
            "# The ADC needs this",
            "max = 5 # volts",
            "[future]\nkey = 1",
        ] {
            assert!(text.contains(kept), "lost `{kept}` in:\n{text}");
        }
        assert!(!text.contains("Old"));
        assert_eq!(ProbioConfig::load(&path).unwrap().specs, wanted);

        ProbioConfig::save_specs(&path, &[]).unwrap();
        assert!(ProbioConfig::load(&path).unwrap().specs.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
