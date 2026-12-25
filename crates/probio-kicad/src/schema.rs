//! 16-class KiCad component parameter enforcement schema, curated verified SPICE model library
//! with spec-based fuzzy search, and multi-`.subckt`/`.model` vendor `.lib` importer.

use std::collections::{HashMap, HashSet};

use probio_core::value::{is_placeholder, parse_engineering_value, parse_kicad_component_value};
use probio_core::ComponentId;
use serde::{Deserialize, Serialize};

use crate::library::{amplifier_kind, battery_volts, class_in_library, is_battery};
use crate::model_match::{curated_model_for_part, is_78xx, match_model, ModelMatch};
use crate::part_data::{bead_ohms, is_known_regulator, resistor_watts, written_ratings};
use crate::schematic::SchematicComponent;
use crate::sim_fields::{model_from_params, sim_params, value_in_params};

/// Severity level for declarative component parameter enforcement rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParameterSeverity {
    RequiredBeforeRun,
    RequiredForMcSoa,
    OptionalParasitic,
}

/// Canonical 16+ electrical component classes (`FR-PARAM-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ComponentClass {
    Resistor,
    Capacitor,
    Inductor,
    Diode,
    Zener,
    Led,
    Bjt,
    Mosfet,
    Jfet,
    OpAmp,
    Comparator,
    Regulator,
    Switch,
    Transformer,
    Source,
    Mcu,
    Subcircuit,
    DnpMechanical,
}

/// A value such as `DNP` or `NA(10k/R0402)`: the footprint is there, the part is not.
fn value_says_not_fitted(value: &str) -> bool {
    if value.trim().eq_ignore_ascii_case("DO NOT POPULATE") {
        return true;
    }
    ["DNP", "NM", "NF", "NC", "NA"].iter().any(|word| {
        value
            .get(..word.len())
            .is_some_and(|v| v.eq_ignore_ascii_case(word))
            && (value.len() == word.len()
                || (value[word.len()..].starts_with(['(', '/', ' ']) && *word != "NF"))
    })
}

/// The part is on the finished board, whether or not it is simulated.
#[must_use]
pub fn is_fitted(comp: &SchematicComponent) -> bool {
    !comp.dnp && !value_says_not_fitted(&comp.value)
}

impl ComponentClass {
    /// Two-terminal junction parts, which share one SPICE device.
    #[must_use]
    pub const fn is_diode(self) -> bool {
        matches!(self, Self::Diode | Self::Zener | Self::Led)
    }

    /// Classify a KiCad schematic symbol cleanly using KiCad's canonical `Sim.Device` /
    /// `Spice_Primitive` first, then `lib_id` semantics, and finally RefDes prefixes without
    /// misclassifying `IC*`, `VR*`, `CN*`, `LED*`, `TH*`, `J*` JFETs, or `PWR_FLAG`.
    #[must_use]
    pub fn classify(comp: &SchematicComponent) -> Self {
        if comp.exclude_from_sim || comp.is_power_symbol() || comp.is_pwr_flag() {
            return Self::DnpMechanical;
        }
        let lib = comp.lib_id.to_ascii_uppercase();
        let rf = comp.reference.to_ascii_uppercase();
        let val = comp.value.to_ascii_uppercase();
        if comp.dnp || value_says_not_fitted(&val) {
            return Self::DnpMechanical;
        }

        // 1. Honor explicit KiCad 8/9 `Sim.Device` or legacy `Spice_Primitive` FIRST!
        if let Some(sim_dev) = comp
            .prop("Sim.Device")
            .or_else(|| comp.prop("Spice_Primitive"))
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
        {
            return match sim_dev.as_str() {
                "R" | "RES" => Self::Resistor,
                "C" | "CAP" => Self::Capacitor,
                "L" | "IND" => Self::Inductor,
                "D" | "DIODE" => {
                    if says_led(&lib) || says_led(&val) {
                        Self::Led
                    } else if lib.contains("ZENER")
                        || val.starts_with("BZX")
                        || val.starts_with("1N47")
                    {
                        Self::Zener
                    } else {
                        Self::Diode
                    }
                }
                "NPN" | "PNP" | "BJT" | "Q" => Self::Bjt,
                "NMOS" | "PMOS" | "MOS" | "M" => Self::Mosfet,
                "NJF" | "PJF" | "NJFET" | "PJFET" | "JFET" | "J" => Self::Jfet,
                "V" | "VSOURCE" | "VDC" | "VPULSE" | "VSIN" | "I" | "ISOURCE" | "IDC" => {
                    Self::Source
                }
                "SPICE" if raw_spice_letter(comp).is_some_and(|c| matches!(c, 'V' | 'I')) => {
                    Self::Source
                }
                // Four pins: a switch worked by a voltage, not by hand.
                "SW" if comp.prop("Sim.Type").is_some() => Self::Subcircuit,
                "S" | "SW" | "SWITCH" => Self::Switch,
                "K" | "XFMR" | "TRANSFORMER" => Self::Transformer,
                "MCU" | "AVR" | "ARM" | "RISCV" | "RV32" => Self::Mcu,
                "SUBCKT" | "X" => {
                    if lib.contains("AMPLIFIER")
                        || lib.contains("OPAMP")
                        || val.contains("LM358")
                        || val.contains("TL07")
                        || val.contains("OPA")
                        || val.contains("AD80")
                        || val.contains("AD82")
                    {
                        Self::OpAmp
                    } else if lib.contains("COMPARATOR")
                        || val.contains("LM393")
                        || val.contains("LM311")
                    {
                        Self::Comparator
                    } else if lib.contains("REGULATOR")
                        || val.contains("LM78")
                        || val.contains("AMS1117")
                        || val.contains("LDO")
                    {
                        Self::Regulator
                    } else {
                        Self::Subcircuit
                    }
                }
                _ => Self::Subcircuit,
            };
        }

        if let Some(class) = class_in_library(comp) {
            return class;
        }

        // 2. Mechanical / Connector / DNP detection (do NOT swallow JFETs `J1`!)
        let is_jfet_hint = lib.contains("JFET")
            || lib.contains("NJF")
            || lib.contains("PJF")
            || find_curated_model(&comp.value).is_some_and(|m| m.class == Self::Jfet);
        if is_jfet_hint {
            return Self::Jfet;
        }
        if rf.starts_with("TP")
            || rf.starts_with("FID")
            || rf.starts_with("MH")
            || rf.starts_with("CN")
            || rf.starts_with("CON")
            || rf.starts_with("HDR")
            || rf.starts_with('Y')
            || lib.contains("CRYSTAL")
            || lib.contains("RESONATOR")
            || lib.contains("CONNECTOR")
            || lib.contains(":CONN_")
            || lib.contains("MOUNTING")
            || lib.contains("TESTPOINT")
            || (rf.starts_with('H') && !lib.contains("IND"))
            || (rf.starts_with('J') && !rf.starts_with("JP") && comp.pins.len() != 3)
            || (rf.starts_with('J')
                && !rf.starts_with("JP")
                && !lib.contains("FET")
                && !lib.contains("TRANSISTOR"))
        {
            return Self::DnpMechanical;
        }

        // 3. Library-first active & passive disambiguation before generic single-letter RefDes
        if lib.contains("MCU_")
            || lib.contains("ATMEGA")
            || lib.contains("ATTINY")
            || lib.contains("STM32F0")
            || lib.contains("STM32G0")
            || lib.contains("STM32F1")
            || lib.contains("STM32F4")
            || lib.contains("RP2040")
            || lib.contains("RISCV")
            || lib.contains("RV32")
            || val.contains("ATMEGA")
            || val.contains("ATTINY")
            || val.contains("STM32F0")
            || val.contains("STM32G0")
            || val.contains("STM32F1")
            || val.contains("STM32F4")
            || val.contains("RP2040")
            || val.contains("RV32")
            || val.contains("RISCV")
            || val.contains("RISC-V")
            || val.contains("CORTEX-M0")
            || comp.prop("Sim.Firmware").is_some()
        {
            return Self::Mcu;
        }
        if lib.contains("VSOURCE")
            || lib.contains("ISOURCE")
            || lib.contains("SIMULATION_SPICE:V")
            || lib.contains("SIMULATION_SPICE:I")
        {
            return Self::Source;
        }
        if says_led(&lib) || rf.starts_with("LED") || rf.starts_with("LD") {
            return Self::Led;
        }
        if lib.contains("FERRITE")
            || rf
                .strip_prefix("FB")
                .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
        {
            return Self::Inductor;
        }
        let about = comp.about.to_ascii_uppercase();
        if lib.contains("ZENER") || (rf.starts_with('D') && about.contains("ZENER")) {
            return Self::Zener;
        }
        if ["NMOS", "PMOS", "N-MOS", "P-MOS", "MOSFET"]
            .iter()
            .any(|k| lib.contains(k))
        {
            return Self::Mosfet;
        }
        if lib.contains("Q_NPN") || lib.contains("Q_PNP") || lib.contains("BJT") {
            return Self::Bjt;
        }
        if lib.contains("TRANSF") {
            return Self::Transformer;
        }
        // `SWITCHING_REGULATOR` is not one.
        if (lib.contains("SWITCH") && !lib.contains("SWITCHING") && !lib.contains("SWITCHER"))
            || lib.contains("BUTTON")
            || lib.contains("TACT")
            || lib.contains("JUMPER")
            || rf.starts_with("SW")
            || rf.starts_with("JP")
            || rf.starts_with("RST")
            || rf.starts_with("BTN")
            || rf.starts_with("BUT")
            || rf.starts_with("SJ")
            || matches!(val.as_str(), "CLOSED" | "OPEN" | "OPENED" | "SOLDERJUMPER")
        {
            return Self::Switch;
        }
        if rf.starts_with("IC") {
            return curated_model_for_part(&comp.value).map_or(Self::Subcircuit, |m| m.class);
        }
        if rf.starts_with("TH") || rf.starts_with("RT") || rf.starts_with("RV") {
            return Self::Resistor;
        }
        if rf.starts_with("VR") {
            if lib.contains("POT") || lib.contains("RES") || lib.contains("VARISTOR") {
                return Self::Resistor;
            }
            if lib.contains("REG") || val.contains("78") || val.contains("LDO") {
                return Self::Regulator;
            }
            return Self::Subcircuit;
        }

        // 4. Canonical single-letter RefDes prefixes (with guard so `IC1` != `I`, `VR1` != `V`)
        let second_is_digit = rf.as_bytes().get(1).is_some_and(u8::is_ascii_digit);
        if (rf.starts_with('V') || rf.starts_with('I'))
            && (second_is_digit
                || rf.starts_with("VIN")
                || rf.starts_with("VCC")
                || rf.starts_with("VDD")
                || rf.starts_with("VS")
                || rf.starts_with("VP")
                || rf.starts_with("I_"))
        {
            return Self::Source;
        }
        if rf.starts_with('R') {
            return Self::Resistor;
        }
        if rf.starts_with('C') {
            return Self::Capacitor;
        }
        // A surge protector is neither a transformer nor a transistor. Without a model it is named
        // as a part that is not simulated.
        if rf.starts_with("TVS") {
            return Self::Subcircuit;
        }
        if rf.starts_with('T') {
            if lib.contains("TRANSISTOR")
                || lib.contains("NPN")
                || lib.contains("PNP")
                || comp.pins.len() == 3
            {
                return Self::Bjt;
            }
            return Self::Transformer;
        }
        if is_battery(comp) {
            return if battery_volts(comp).is_some() {
                Self::Source
            } else {
                Self::Subcircuit
            };
        }
        // Letters of two: a speaker, a lamp, a display, a motor. None is what its first letter says.
        if ["LS", "LA", "DS", "MT", "MK", "MIC"].iter().any(|p| {
            rf.strip_prefix(p)
                .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
        }) {
            return Self::Subcircuit;
        }
        if rf.starts_with('L') {
            return Self::Inductor;
        }
        if rf.starts_with('D') {
            if says_led(&val) {
                return Self::Led;
            }
            if val.starts_with("BZX") || val.starts_with("1N47") || val.starts_with("BZV") {
                return Self::Zener;
            }
            return Self::Diode;
        }
        if rf.starts_with('M') {
            let turns = ["MOTOR", "FAN", "SERVO", "STEPPER"];
            return if comp.pins.len() < 3
                || turns.iter().any(|k| lib.contains(k) || val.contains(k))
            {
                Self::Subcircuit
            } else {
                Self::Mosfet
            };
        }
        if rf.starts_with('Q') {
            if lib.contains("FET") || about.contains("MOSFET") {
                return Self::Mosfet;
            }
            return Self::Bjt;
        }
        if rf.starts_with('U') {
            if let Some(kind) = amplifier_kind(&comp.value) {
                return kind;
            }
            if lib.contains("COMPARATOR") || val.contains("LM393") || val.contains("LM311") {
                return Self::Comparator;
            }
            if lib.contains("REGULATOR")
                || is_78xx(&val)
                || val.contains("AMS1117")
                || val.contains("LDO")
                || is_known_regulator(comp)
            {
                return Self::Regulator;
            }
            if lib.contains("AMPLIFIER")
                || val.contains("LM358")
                || val.contains("TL07")
                || val.contains("OPA")
            {
                return Self::OpAmp;
            }
            return Self::Subcircuit;
        }
        Self::Subcircuit
    }
}

/// `LED` as a word of its own: `D_TVS_Filled` is not one.
fn says_led(upper: &str) -> bool {
    upper.match_indices("LED").any(|(at, _)| {
        !upper[..at].ends_with(|c: char| c.is_ascii_alphabetic()) || upper[..at].ends_with("RGB")
    })
}

/// First letter of a part that KiCad passes to SPICE as written: `B` for a formula source.
#[must_use]
pub fn raw_spice_letter(comp: &SchematicComponent) -> Option<char> {
    if !comp
        .prop("Sim.Device")
        .is_some_and(|d| d.trim().eq_ignore_ascii_case("SPICE"))
    {
        return None;
    }
    sim_params(comp.prop("Sim.Params")?)
        .into_iter()
        .find(|(k, _)| k == "type")
        .and_then(|(_, v)| v.chars().next())
        .map(|c| c.to_ascii_uppercase())
}

/// One diagnostic violation found by `audit_component_parameters`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParameterIssue {
    pub component: ComponentId,
    pub reference: String,
    pub class: ComponentClass,
    pub field: String,
    pub severity: ParameterSeverity,
    pub message: String,
    pub suggested_fix: Option<String>,
}

/// Harvested component tolerances & SOA stress limits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ComponentRatings {
    pub tolerance_frac: Option<f64>,
    pub v_max_v: Option<f64>,
    pub i_max_a: Option<f64>,
    pub p_max_w: Option<f64>,
    pub esr_ohm: Option<f64>,
    pub dcr_ohm: Option<f64>,
    pub rser_ohm: Option<f64>,
    /// `p_max_w` is what a resistor of this size usually takes, not something the design states.
    pub p_max_from_size: bool,
}

/// Audit a schematic's components against the 16-class simulation readiness schema (`FR-PARAM-01..02`).
#[must_use]
pub fn audit_component_parameters(components: &[SchematicComponent]) -> Vec<ParameterIssue> {
    let mut issues = Vec::new();
    let mut seen: HashMap<&str, (&SchematicComponent, HashSet<u32>)> = HashMap::new();
    for comp in components {
        let class = ComponentClass::classify(comp);
        if class == ComponentClass::DnpMechanical {
            continue;
        }
        if !comp.part.starts_with('#') && !comp.part.contains('?') {
            let (first, units) = seen
                .entry(&comp.part)
                .or_insert_with(|| (comp, HashSet::new()));
            if !units.insert(comp.unit) {
                issues.push(ParameterIssue {
                    component: comp.id,
                    reference: comp.reference.clone(),
                    class,
                    field: "Reference".to_string(),
                    severity: ParameterSeverity::RequiredForMcSoa,
                    message: format!(
                        "Two parts are named {}. This one is shown as {}. Annotate the schematic in KiCad to number them",
                        comp.part, comp.reference
                    ),
                    suggested_fix: None,
                });
            } else if comp.is_other_unit_of(first) {
                continue; // the first unit speaks for the whole chip
            }
        }

        // Value / numeric check for passives
        if matches!(
            class,
            ComponentClass::Resistor | ComponentClass::Capacitor | ComponentClass::Inductor
        ) {
            if is_placeholder(&comp.value) {
                let default_fix = match class {
                    ComponentClass::Resistor => "10k",
                    ComponentClass::Capacitor => "100n",
                    ComponentClass::Inductor => "10u",
                    _ => "1",
                };
                issues.push(ParameterIssue {
                    component: comp.id,
                    reference: comp.reference.clone(),
                    class,
                    field: "Value".to_string(),
                    severity: ParameterSeverity::RequiredBeforeRun,
                    message: format!("{} is missing a concrete electrical value", comp.reference),
                    suggested_fix: Some(default_fix.to_string()),
                });
            } else {
                let params = value_in_params(comp);
                let value = params.as_ref().unwrap_or(&comp.value);
                let is_bead = class == ComponentClass::Inductor && bead_ohms(comp, value).is_some();
                // As the simulation reads it: `1M` on a resistor is a megaohm.
                match parse_kicad_component_value(value, class == ComponentClass::Resistor) {
                    _ if is_bead => {}
                    Ok(p) if p.spice_milli_mega_hazard => {
                        issues.push(ParameterIssue {
                            component: comp.id,
                            reference: comp.reference.clone(),
                            class,
                            field: "Value".to_string(),
                            severity: ParameterSeverity::RequiredBeforeRun,
                            message: format!(
                                "{}: `{}` means milli (10e-3) in SPICE; use `{}` for Mega",
                                comp.reference,
                                comp.value,
                                p.suggested_fix.as_deref().unwrap_or("Meg")
                            ),
                            suggested_fix: p.suggested_fix,
                        });
                    }
                    Err(_) => {
                        issues.push(ParameterIssue {
                            component: comp.id,
                            reference: comp.reference.clone(),
                            class,
                            field: "Value".to_string(),
                            severity: ParameterSeverity::RequiredBeforeRun,
                            message: format!(
                                "{}: can't read a value from `{}`, so it is left out of a simulation",
                                comp.reference, comp.value
                            ),
                            suggested_fix: None,
                        });
                    }
                    Ok(_) => {}
                }
            }
            if comp.prop("Tolerance").is_none() {
                issues.push(ParameterIssue {
                    component: comp.id,
                    reference: comp.reference.clone(),
                    class,
                    field: "Tolerance".to_string(),
                    severity: ParameterSeverity::RequiredForMcSoa,
                    message: format!(
                        "{} has no Tolerance property (needed for Monte Carlo)",
                        comp.reference
                    ),
                    suggested_fix: Some(match class {
                        ComponentClass::Resistor => "1%".to_string(),
                        ComponentClass::Capacitor => "10%".to_string(),
                        _ => "5%".to_string(),
                    }),
                });
            }
            if class == ComponentClass::Resistor && comp.prop("Power_Rating").is_none() {
                issues.push(ParameterIssue {
                    component: comp.id,
                    reference: comp.reference.clone(),
                    class,
                    field: "Power_Rating".to_string(),
                    severity: ParameterSeverity::RequiredForMcSoa,
                    message: format!(
                        "{} has no Power_Rating (needed for SOA audit)",
                        comp.reference
                    ),
                    suggested_fix: Some("0.25W".to_string()),
                });
            }
        }

        // Active devices require either a curated library match or explicit KiCad Sim.Library/Sim.Name/Sim.Device
        if matches!(
            class,
            ComponentClass::Diode
                | ComponentClass::Zener
                | ComponentClass::Led
                | ComponentClass::Bjt
                | ComponentClass::Mosfet
                | ComponentClass::Jfet
                | ComponentClass::OpAmp
                | ComponentClass::Comparator
                | ComponentClass::Regulator
        ) {
            let has_explicit_model = comp.prop("Sim.Name").is_some()
                || comp.prop("Sim.Library").is_some()
                || model_from_params(comp, "M").is_some();
            let has_curated = find_curated_model(&comp.value).is_some();
            if !has_explicit_model && !has_curated {
                let sim_device = comp.prop("Sim.Device").unwrap_or("");
                let (suggestion, outcome) =
                    match match_model(class, &comp.value, &comp.lib_id, sim_device, &comp.about) {
                        ModelMatch::Exact(m) => (Some(m.name.to_string()), String::new()),
                        ModelMatch::StandIn { name, reason, .. } => {
                            (Some(name), format!("; simulated as a {reason}"))
                        }
                        ModelMatch::LeftOut { reason } => {
                            (None, format!("; left out of the simulation: {reason}"))
                        }
                    };
                issues.push(ParameterIssue {
                    component: comp.id,
                    reference: comp.reference.clone(),
                    class,
                    field: "Sim.Name".to_string(),
                    // The simulation runs without it, and says what it did instead.
                    severity: ParameterSeverity::RequiredForMcSoa,
                    message: format!(
                        "{} (`{}`) has no assigned SPICE model in Sim.Name/Sim.Library{outcome}",
                        comp.reference, comp.value
                    ),
                    suggested_fix: suggestion,
                });
            }
        }
    }
    issues
}

/// Extract tolerance, SOA ratings, and `Sim.Params` parasitics (`ESR`/`DCR`/`Rser`) from a component.
#[must_use]
pub fn harvest_ratings(comp: &SchematicComponent) -> ComponentRatings {
    let mut r = ComponentRatings::default();
    if let Some(tol) = comp.prop("Tolerance").or_else(|| comp.prop("Tol")) {
        let lower = tol.to_ascii_lowercase();
        let clean = lower.replace(['±', '%', ' '], "");
        if let Some(ppm_s) = clean.strip_suffix("ppm") {
            if let Ok(ppm) = ppm_s.parse::<f64>() {
                r.tolerance_frac = Some((ppm * 1e-6).abs());
            }
        } else if let Ok(pct) = clean.parse::<f64>() {
            r.tolerance_frac = Some((pct / 100.0).abs());
        }
    }
    if let Some(pw) = comp
        .prop("Power_Rating")
        .or_else(|| comp.prop("Power"))
        .or_else(|| comp.prop("Wattage"))
    {
        if let Ok(p) = parse_engineering_value(pw) {
            r.p_max_w = Some(p.value);
        }
    }
    if let Some(vr) = comp
        .prop("Voltage_Rating")
        .or_else(|| comp.prop("Max_Voltage"))
        .or_else(|| comp.prop("Voltage"))
    {
        if let Ok(p) = parse_engineering_value(vr) {
            r.v_max_v = Some(p.value);
        }
    }
    if let Some(ir) = comp
        .prop("Current_Rating")
        .or_else(|| comp.prop("Max_Current"))
    {
        if let Ok(p) = parse_engineering_value(ir) {
            r.i_max_a = Some(p.value);
        }
    }
    if let Some(params) = comp.prop("Sim.Params") {
        for tok in params.split_whitespace() {
            if let Some((k, v)) = tok.split_once('=') {
                let v_clean = v.trim_matches('"');
                if let Ok(parsed) = parse_engineering_value(v_clean) {
                    match k.to_ascii_lowercase().as_str() {
                        "esr" => r.esr_ohm = Some(parsed.value),
                        "dcr" => r.dcr_ohm = Some(parsed.value),
                        "rser" => r.rser_ohm = Some(parsed.value),
                        "vmax" => r.v_max_v = Some(parsed.value),
                        "imax" => r.i_max_a = Some(parsed.value),
                        "pmax" => r.p_max_w = Some(parsed.value),
                        _ => {}
                    }
                }
            }
        }
    }
    // What the value itself says, as in `10uF/6.3V/X5R`. If a field disagrees, the lower one counts.
    let written = written_ratings(comp);
    r.v_max_v = match (r.v_max_v, written.volts) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    r.i_max_a = r.i_max_a.or(written.amps);
    r.p_max_w = r.p_max_w.or(written.watts);
    if r.p_max_w.is_none() && ComponentClass::classify(comp) == ComponentClass::Resistor {
        r.p_max_w = resistor_watts(comp);
        r.p_max_from_size = r.p_max_w.is_some();
    }
    // Fill datasheet defaults from curated model catalog if missing
    let model_key = comp.prop("Sim.Name").unwrap_or(&comp.value);
    if let Some(m) = find_curated_model(model_key) {
        r.v_max_v = r.v_max_v.or(Some(m.v_max_v));
        r.i_max_a = r.i_max_a.or(Some(m.i_max_a));
        r.p_max_w = r.p_max_w.or(Some(m.p_max_w));
    }
    r
}

/// Entry in Probio's curated built-in verified SPICE library (`FR-PARAM-03`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CuratedModel {
    pub name: &'static str,
    pub class: ComponentClass,
    pub summary: &'static str,
    pub keywords: &'static str,
    pub pins: &'static [&'static str],
    pub v_max_v: f64,
    pub i_max_a: f64,
    pub p_max_w: f64,
    pub spice_card: &'static str,
}

pub const CURATED_MODELS: &[CuratedModel] = &[
    CuratedModel {
        name: "1N4148",
        class: ComponentClass::Diode,
        summary: "100 V · 200 mA fast switching diode",
        keywords: "diode switching silicon 100v 200ma 1n4148",
        pins: &["A", "K"],
        v_max_v: 100.0,
        i_max_a: 0.2,
        p_max_w: 0.5,
        spice_card: ".model 1N4148 D(Is=2.52n Rs=0.568 N=1.752 Cjo=4p M=0.4 tt=20n BV=100 IBV=100u)",
    },
    CuratedModel {
        name: "1N5819",
        class: ComponentClass::Diode,
        summary: "40 V · 1 A Schottky barrier diode",
        keywords: "diode schottky 40v 1a 1n5819 low vf",
        pins: &["A", "K"],
        v_max_v: 40.0,
        i_max_a: 1.0,
        p_max_w: 1.0,
        spice_card: ".model 1N5819 D(Is=31.7u Rs=0.05 N=1.35 Cjo=110p M=0.35 BV=40 IBV=1m)",
    },
    CuratedModel {
        name: "1N4007",
        class: ComponentClass::Diode,
        summary: "1000 V · 1 A rectifier diode",
        keywords: "diode rectifier 1000v 1a 1n4007",
        pins: &["A", "K"],
        v_max_v: 1000.0,
        i_max_a: 1.0,
        p_max_w: 1.0,
        spice_card: ".model 1N4007 D(Is=7.02n Rs=0.034 N=1.8 Cjo=10p tt=5u BV=1000 IBV=5u)",
    },
    CuratedModel {
        name: "BZX84C5V1",
        class: ComponentClass::Zener,
        summary: "5.1 V · 300 mW Zener diode",
        keywords: "zener 5.1v 5v1 clamp bzx84",
        pins: &["A", "K"],
        v_max_v: 5.1,
        i_max_a: 0.06,
        p_max_w: 0.3,
        spice_card: ".model BZX84C5V1 D(Is=1n Rs=1.5 N=1.5 BV=5.1 IBV=5m Cjo=45p)",
    },
    CuratedModel {
        name: "LED_GREEN",
        class: ComponentClass::Led,
        summary: "2.1 V · 20 mA emerald indicator LED",
        keywords: "led green emerald indicator 20ma",
        pins: &["A", "K"],
        v_max_v: 5.0,
        i_max_a: 0.025,
        p_max_w: 0.06,
        spice_card: ".model LED_GREEN D(Is=1e-18 Rs=8 N=2.2 Cjo=15p BV=5)",
    },
    CuratedModel {
        name: "2N2222",
        class: ComponentClass::Bjt,
        summary: "40 V · 800 mA NPN general-purpose BJT",
        keywords: "npn bjt 40v 800ma 2n2222",
        pins: &["C", "B", "E"],
        v_max_v: 40.0,
        i_max_a: 0.8,
        p_max_w: 0.5,
        spice_card: ".model 2N2222 NPN(Is=14.34f Bf=255.9 Vaf=74.03 Ikf=0.2847 Rb=10 Rc=1 Cjc=7.3p Cje=22p Tf=411p)",
    },
    CuratedModel {
        name: "2N3904",
        class: ComponentClass::Bjt,
        summary: "40 V · 200 mA NPN small-signal BJT",
        keywords: "npn bjt 40v 200ma 2n3904",
        pins: &["C", "B", "E"],
        v_max_v: 40.0,
        i_max_a: 0.2,
        p_max_w: 0.625,
        spice_card: ".model 2N3904 NPN(Is=6.734f Bf=300 Vaf=74.03 Rb=10 Cjc=3.6p Cje=4.5p Tf=301p)",
    },
    CuratedModel {
        name: "2N3906",
        class: ComponentClass::Bjt,
        summary: "40 V · 200 mA PNP small-signal BJT",
        keywords: "pnp bjt 40v 200ma 2n3906",
        pins: &["C", "B", "E"],
        v_max_v: 40.0,
        i_max_a: 0.2,
        p_max_w: 0.625,
        spice_card: ".model 2N3906 PNP(Is=1.41f Bf=180 Vaf=18.7 Rb=10 Cjc=4.5p Cje=10p Tf=400p)",
    },
    CuratedModel {
        name: "2N7002",
        class: ComponentClass::Mosfet,
        summary: "60 V · 300 mA · 1.6 Ω logic-level NMOS",
        keywords: "nmos mosfet 60v 300ma 2n7002 sot23 logic",
        pins: &["D", "G", "S"],
        v_max_v: 60.0,
        i_max_a: 0.3,
        p_max_w: 0.3,
        spice_card: ".model 2N7002 NMOS(Level=1 Vto=2.1 Kp=0.22 Lambda=0.02 Rd=0.8 Rs=0.4 Cgdo=20p Cgso=25p)",
    },
    CuratedModel {
        name: "BSS138",
        class: ComponentClass::Mosfet,
        summary: "50 V · 220 mA · 1.3 V Vth logic NMOS",
        keywords: "nmos mosfet 50v 220ma bss138 level shift",
        pins: &["D", "G", "S"],
        v_max_v: 50.0,
        i_max_a: 0.22,
        p_max_w: 0.36,
        spice_card: ".model BSS138 NMOS(Level=1 Vto=1.3 Kp=0.18 Lambda=0.02 Rd=1.2 Rs=0.5 Cgso=22p)",
    },
    CuratedModel {
        name: "IRF540N",
        class: ComponentClass::Mosfet,
        summary: "100 V · 33 A · 44 mΩ power NMOS",
        keywords: "nmos power mosfet 100v 33a irf540n to220 buck switch",
        pins: &["D", "G", "S"],
        v_max_v: 100.0,
        i_max_a: 33.0,
        p_max_w: 130.0,
        spice_card: ".model IRF540N NMOS(Level=1 Vto=3.2 Kp=12.0 Lambda=0.01 Rd=0.022 Rs=0.015 Cgso=1.4n)",
    },
    CuratedModel {
        name: "IRLML2502",
        class: ComponentClass::Mosfet,
        summary: "20 V · 4.2 A · 45 mΩ ultra-low Vth NMOS",
        keywords: "nmos mosfet 20v 4a irlml2502 sot23 low vth",
        pins: &["D", "G", "S"],
        v_max_v: 20.0,
        i_max_a: 4.2,
        p_max_w: 1.25,
        spice_card: ".model IRLML2502 NMOS(Level=1 Vto=0.9 Kp=18.0 Lambda=0.015 Rd=0.025 Rs=0.015 Cgso=650p)",
    },
    CuratedModel {
        name: "BS250P",
        class: ComponentClass::Mosfet,
        summary: "45 V · 230 mA · logic-level PMOS",
        keywords: "pmos mosfet 45v 230ma bs250p high-side switch",
        pins: &["D", "G", "S"],
        v_max_v: 45.0,
        i_max_a: 0.23,
        p_max_w: 0.36,
        spice_card: ".model BS250P PMOS(Level=1 Vto=-2.0 Kp=0.18 Lambda=0.02 Rd=1.2 Rs=0.6 Cgdo=18p Cgso=28p)",
    },
    CuratedModel {
        name: "IRF9540N",
        class: ComponentClass::Mosfet,
        summary: "100 V · 23 A · 117 mΩ power PMOS",
        keywords: "pmos power mosfet 100v 23a irf9540n to220 high-side",
        pins: &["D", "G", "S"],
        v_max_v: 100.0,
        i_max_a: 23.0,
        p_max_w: 140.0,
        spice_card: ".model IRF9540N PMOS(Level=1 Vto=-3.4 Kp=7.5 Lambda=0.015 Rd=0.06 Rs=0.03 Cgso=1.2n)",
    },
    CuratedModel {
        name: "2N5457",
        class: ComponentClass::Jfet,
        summary: "25 V · N-Channel JFET audio/buffer",
        keywords: "jfet n-channel audio 2n5457",
        pins: &["D", "G", "S"],
        v_max_v: 25.0,
        i_max_a: 0.01,
        p_max_w: 0.31,
        spice_card: ".model 2N5457 NJF(Beta=1.125m Vto=-1.5 Lambda=2.3m Rd=1 Rs=1 Cgs=4.6p Cgd=4p)",
    },
    CuratedModel {
        name: "LM358",
        class: ComponentClass::OpAmp,
        summary: "32 V · 1 MHz dual general-purpose Op-Amp (Rout 50 Ω, Iq 0.7 mA)",
        keywords: "opamp amplifier 32v 1mhz lm358 single supply",
        pins: &["IN+", "IN-", "VCC", "VEE", "OUT"],
        v_max_v: 32.0,
        i_max_a: 0.04,
        p_max_w: 0.5,
        spice_card: ".subckt LM358 inp inn vcc vee out\nRin inp inn 2Meg\nBq vcc vee I=0.7m*min(1,max(0,v(vcc,vee)))\nBgm 0 n2 I=8m*tanh(12.5*v(inp,inn))\nRp n2 0 1Meg\nCp n2 0 15.9n\nBhi nh 0 V=v(vcc)-1.32\nBlo nl 0 V=v(vee)+0.17\nDhi n2 nh DLIM\nDlo nl n2 DLIM\n.model DLIM D(Is=1e-12 N=0.2)\nEout n_int 0 n2 0 1\nRout n_int out 50\n.ends LM358",
    },
    CuratedModel {
        name: "TL072",
        class: ComponentClass::OpAmp,
        summary: "36 V · 3 MHz low-noise JFET Op-Amp (Rout 60 Ω, Iq 1.4 mA)",
        keywords: "opamp jfet audio low noise 3mhz tl072",
        pins: &["IN+", "IN-", "VCC", "VEE", "OUT"],
        v_max_v: 36.0,
        i_max_a: 0.04,
        p_max_w: 0.68,
        spice_card: ".subckt TL072 inp inn vcc vee out\nRin inp inn 1T\nBq vcc vee I=1.4m*min(1,max(0,v(vcc,vee)))\nBgm 0 n2 I=138m*tanh(1.45*v(inp,inn))\nRp n2 0 1Meg\nCp n2 0 10.6n\nBhi nh 0 V=v(vcc)-1.63\nBlo nl 0 V=v(vee)+1.63\nDhi n2 nh DLIM\nDlo nl n2 DLIM\n.model DLIM D(Is=1e-12 N=0.2)\nEout n_int 0 n2 0 1\nRout n_int out 60\n.ends TL072",
    },
    CuratedModel {
        name: "LM7805",
        class: ComponentClass::Regulator,
        summary: "5.0 V · 1.5 A linear voltage regulator (Rout 20 mΩ, Iq 5 mA)",
        keywords: "regulator ldo 5v linear lm7805",
        pins: &["IN", "GND", "OUT"],
        v_max_v: 35.0,
        i_max_a: 1.5,
        p_max_w: 15.0,
        spice_card: ".subckt LM7805 in gnd out\nBin in gnd I=5m*min(1,max(0,v(in,gnd)))+max(0,i(Vs))\nBout n_reg gnd V=min(5.0, max(0, v(in,gnd)-2.0))\nVs n_reg n_out dc 0\nRout n_out out 0.02\n.ends LM7805",
    },
    CuratedModel {
        name: "AMS1117_3V3",
        class: ComponentClass::Regulator,
        summary: "3.3 V · 1.0 A low-dropout linear regulator (Rout 25 mΩ, Iq 5 mA)",
        keywords: "regulator ldo 3.3v 3v3 linear ams1117",
        pins: &["IN", "GND", "OUT"],
        v_max_v: 15.0,
        i_max_a: 1.0,
        p_max_w: 1.2,
        spice_card: ".subckt AMS1117_3V3 in gnd out\nBin in gnd I=5m*min(1,max(0,v(in,gnd)))+max(0,i(Vs))\nBout n_reg gnd V=min(3.3, max(0, v(in,gnd)-1.1))\nVs n_reg n_out dc 0\nRout n_out out 0.025\n.ends AMS1117_3V3",
    },
    CuratedModel {
        name: "LM317",
        class: ComponentClass::Regulator,
        summary: "1.25–37 V · 1.5 A adjustable linear regulator (Vref = 1.25 V)",
        keywords: "regulator ldo adjustable linear lm317 1.25v",
        pins: &["IN", "ADJ", "OUT"],
        v_max_v: 40.0,
        i_max_a: 1.5,
        p_max_w: 15.0,
        spice_card: ".subckt LM317 in adj out\nIadj in adj dc 50u\nRref adj out 10Meg\nBpass in out I=min(1.5, max(0, (min(v(in)-1.75, v(adj)+1.25) - v(out)) / 0.03))\n.ends LM317",
    },
    CuratedModel {
        name: "OPA2134",
        class: ComponentClass::OpAmp,
        summary: "36 V · 8 MHz ultra-low-distortion FET audio Op-Amp (Rout 15 Ω)",
        keywords: "opamp audio fet low distortion 8mhz opa2134",
        pins: &["IN+", "IN-", "VCC", "VEE", "OUT"],
        v_max_v: 36.0,
        i_max_a: 0.035,
        p_max_w: 0.5,
        spice_card: ".subckt OPA2134 inp inn vcc vee out\nRin inp inn 1T\nBq vcc vee I=4m*min(1,max(0,v(vcc,vee)))\nBgm 0 n2 I=119m*tanh(2.52*v(inp,inn))\nRp n2 0 1Meg\nCp n2 0 5.97n\nBhi nh 0 V=v(vcc)-1.33\nBlo nl 0 V=v(vee)+1.33\nDhi n2 nh DLIM\nDlo nl n2 DLIM\n.model DLIM D(Is=1e-12 N=0.2)\nEout n_int 0 n2 0 1\nRout n_int out 15\n.ends OPA2134",
    },
    CuratedModel {
        name: "LM393",
        class: ComponentClass::Comparator,
        summary: "36 V dual open-collector voltage comparator (sink 16 mA)",
        keywords: "comparator open collector lm393 lm311 zero cross",
        pins: &["IN+", "IN-", "VCC", "VEE", "OUT"],
        v_max_v: 36.0,
        i_max_a: 0.016,
        p_max_w: 0.5,
        spice_card: ".subckt LM393 inp inn vcc vee out\nRin inp inn 1Meg\nBq vcc vee I=0.6m*min(1,max(0,v(vcc,vee)))\nBdiff nd 0 V=tanh((v(inp)-v(inn))*2000)\nSsink out vee nd 0 SW_OC\n.model SW_OC sw(vt=0.0 vh=0.05 ron=15 roff=10Meg)\n.ends LM393",
    },
    CuratedModel {
        name: "LM311",
        class: ComponentClass::Comparator,
        summary: "36 V fast open-collector precision comparator (sink 50 mA)",
        keywords: "comparator fast open collector lm311",
        pins: &["IN+", "IN-", "VCC", "VEE", "OUT"],
        v_max_v: 36.0,
        i_max_a: 0.05,
        p_max_w: 0.5,
        spice_card: ".subckt LM311 inp inn vcc vee out\nRin inp inn 2Meg\nBq vcc vee I=3m*min(1,max(0,v(vcc,vee)))\nBdiff nd 0 V=tanh((v(inp)-v(inn))*4000)\nSsink out vee nd 0 SW_OC311\n.model SW_OC311 sw(vt=0.0 vh=0.02 ron=8 roff=10Meg)\n.ends LM311",
    },
    CuratedModel {
        name: "TL431",
        class: ComponentClass::Subcircuit,
        summary: "2.495 V · 100 mA precision programmable shunt reference",
        keywords: "reference shunt zener programmable tl431 2.5v feedback",
        pins: &["REF", "ANODE", "CATHODE"],
        v_max_v: 36.0,
        i_max_a: 0.1,
        p_max_w: 0.7,
        spice_card: ".subckt TL431 ref a k\nRref ref a 10Meg\nBshunt k a I=max(0, (v(ref,a)-2.495)*2.0) * (1/(1+exp(-20*(v(k,a)-1.8))))\nDrev a k D_TL431\n.model D_TL431 D(Is=1e-12 Rs=0.5)\n.ends TL431",
    },
    CuratedModel {
        name: "PC817",
        class: ComponentClass::Subcircuit,
        summary: "5 kV optocoupler (CTR ~100%, LED Vf 1.2 V, Vce_sat 0.2 V)",
        keywords: "optocoupler isolator pc817 feedback phototransistor",
        pins: &["A", "K", "E", "C"],
        v_max_v: 35.0,
        i_max_a: 0.05,
        p_max_w: 0.2,
        spice_card: ".subckt PC817 a k e c\nVled a n_led dc 0\nDled n_led k D_PC817\n.model D_PC817 D(Is=1e-16 N=1.5 Rs=2 Cjo=30p)\nBphot c e I=max(0, i(Vled)) * 1.0 * tanh(max(0, v(c,e))/0.15)\nRce c e 100Meg\n.ends PC817",
    },
    CuratedModel {
        name: "NE555",
        class: ComponentClass::Subcircuit,
        summary: "4.5–16 V classic precision timer IC (astable/monostable/PWM)",
        keywords: "timer 555 ne555 lm555 oscillator pwm astable monostable",
        pins: &["GND", "TRIG", "OUT", "RESET", "CTRL", "THRES", "DISCH", "VCC"],
        v_max_v: 16.0,
        i_max_a: 0.2,
        p_max_w: 0.6,
        spice_card: ".subckt NE555 gnd trig out rst ctrl thres disch vcc\nRdiv1 vcc ctrl 5k\nRdiv2 ctrl n_third 5k\nRdiv3 n_third gnd 5k\nBset n_s 0 V=v(n_third)-v(trig)\nBrst n_r 0 V=max(v(thres)-v(ctrl), 0.7-v(rst,gnd))\nBqdrv n_qd 0 V=(v(n_r)>0 ? 0 : (v(n_s)>0 ? 1 : v(n_q)))\nRql n_qd n_q 100\nCql n_q 0 500p ic=1\nBout n_o gnd V=v(n_q)*max(0, v(vcc,gnd)-1.2)\nRout n_o out 25\nBdisch_ctrl n_dc 0 V=1-v(n_q)\nSdisch disch gnd n_dc 0 SW_555D\n.model SW_555D sw(vt=0.5 vh=0.05 ron=12 roff=10Meg)\n.ends NE555",
    },
    CuratedModel {
        name: "IR2104",
        class: ComponentClass::Subcircuit,
        summary: "600 V half-bridge MOSFET/IGBT gate driver with deadtime",
        keywords: "gate driver half bridge mosfet buck synchronous ir2104",
        pins: &["VCC", "IN", "SD", "COM", "LO", "VS", "HO", "VB"],
        v_max_v: 600.0,
        i_max_a: 0.27,
        p_max_w: 0.625,
        spice_card: ".subckt IR2104 vcc in sd com lo vs ho vb\nRin in com 100k\nRsd sd com 100k\nBen n_en 0 V=(v(sd,com)>1.8 ? 1 : 0)\nBhi_raw n_hr 0 V=(v(in,com)>2.0 ? v(n_en) : 0)\nBlo_raw n_lr 0 V=(v(in,com)<1.2 ? v(n_en) : 0)\nRdt_h n_hr n_hd 1k\nCdt_h n_hd 0 150p\nRdt_l n_lr n_ld 1k\nCdt_l n_ld 0 150p\nBho n_ho vs V=(v(n_hd)>0.65 ? max(0, v(vb,vs)) : 0)\nRho n_ho ho 18\nBlo n_lo com V=(v(n_ld)>0.65 ? max(0, v(vcc,com)) : 0)\nRlo n_lo lo 18\n.ends IR2104",
    },
    // =========================================================================
    // Tier 2: Real XSPICE `digital.cm` Event-Driven Mixed-Signal Logic ICs
    // =========================================================================
    CuratedModel {
        name: "74HC00",
        class: ComponentClass::Subcircuit,
        summary: "CMOS 2-input NAND gate (XSPICE digital.cm, tpd 7 ns, Rout 45 Ω)",
        keywords: "digital logic gate nand 74hc00 74ls00 74hct00 74lvc1g00 cd4011 cmos",
        pins: &["A", "B", "Y"],
        v_max_v: 6.0,
        i_max_a: 0.025,
        p_max_w: 0.5,
        spice_card: ".subckt 74HC00 a b y\na_adc [a b] [da db] adc_hc00\na_gate [da db] dy d_nand_hc00\na_dac [dy] [y_int] dac_hc00\nRout y_int y 45\n.model adc_hc00 adc_bridge(in_low=1.5 in_high=3.5)\n.model d_nand_hc00 d_nand(rise_delay=7n fall_delay=7n)\n.model dac_hc00 dac_bridge(out_low=0.05 out_high=4.95 out_undef=2.5 t_rise=5n t_fall=5n)\n.ends 74HC00",
    },
    CuratedModel {
        name: "74HC02",
        class: ComponentClass::Subcircuit,
        summary: "CMOS 2-input NOR gate (XSPICE digital.cm, tpd 7 ns, Rout 45 Ω)",
        keywords: "digital logic gate nor 74hc02 74ls02 cd4001 cmos",
        pins: &["A", "B", "Y"],
        v_max_v: 6.0,
        i_max_a: 0.025,
        p_max_w: 0.5,
        spice_card: ".subckt 74HC02 a b y\na_adc [a b] [da db] adc_hc02\na_gate [da db] dy d_nor_hc02\na_dac [dy] [y_int] dac_hc02\nRout y_int y 45\n.model adc_hc02 adc_bridge(in_low=1.5 in_high=3.5)\n.model d_nor_hc02 d_nor(rise_delay=7n fall_delay=7n)\n.model dac_hc02 dac_bridge(out_low=0.05 out_high=4.95 out_undef=2.5 t_rise=5n t_fall=5n)\n.ends 74HC02",
    },
    CuratedModel {
        name: "74HC04",
        class: ComponentClass::Subcircuit,
        summary: "CMOS Hex Inverter (XSPICE digital.cm, tpd 6 ns, Rout 45 Ω)",
        keywords: "digital logic inverter not 74hc04 74ls04 cd4069 cmos",
        pins: &["A", "Y"],
        v_max_v: 6.0,
        i_max_a: 0.025,
        p_max_w: 0.5,
        spice_card: ".subckt 74HC04 a y\na_adc [a] [da] adc_hc04\na_gate da dy d_inv_hc04\na_dac [dy] [y_int] dac_hc04\nRout y_int y 45\n.model adc_hc04 adc_bridge(in_low=1.5 in_high=3.5)\n.model d_inv_hc04 d_inverter(rise_delay=6n fall_delay=6n)\n.model dac_hc04 dac_bridge(out_low=0.05 out_high=4.95 out_undef=2.5 t_rise=5n t_fall=5n)\n.ends 74HC04",
    },
    CuratedModel {
        name: "74HC14",
        class: ComponentClass::Subcircuit,
        summary: "CMOS Schmitt-Trigger Inverter (XSPICE digital.cm, Vt- 1.6 V / Vt+ 2.9 V)",
        keywords: "digital logic schmitt trigger inverter hysteresis 74hc14 cd40106 cmos",
        pins: &["A", "Y"],
        v_max_v: 6.0,
        i_max_a: 0.025,
        p_max_w: 0.5,
        spice_card: ".subckt 74HC14 a y\na_adc [a] [da] adc_hc14\na_gate da dy d_inv_hc14\na_dac [dy] [y_int] dac_hc14\nRout y_int y 45\n.model adc_hc14 adc_bridge(in_low=1.6 in_high=2.9)\n.model d_inv_hc14 d_inverter(rise_delay=9n fall_delay=9n)\n.model dac_hc14 dac_bridge(out_low=0.05 out_high=4.95 out_undef=2.5 t_rise=6n t_fall=6n)\n.ends 74HC14",
    },
    CuratedModel {
        name: "74HC08",
        class: ComponentClass::Subcircuit,
        summary: "CMOS 2-input AND gate (XSPICE digital.cm, tpd 7 ns, Rout 45 Ω)",
        keywords: "digital logic gate and 74hc08 74ls08 cd4081 cmos",
        pins: &["A", "B", "Y"],
        v_max_v: 6.0,
        i_max_a: 0.025,
        p_max_w: 0.5,
        spice_card: ".subckt 74HC08 a b y\na_adc [a b] [da db] adc_hc08\na_gate [da db] dy d_and_hc08\na_dac [dy] [y_int] dac_hc08\nRout y_int y 45\n.model adc_hc08 adc_bridge(in_low=1.5 in_high=3.5)\n.model d_and_hc08 d_and(rise_delay=7n fall_delay=7n)\n.model dac_hc08 dac_bridge(out_low=0.05 out_high=4.95 out_undef=2.5 t_rise=5n t_fall=5n)\n.ends 74HC08",
    },
    CuratedModel {
        name: "74HC32",
        class: ComponentClass::Subcircuit,
        summary: "CMOS 2-input OR gate (XSPICE digital.cm, tpd 7 ns, Rout 45 Ω)",
        keywords: "digital logic gate or 74hc32 74ls32 cd4071 cmos",
        pins: &["A", "B", "Y"],
        v_max_v: 6.0,
        i_max_a: 0.025,
        p_max_w: 0.5,
        spice_card: ".subckt 74HC32 a b y\na_adc [a b] [da db] adc_hc32\na_gate [da db] dy d_or_hc32\na_dac [dy] [y_int] dac_hc32\nRout y_int y 45\n.model adc_hc32 adc_bridge(in_low=1.5 in_high=3.5)\n.model d_or_hc32 d_or(rise_delay=7n fall_delay=7n)\n.model dac_hc32 dac_bridge(out_low=0.05 out_high=4.95 out_undef=2.5 t_rise=5n t_fall=5n)\n.ends 74HC32",
    },
    CuratedModel {
        name: "74HC86",
        class: ComponentClass::Subcircuit,
        summary: "CMOS 2-input XOR gate (XSPICE digital.cm, tpd 9 ns, Rout 45 Ω)",
        keywords: "digital logic gate xor 74hc86 74ls86 cd4070 cmos",
        pins: &["A", "B", "Y"],
        v_max_v: 6.0,
        i_max_a: 0.025,
        p_max_w: 0.5,
        spice_card: ".subckt 74HC86 a b y\na_adc [a b] [da db] adc_hc86\na_gate [da db] dy d_xor_hc86\na_dac [dy] [y_int] dac_hc86\nRout y_int y 45\n.model adc_hc86 adc_bridge(in_low=1.5 in_high=3.5)\n.model d_xor_hc86 d_xor(rise_delay=9n fall_delay=9n)\n.model dac_hc86 dac_bridge(out_low=0.05 out_high=4.95 out_undef=2.5 t_rise=5n t_fall=5n)\n.ends 74HC86",
    },
    CuratedModel {
        name: "74HC74",
        class: ComponentClass::Subcircuit,
        summary: "CMOS Positive-Edge D Flip-Flop w/ Set & Reset (XSPICE digital.cm)",
        keywords: "digital logic flipflop dff latch register 74hc74 74ls74 cd4013 cmos",
        pins: &["D", "CLK", "SET", "RST", "Q", "QN"],
        v_max_v: 6.0,
        i_max_a: 0.025,
        p_max_w: 0.5,
        spice_card: ".subckt 74HC74 d clk set_n rst_n q qn\nBset_inv n_set 0 V=max(0, 5.0-v(set_n))\nBrst_inv n_rst 0 V=max(0, 5.0-v(rst_n))\na_adc [d clk n_set n_rst] [dd dclk dset drst] adc_hc74\na_ff dd dclk dset drst dq dqn d_dff_hc74\na_dac [dq dqn] [q_int qn_int] dac_hc74\nRq q_int q 45\nRqn qn_int qn 45\n.model adc_hc74 adc_bridge(in_low=1.5 in_high=3.5)\n.model d_dff_hc74 d_dff(clk_delay=12n set_delay=10n reset_delay=10n ic=0)\n.model dac_hc74 dac_bridge(out_low=0.05 out_high=4.95 out_undef=2.5 t_rise=5n t_fall=5n)\n.ends 74HC74",
    },
];

/// Built-in model for a part number, allowing for package suffixes (`TL072CD` -> `TL072`).
#[must_use]
pub fn find_curated_model(name: &str) -> Option<&'static CuratedModel> {
    curated_model_for_part(name)
}

/// Built-in model with exactly this name, or a pin-compatible equivalent (`CD4011` → `74HC00`).
pub(crate) fn curated_model_named(name: &str) -> Option<&'static CuratedModel> {
    let key = name.trim();
    if let Some(exact) = CURATED_MODELS
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(key))
    {
        return Some(exact);
    }
    let up = key.to_ascii_uppercase();
    let alias = match up.as_str() {
        "74LS00" | "74HCT00" | "74AHC00" | "74LVC1G00" | "CD4011" => Some("74HC00"),
        "74LS02" | "74HCT02" | "74LVC1G02" | "CD4001" => Some("74HC02"),
        "74LS04" | "74HCT04" | "74LVC1G04" | "CD4069" => Some("74HC04"),
        "74LS14" | "74HCT14" | "74LVC1G14" | "CD40106" => Some("74HC14"),
        "74LS08" | "74HCT08" | "74LVC1G08" | "CD4081" => Some("74HC08"),
        "74LS32" | "74HCT32" | "74LVC1G32" | "CD4071" => Some("74HC32"),
        "74LS86" | "74HCT86" | "74LVC1G86" | "CD4070" => Some("74HC86"),
        "74LS74" | "74HCT74" | "74LVC1G74" | "CD4013" => Some("74HC74"),
        "LM555" | "SA555" | "TLC555" | "ICM7555" => Some("NE555"),
        "LM293" | "LM339" => Some("LM393"),
        "LM258" | "LM324" => Some("LM358"),
        "TL071" | "TL074" | "TL082" => Some("TL072"),
        _ => None,
    }?;
    CURATED_MODELS
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(alias))
}

/// Fuzzy spec & MPN search (`"nmos 60v"`, `"schottky 40v"`, `"lm358"`) for the Model Picker (`SRS §3.8`).
#[must_use]
pub fn search_curated_models(query: &str) -> Vec<&'static CuratedModel> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    if tokens.is_empty() {
        return CURATED_MODELS.iter().collect();
    }
    CURATED_MODELS
        .iter()
        .filter(|m| {
            let hay = format!(
                "{} {} {}",
                m.name.to_ascii_lowercase(),
                m.summary.to_ascii_lowercase(),
                m.keywords
            );
            tokens.iter().all(|t| hay.contains(t.as_str()))
        })
        .collect()
}

/// Top-level model or subcircuit parsed from a vendor `.lib`/`.mod`/`.cir` file (`SRS §3.8`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedSpiceModel {
    pub name: String,
    pub is_subckt: bool,
    pub pins: Vec<String>,
    pub header_comments: String,
    pub raw_block: String,
}

/// Extract all top-level `.subckt` and `.model` definitions plus their preceding comment headers
/// from a vendor SPICE library file.
#[must_use]
pub fn parse_vendor_lib(lib_text: &str) -> Vec<ImportedSpiceModel> {
    let mut results = Vec::new();
    let lines: Vec<&str> = lib_text.lines().collect();
    let mut i = 0;
    let mut pending_comments = Vec::new();

    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.starts_with('*') {
            pending_comments.push(trimmed);
            i += 1;
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with(".subckt ") {
            let mut header = trimmed.to_string();
            let mut block = vec![lines[i]];
            i += 1;
            while i < lines.len() && lines[i].trim_start().starts_with('+') {
                block.push(lines[i]);
                if let Some(rest) = lines[i].trim_start().strip_prefix('+') {
                    header.push(' ');
                    header.push_str(rest.trim());
                }
                i += 1;
            }
            let tokens: Vec<&str> = header.split_whitespace().collect();
            let name = tokens.get(1).copied().unwrap_or("SUBCKT").to_string();
            let pins: Vec<String> = tokens
                .iter()
                .skip(2)
                .take_while(|t| !t.eq_ignore_ascii_case("params:") && !t.contains('='))
                .map(|s| s.trim_matches(|c| c == '(' || c == ')').to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let mut depth = 1_usize;
            while i < lines.len() {
                block.push(lines[i]);
                let sub_low = lines[i].trim().to_ascii_lowercase();
                if sub_low.starts_with(".subckt ") {
                    depth += 1;
                } else if sub_low == ".ends" || sub_low.starts_with(".ends ") {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
            results.push(ImportedSpiceModel {
                name,
                is_subckt: true,
                pins,
                header_comments: pending_comments.join("\n"),
                raw_block: block.join("\n"),
            });
            pending_comments.clear();
        } else if lower.starts_with(".model ") {
            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            let name = tokens.get(1).copied().unwrap_or("MODEL").to_string();
            let mut block = vec![lines[i]];
            i += 1;
            while i < lines.len() && lines[i].trim_start().starts_with('+') {
                block.push(lines[i]);
                i += 1;
            }
            results.push(ImportedSpiceModel {
                name,
                is_subckt: false,
                pins: Vec::new(),
                header_comments: pending_comments.join("\n"),
                raw_block: block.join("\n"),
            });
            pending_comments.clear();
        } else {
            if !trimmed.is_empty() {
                pending_comments.clear();
            }
            i += 1;
        }
    }
    results
}
