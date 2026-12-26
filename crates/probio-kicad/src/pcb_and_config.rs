//! Git-portable `probio.toml`
//! (`schema_version = 1`, unknown-field preservation) + sibling `probio-notes.md` persistence.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::sexpr::CstError;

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

/// What an [`Assumption`] can say.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Figure {
    Flag(bool),
    Number(f64),
    Text(String),
}

/// Something the user knows about a net, a part or, without either, the whole board, that no KiCad
/// file says. Tools use it in place of what they would assume.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Assumption {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(flatten)]
    pub figures: BTreeMap<String, Figure>,
}

/// What an assumption is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum About<'a> {
    Net(&'a str),
    Part(&'a str),
    Board,
}

/// Names of the figures that Probio knows. Others stay in the file untouched.
pub mod figure {
    // Of a net.
    pub const HERTZ: &str = "hertz";
    pub const VOLTS: &str = "volts";
    pub const RISE_SECONDS: &str = "rise_seconds";
    pub const OHMS: &str = "ohms";
    pub const MAY_MOVE_VOLTS: &str = "may_move_volts";
    /// Highest voltage to ground.
    pub const PEAK_VOLTS: &str = "peak_volts";
    pub const CARRIES: &str = "carries";
    /// Touchstone file of the cable or connector at the far end, relative to the project.
    pub const CABLE_FILE: &str = "cable_file";
    /// The part that drives it, and which model of its IBIS file the pin uses.
    pub const DRIVEN_BY: &str = "driven_by";
    pub const DRIVER_MODEL: &str = "driver_model";
    // Of a part.
    pub const WATTS: &str = "watts";
    /// It keeps the circuits on its two sides apart.
    pub const ISOLATES: &str = "isolates";
    pub const CABLE: &str = "cable";
    /// Relative to the project.
    pub const IBIS_FILE: &str = "ibis_file";
    // Of a memory.
    pub const MEMORY_KIND: &str = "memory_kind";
    /// Millions of transfers in a second.
    pub const MEMORY_RATE: &str = "memory_rate";
    /// Resistor inside of the memory at the end of a data line.
    pub const ODT_OHMS: &str = "odt_ohms";
    /// How far the controller may be off between a strobe and its data, to either side.
    pub const STROBE_ERROR_SECONDS: &str = "strobe_error_seconds";
    // Of the board.
    pub const AIR_C: &str = "air_c";
    pub const PART_LIMIT_C: &str = "part_limit_c";
    pub const EMISSION_LIMIT: &str = "emission_limit";
    pub const NEIGHBOUR_VOLTS: &str = "neighbour_volts";
    pub const NEIGHBOUR_RISE_SECONDS: &str = "neighbour_rise_seconds";
    /// Least distances over the surface and through the air, across parts that isolate.
    pub const ISOLATION_CREEPAGE_MM: &str = "isolation_creepage_mm";
    pub const ISOLATION_CLEARANCE_MM: &str = "isolation_clearance_mm";
    /// The same between nets of one circuit that differ by a high voltage.
    pub const WORKING_CREEPAGE_MM: &str = "working_creepage_mm";
    pub const WORKING_CLEARANCE_MM: &str = "working_clearance_mm";
    pub const WORKING_FROM_VOLTS: &str = "working_from_volts";
    /// A cut-out has to be this wide to count.
    pub const GROOVE_MM: &str = "groove_mm";
    // Of any.
    pub const NOTE: &str = "note";
}

impl Figure {
    /// An error is for the user to read.
    pub fn check(&self, name: &str) -> Result<(), String> {
        use figure as f;
        let is_right = match (name, self) {
            (f::CABLE | f::ISOLATES, Self::Flag(_)) => true,
            (
                f::CARRIES
                | f::CABLE_FILE
                | f::DRIVEN_BY
                | f::DRIVER_MODEL
                | f::IBIS_FILE
                | f::MEMORY_KIND
                | f::EMISSION_LIMIT
                | f::NOTE,
                Self::Text(t),
            ) => !t.trim().is_empty(),
            (f::AIR_C | f::PEAK_VOLTS, Self::Number(v)) => v.is_finite(),
            (f::WATTS, Self::Number(v)) => v.is_finite() && *v >= 0.0,
            (
                f::HERTZ
                | f::VOLTS
                | f::RISE_SECONDS
                | f::OHMS
                | f::MAY_MOVE_VOLTS
                | f::MEMORY_RATE
                | f::ODT_OHMS
                | f::STROBE_ERROR_SECONDS
                | f::PART_LIMIT_C
                | f::NEIGHBOUR_VOLTS
                | f::NEIGHBOUR_RISE_SECONDS
                | f::ISOLATION_CREEPAGE_MM
                | f::ISOLATION_CLEARANCE_MM
                | f::WORKING_CREEPAGE_MM
                | f::WORKING_CLEARANCE_MM
                | f::WORKING_FROM_VOLTS
                | f::GROOVE_MM,
                Self::Number(v),
            ) => v.is_finite() && *v > 0.0,
            _ => false,
        };
        if is_right {
            return Ok(());
        }
        let known = [
            f::HERTZ,
            f::VOLTS,
            f::RISE_SECONDS,
            f::OHMS,
            f::MAY_MOVE_VOLTS,
            f::CARRIES,
            f::CABLE_FILE,
            f::DRIVEN_BY,
            f::DRIVER_MODEL,
            f::IBIS_FILE,
            f::MEMORY_KIND,
            f::MEMORY_RATE,
            f::ODT_OHMS,
            f::STROBE_ERROR_SECONDS,
            f::WATTS,
            f::CABLE,
            f::AIR_C,
            f::PART_LIMIT_C,
            f::EMISSION_LIMIT,
            f::NEIGHBOUR_VOLTS,
            f::NEIGHBOUR_RISE_SECONDS,
            f::PEAK_VOLTS,
            f::ISOLATES,
            f::ISOLATION_CREEPAGE_MM,
            f::ISOLATION_CLEARANCE_MM,
            f::WORKING_CREEPAGE_MM,
            f::WORKING_CLEARANCE_MM,
            f::WORKING_FROM_VOLTS,
            f::GROOVE_MM,
            f::NOTE,
        ];
        Err(if known.contains(&name) {
            format!("Invalid value for `{name}`")
        } else {
            format!("`{name}` is not known. Known are {}", known.join(", "))
        })
    }
}

/// All assumptions of a project.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Assumptions(pub Vec<Assumption>);

impl Assumption {
    #[must_use]
    pub fn about(&self) -> About<'_> {
        match (&self.net, &self.part) {
            (Some(net), _) => About::Net(net),
            (None, Some(part)) => About::Part(part),
            (None, None) => About::Board,
        }
    }
}

impl Assumptions {
    #[must_use]
    pub fn get(&self, about: About, name: &str) -> Option<&Figure> {
        let mut rows = self.0.iter().filter(|a| a.about() == about);
        rows.find_map(|a| a.figures.get(name))
    }

    /// A number that makes sense. Others are left out, as [`Self::faults`] tells.
    #[must_use]
    pub fn number(&self, about: About, name: &str) -> Option<f64> {
        match self.get(about, name)? {
            f @ Figure::Number(v) if f.check(name).is_ok() => Some(*v),
            _ => None,
        }
    }

    #[must_use]
    pub fn text(&self, about: About, name: &str) -> Option<&str> {
        match self.get(about, name)? {
            Figure::Text(t) => Some(t),
            _ => None,
        }
    }

    #[must_use]
    pub fn flag(&self, about: About, name: &str) -> Option<bool> {
        match self.get(about, name)? {
            Figure::Flag(on) => Some(*on),
            _ => None,
        }
    }

    /// Say a figure, or forget it.
    pub fn set(&mut self, about: About, name: &str, to: Option<Figure>) {
        let at = self.0.iter().position(|a| a.about() == about);
        match (at, to) {
            (None, None) => {}
            (Some(i), Some(f)) => drop(self.0[i].figures.insert(name.to_string(), f)),
            (Some(_), None) => {
                for a in self.0.iter_mut().filter(|a| a.about() == about) {
                    a.figures.remove(name);
                }
                // A note about nothing is no use.
                self.0
                    .retain(|a| a.about() != about || a.figures.keys().any(|k| k != figure::NOTE));
            }
            (None, Some(f)) => {
                let mut new = Assumption {
                    figures: BTreeMap::from([(name.to_string(), f)]),
                    ..Assumption::default()
                };
                match about {
                    About::Net(n) => new.net = Some(n.to_string()),
                    About::Part(p) => new.part = Some(p.to_string()),
                    About::Board => {}
                }
                self.0.push(new);
            }
        }
    }

    /// What is written in a way that can't be used, for the user to read.
    #[must_use]
    pub fn faults(&self) -> Vec<String> {
        let mut out = Vec::new();
        for a in &self.0 {
            let whose = match a.about() {
                About::Net(n) | About::Part(n) => n,
                About::Board => "the board",
            };
            for (name, f) in &a.figures {
                if let Err(e) = f.check(name) {
                    out.push(format!("{e}, in the assumptions about {whose}"));
                }
            }
        }
        out
    }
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
    pub assumptions: Assumptions,
    #[serde(default)]
    pub accepted: Vec<crate::accepted::Accepted>,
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
            assumptions: Assumptions::default(),
            accepted: Vec::new(),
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

    /// Replace only the `[[assumptions]]` in a config file, as [`Self::save_specs`] does the specs.
    pub fn save_assumptions(path: &Path, all: &Assumptions) -> Result<(), ConfigError> {
        let mut file = open_for_edit(path)?;
        let mut old: Vec<toml_edit::Table> = file
            .get("assumptions")
            .and_then(toml_edit::Item::as_array_of_tables)
            .map(|a| a.iter().cloned().collect())
            .unwrap_or_default();
        let mut tables = toml_edit::ArrayOfTables::new();
        for a in &all.0 {
            let is = |t: &toml_edit::Table, key: &str, name: &Option<String>| {
                t.get(key).and_then(toml_edit::Item::as_str) == name.as_deref()
            };
            let mut t = old
                .iter()
                .position(|t| is(t, "net", &a.net) && is(t, "part", &a.part))
                .map(|i| old.remove(i))
                .unwrap_or_default();
            set_text(&mut t, "net", a.net.as_deref());
            set_text(&mut t, "part", a.part.as_deref());
            let gone: Vec<String> = t
                .iter()
                .map(|(k, _)| k.to_string())
                .filter(|k| k != "net" && k != "part" && !a.figures.contains_key(k))
                .collect();
            for key in gone {
                t.remove(&key);
            }
            for (key, f) in &a.figures {
                match f {
                    Figure::Number(v) => set_number(&mut t, key, Some(*v)),
                    Figure::Text(v) => set_text(&mut t, key, Some(v)),
                    Figure::Flag(v) => {
                        if t.get(key).and_then(toml_edit::Item::as_bool) != Some(*v) {
                            t[key.as_str()] = toml_edit::value(*v);
                        }
                    }
                }
            }
            tables.push(t);
        }
        if tables.is_empty() {
            file.remove("assumptions");
        } else {
            file["assumptions"] = toml_edit::Item::ArrayOfTables(tables);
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
pub(crate) fn open_for_edit(path: &Path) -> Result<toml_edit::DocumentMut, ConfigError> {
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
        // 2e-9 instead of 0.000000002.
        Some(v) if v != 0.0 && !(1e-3..1e6).contains(&v.abs()) => {
            t[key] = format!("{v:e}")
                .parse::<toml_edit::Value>()
                .map_or_else(|_| toml_edit::value(v), toml_edit::Item::Value);
        }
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
    fn assumptions_are_kept_with_their_comments() {
        let path = std::env::temp_dir().join(format!("probio_given_{}.toml", std::process::id()));
        fs::write(
            &path,
            "schema_version = 1\n[[assumptions]]\nnet = \"SCK\" # the display\nhertz = 8_000_000\nfuture = \"x\"\n\n\
             [[assumptions]]\npart = \"U3\"\nwatts = -1\n",
        )
        .unwrap();
        let mut a = ProbioConfig::load(&path).unwrap().assumptions;
        assert_eq!(a.number(About::Net("SCK"), figure::HERTZ), Some(8e6));
        // Nonsense isn't used, but named, and one of a later version stays.
        assert_eq!(a.number(About::Part("U3"), figure::WATTS), None);
        assert_eq!(a.faults().len(), 2, "{:?}", a.faults());
        a.set(About::Part("U3"), figure::WATTS, None);
        a.set(
            About::Net("SCK"),
            figure::RISE_SECONDS,
            Some(Figure::Number(2e-9)),
        );
        a.set(About::Part("J1"), figure::CABLE, Some(Figure::Flag(false)));
        a.set(
            About::Board,
            figure::EMISSION_LIMIT,
            Some(Figure::Text("fcc_b".into())),
        );
        a.set(About::Net("Nobody"), figure::OHMS, None);
        ProbioConfig::save_assumptions(&path, &a).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        for part in [
            "# the display",
            "8_000_000",
            "future",
            "rise_seconds = 2e-9",
            "cable = false",
        ] {
            assert!(text.contains(part), "{text}");
        }
        assert!(!text.contains("U3") && !text.contains("Nobody"), "{text}");
        assert_eq!(ProbioConfig::load(&path).unwrap().assumptions, a);
        // The last figure takes the note about it along.
        a.set(
            About::Part("J1"),
            figure::NOTE,
            Some(Figure::Text("a test pad".into())),
        );
        a.set(About::Part("J1"), figure::CABLE, None);
        assert!(!a.0.iter().any(|r| r.part.is_some()));
        ProbioConfig::save_assumptions(&path, &Assumptions::default()).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("assumptions"));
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
