//! 16-class KiCad component parameter enforcement schema, curated verified SPICE model library
//! with spec-based fuzzy search, and multi-`.subckt`/`.model` vendor `.lib` importer.

use probio_core::value::{is_placeholder, parse_engineering_value};
use probio_core::ComponentId;
use serde::{Deserialize, Serialize};

use crate::schematic::SchematicComponent;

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
    Subcircuit,
    DnpMechanical,
}

impl ComponentClass {
    /// Classify a KiCad schematic symbol from its reference designator, `lib_id`, and `exclude_from_sim`.
    #[must_use]
    pub fn classify(comp: &SchematicComponent) -> Self {
        if comp.exclude_from_sim || comp.is_power_symbol() {
            return Self::DnpMechanical;
        }
        let lib = comp.lib_id.to_ascii_uppercase();
        let rf = comp.reference.to_ascii_uppercase();
        let val = comp.value.to_ascii_uppercase();
        if rf.starts_with("TP")
            || rf.starts_with('H')
            || rf.starts_with('J')
            || rf.starts_with("FID")
            || lib.contains("CONNECTOR")
            || lib.contains("MOUNTING")
            || val == "DNP"
        {
            return Self::DnpMechanical;
        }
        if rf.starts_with('V')
            || rf.starts_with('I')
            || lib.contains("VSOURCE")
            || lib.contains("ISOURCE")
        {
            return Self::Source;
        }
        if rf.starts_with('R') {
            return Self::Resistor;
        }
        if rf.starts_with('C') {
            return Self::Capacitor;
        }
        if rf.starts_with('T') || lib.contains("TRANSF") {
            return Self::Transformer;
        }
        if rf.starts_with('L') {
            return Self::Inductor;
        }
        if rf.starts_with("SW") || lib.contains("SWITCH") {
            return Self::Switch;
        }
        if rf.starts_with('D') {
            if lib.contains("LED") || val.contains("LED") {
                return Self::Led;
            }
            if lib.contains("ZENER") || val.starts_with("BZX") || val.starts_with("1N47") {
                return Self::Zener;
            }
            return Self::Diode;
        }
        if rf.starts_with('M')
            || lib.contains("NMOS")
            || lib.contains("PMOS")
            || lib.contains("MOS")
        {
            return Self::Mosfet;
        }
        if rf.starts_with('Q') {
            if lib.contains("NMOS") || lib.contains("PMOS") || lib.contains("FET") {
                if lib.contains("JFET") {
                    return Self::Jfet;
                }
                return Self::Mosfet;
            }
            if lib.contains("JFET") {
                return Self::Jfet;
            }
            return Self::Bjt;
        }
        if rf.starts_with('U') {
            if lib.contains("COMPARATOR") || val.contains("LM393") || val.contains("LM311") {
                return Self::Comparator;
            }
            if lib.contains("REGULATOR")
                || val.contains("LM78")
                || val.contains("AMS1117")
                || val.contains("LDO")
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
}

/// Audit a schematic's components against the 16-class simulation readiness schema (`FR-PARAM-01..02`).
#[must_use]
pub fn audit_component_parameters(components: &[SchematicComponent]) -> Vec<ParameterIssue> {
    let mut issues = Vec::new();
    for comp in components {
        let class = ComponentClass::classify(comp);
        if class == ComponentClass::DnpMechanical {
            continue;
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
                match parse_engineering_value(&comp.value) {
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
                    Err(e) => {
                        issues.push(ParameterIssue {
                            component: comp.id,
                            reference: comp.reference.clone(),
                            class,
                            field: "Value".to_string(),
                            severity: ParameterSeverity::RequiredBeforeRun,
                            message: format!(
                                "{}: invalid value `{}` ({e})",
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
            let has_explicit_model =
                comp.prop("Sim.Name").is_some() || comp.prop("Sim.Library").is_some();
            let has_curated = find_curated_model(&comp.value).is_some();
            if !has_explicit_model && !has_curated {
                let suggestion = default_model_for_class(class).map(|m| m.name.to_string());
                issues.push(ParameterIssue {
                    component: comp.id,
                    reference: comp.reference.clone(),
                    class,
                    field: "Sim.Name".to_string(),
                    severity: ParameterSeverity::RequiredBeforeRun,
                    message: format!(
                        "{} (`{}`) has no assigned SPICE model in Sim.Name/Sim.Library",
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
    if let Some(tol) = comp.prop("Tolerance") {
        let clean = tol.replace(['±', '%', ' '], "");
        if let Ok(pct) = clean.parse::<f64>() {
            r.tolerance_frac = Some((pct / 100.0).abs());
        }
    }
    if let Some(pw) = comp.prop("Power_Rating") {
        if let Ok(p) = parse_engineering_value(pw) {
            r.p_max_w = Some(p.value);
        }
    }
    if let Some(params) = comp.prop("Sim.Params") {
        for tok in params.split_whitespace() {
            if let Some((k, v)) = tok.split_once('=') {
                if let Ok(parsed) = parse_engineering_value(v) {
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
        summary: "32 V · 1 MHz dual general-purpose Op-Amp",
        keywords: "opamp amplifier 32v 1mhz lm358 single supply",
        pins: &["IN+", "IN-", "VCC", "VEE", "OUT"],
        v_max_v: 32.0,
        i_max_a: 0.04,
        p_max_w: 0.5,
        spice_card: ".subckt LM358 inp inn vcc vee out\nRin inp inn 2Meg\nEgain n1 0 inp inn 100k\nRp n1 n2 1k\nCp n2 0 15.9u\nBout out 0 V=min(v(vcc)-1.2, max(v(vee)+0.05, v(n2)))\n.ends LM358",
    },
    CuratedModel {
        name: "TL072",
        class: ComponentClass::OpAmp,
        summary: "36 V · 3 MHz low-noise JFET Op-Amp",
        keywords: "opamp jfet audio low noise 3mhz tl072",
        pins: &["IN+", "IN-", "VCC", "VEE", "OUT"],
        v_max_v: 36.0,
        i_max_a: 0.04,
        p_max_w: 0.68,
        spice_card: ".subckt TL072 inp inn vcc vee out\nRin inp inn 1T\nEgain n1 0 inp inn 200k\nRp n1 n2 1k\nCp n2 0 5.3u\nBout out 0 V=min(v(vcc)-1.5, max(v(vee)+1.5, v(n2)))\n.ends TL072",
    },
    CuratedModel {
        name: "LM7805",
        class: ComponentClass::Regulator,
        summary: "5.0 V · 1.5 A linear voltage regulator",
        keywords: "regulator ldo 5v linear lm7805",
        pins: &["IN", "GND", "OUT"],
        v_max_v: 35.0,
        i_max_a: 1.5,
        p_max_w: 15.0,
        spice_card: ".subckt LM7805 in gnd out\nBout out gnd V=min(5.0, max(0, v(in,gnd)-2.0))\nRout out gnd 10k\n.ends LM7805",
    },
];

/// Exact or case-insensitive lookup in the curated SPICE model catalog.
#[must_use]
pub fn find_curated_model(name: &str) -> Option<&'static CuratedModel> {
    let key = name.trim();
    CURATED_MODELS
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(key))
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

fn default_model_for_class(class: ComponentClass) -> Option<&'static CuratedModel> {
    CURATED_MODELS.iter().find(|m| m.class == class)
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
            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            let name = tokens.get(1).copied().unwrap_or("SUBCKT").to_string();
            let pins: Vec<String> = tokens
                .iter()
                .skip(2)
                .take_while(|t| !t.contains('='))
                .map(|s| (*s).to_string())
                .collect();
            let mut block = vec![lines[i]];
            i += 1;
            while i < lines.len() {
                block.push(lines[i]);
                if lines[i].trim().to_ascii_lowercase().starts_with(".ends") {
                    i += 1;
                    break;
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
