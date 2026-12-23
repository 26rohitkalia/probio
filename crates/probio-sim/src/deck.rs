//! Sanitized SPICE deck builder from KiCad `SchematicDocument`, Virtual Bench overrides,
//! explicit `Sim.Params` (`ESR`/`DCR`/`Rser`) parasitic expansion, curated model injection,
//! `.kicad_pcb` copper trace parasitics, and warm-worker `.param` binding.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use probio_core::value::parse_engineering_value;
use probio_core::ComponentId;
use probio_kicad::{
    find_curated_model, harvest_ratings, ComponentClass, NetPcbParasitics, SchematicComponent,
    SchematicDocument,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::sanitizer::{sanitize_spice_deck, sanitize_spice_token, SanitizeError, SanitizePolicy};
use crate::{AnalysisKind, FaultMode};

#[derive(Debug, Error)]
pub enum DeckError {
    #[error("security sanitizer rejected deck: {0}")]
    Sanitize(#[from] SanitizeError),
    #[error("schematic has no ground (`0`/`GND`) reference net")]
    MissingGround,
    #[error("component `{0}` has insufficient connected pins for SPICE export")]
    DisconnectedComponent(String),
}

/// AC sweep spacing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcSweepKind {
    Decade,
    Octave,
    Linear,
}

/// Complete typed SPICE analysis directive (`FR-SIM-03`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnalysisConfig {
    OperatingPoint,
    DcSweep {
        source: String,
        start: f64,
        stop: f64,
        step: f64,
    },
    AcSmallSignal {
        sweep: AcSweepKind,
        points: usize,
        f_start_hz: f64,
        f_stop_hz: f64,
    },
    Transient {
        step_s: f64,
        stop_s: f64,
        start_s: f64,
        max_step_s: Option<f64>,
        uic: bool,
    },
    Noise {
        output_node: String,
        input_source: String,
        points_per_dec: usize,
        f_start_hz: f64,
        f_stop_hz: f64,
    },
    TransferFunction {
        output_expr: String,
        input_source: String,
    },
    PoleZero {
        pos_in: String,
        neg_in: String,
        pos_out: String,
        neg_out: String,
        transfer_type: String,
    },
    TempSweep {
        temps_c: Vec<f64>,
    },
}

impl AnalysisConfig {
    #[must_use]
    pub const fn kind(&self) -> AnalysisKind {
        match self {
            Self::OperatingPoint | Self::TempSweep { .. } => AnalysisKind::OperatingPoint,
            Self::DcSweep { .. } => AnalysisKind::DcSweep,
            Self::AcSmallSignal { .. } => AnalysisKind::AcSmallSignal,
            Self::Transient { .. } => AnalysisKind::Transient,
            Self::Noise { .. } => AnalysisKind::Noise,
            Self::TransferFunction { .. } => AnalysisKind::TransferFunction,
            Self::PoleZero { .. } => AnalysisKind::PoleZero,
        }
    }

    /// Format the SPICE dot-card for this analysis.
    #[must_use]
    pub fn to_spice_card(&self) -> String {
        match self {
            Self::OperatingPoint => ".op".to_string(),
            Self::DcSweep {
                source,
                start,
                stop,
                step,
            } => format!(".dc {source} {start:e} {stop:e} {step:e}"),
            Self::AcSmallSignal {
                sweep,
                points,
                f_start_hz,
                f_stop_hz,
            } => {
                let kind = match sweep {
                    AcSweepKind::Decade => "dec",
                    AcSweepKind::Octave => "oct",
                    AcSweepKind::Linear => "lin",
                };
                format!(".ac {kind} {points} {f_start_hz:e} {f_stop_hz:e}")
            }
            Self::Transient {
                step_s,
                stop_s,
                start_s,
                max_step_s,
                uic,
            } => {
                let mut s = format!(".tran {step_s:e} {stop_s:e} {start_s:e}");
                if let Some(mx) = max_step_s {
                    let _ = write!(s, " {mx:e}");
                }
                if *uic {
                    s.push_str(" uic");
                }
                s
            }
            Self::Noise {
                output_node,
                input_source,
                points_per_dec,
                f_start_hz,
                f_stop_hz,
            } => format!(
                ".noise v({output_node}) {input_source} dec {points_per_dec} {f_start_hz:e} {f_stop_hz:e}"
            ),
            Self::TransferFunction {
                output_expr,
                input_source,
            } => format!(".tf {output_expr} {input_source}"),
            Self::PoleZero {
                pos_in,
                neg_in,
                pos_out,
                neg_out,
                transfer_type,
            } => format!(".pz {pos_in} {neg_in} {pos_out} {neg_out} {transfer_type} pz"),
            Self::TempSweep { temps_c } => {
                if let Some(&first) = temps_c.first() {
                    format!(".temp {first:.2}\n.op")
                } else {
                    ".op".to_string()
                }
            }
        }
    }
}

/// Auto-suggest a safe `.tran` timestep (`<= stop / 500`, clamped to `<= 1/(20 * f_max)`).
#[must_use]
pub fn suggest_tran_step(stop_s: f64, highest_signal_freq_hz: Option<f64>) -> f64 {
    let base = (stop_s / 500.0).max(1e-12);
    if let Some(fmax) = highest_signal_freq_hz {
        if fmax > 0.0 && fmax.is_finite() {
            return base.min(1.0 / (20.0 * fmax));
        }
    }
    base
}

/// Non-destructive Virtual Bench overlay (`FR-SIM-05`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum VirtualBenchElement {
    /// Virtual `10 pF // 10 MΩ` oscilloscope probe load on a net.
    ScopeProbeLoad { net_name: String },
    /// Virtual jumper wire shorting two nets via `1 mΩ`.
    Jumper { net_a: String, net_b: String },
    /// Virtual AC loop-gain Tian/Middlebrook probe injected at a net.
    TianLoopProbe { net_name: String },
    /// Non-destructive per-component `OPEN` or `SHORT` fault.
    Fault {
        component: ComponentId,
        mode: FaultMode,
    },
}

/// Deck generation options (value overrides, virtual bench, parasitics, temperature, rescue options).
#[derive(Debug, Clone, Default)]
pub struct DeckOptions {
    pub value_overrides: HashMap<ComponentId, String>,
    pub virtual_bench: Vec<VirtualBenchElement>,
    pub include_pcb_parasitics: bool,
    pub pcb_parasitics: Vec<NetPcbParasitics>,
    pub temp_c: Option<f64>,
    pub gshunt: Option<f64>,
    pub reltol: Option<f64>,
    pub extra_models: Vec<String>,
    pub sanitize_policy: SanitizePolicy,
    /// When true, injects zero-volt SPICE ammeters (`V_AM_<REF>`) in series with pin 1 of every
    /// non-source component so `libngspice` solves exact Kirchhoff branch currents (`#branch`)
    /// for EVERY resistor, capacitor, inductor, diode, BJT, MOSFET, and subcircuit!
    pub inject_ammeters: bool,
}

/// Generated SPICE netlist deck along with warm-worker parameter bindings, ammeter branch map, & net map.
#[derive(Debug, Clone)]
pub struct GeneratedDeck {
    pub spice_deck: String,
    /// Map of component reference -> `.param` identifier (`p_r1`, `p_c1`, ...) for fast `alterparam`.
    pub param_bindings: HashMap<String, String>,
    /// Map of component reference -> exact `libngspice` branch current vector name (`v_am_r1#branch`, `v1#branch`).
    pub ammeter_branches: HashMap<String, String>,
    /// Map of KiCad net name -> normalized SPICE node name.
    pub net_map: HashMap<String, String>,
}

/// Generate a sanitized, ready-to-run SPICE deck from a parsed KiCad `SchematicDocument`.
pub fn build_spice_deck(
    doc: &SchematicDocument,
    analysis: &AnalysisConfig,
    opts: &DeckOptions,
) -> Result<GeneratedDeck, DeckError> {
    let mut net_map: HashMap<String, String> = HashMap::new();
    let mut has_ground = false;
    for net in &doc.nets {
        let sp = if net.is_ground {
            has_ground = true;
            "0".to_string()
        } else {
            sanitize_node_name(&net.name)
        };
        net_map.insert(net.name.clone(), sp);
    }
    if !has_ground && !doc.nets.is_empty() {
        return Err(DeckError::MissingGround);
    }

    let mut faults: HashMap<ComponentId, FaultMode> = HashMap::new();
    for vb in &opts.virtual_bench {
        if let VirtualBenchElement::Fault { component, mode } = vb {
            faults.insert(*component, *mode);
        }
    }

    let mut deck = String::from("* Probio Generated SPICE Deck\n");
    if let Some(t) = opts.temp_c {
        let _ = writeln!(deck, ".temp {t:.2}");
    }
    if opts.gshunt.is_some() || opts.reltol.is_some() {
        deck.push_str(".options");
        if let Some(g) = opts.gshunt {
            let _ = write!(deck, " gshunt={g:e}");
        }
        if let Some(r) = opts.reltol {
            let _ = write!(deck, " reltol={r:e}");
        }
        deck.push('\n');
    }

    let mut param_bindings: HashMap<String, String> = HashMap::new();
    let mut ammeter_branches: HashMap<String, String> = HashMap::new();
    let mut models_needed: BTreeSet<String> = BTreeSet::new();
    let mut param_lines = String::new();
    let mut body_lines = String::new();
    let is_ac_analysis = matches!(analysis, AnalysisConfig::AcSmallSignal { .. });
    let mut ac_excited = false;

    for comp in &doc.components {
        let class = ComponentClass::classify(comp);
        if class == ComponentClass::DnpMechanical {
            continue;
        }
        let fault = faults.get(&comp.id).copied().unwrap_or(FaultMode::Normal);
        let mut nodes = component_pin_nodes(doc, comp, &net_map);
        if nodes.len() < 2 {
            continue;
        }

        let raw_val = opts
            .value_overrides
            .get(&comp.id)
            .map_or(comp.value.as_str(), String::as_str);
        let safe_val = sanitize_spice_token(raw_val)?;
        let safe_ref = sanitize_node_name(&comp.reference);
        let ratings = harvest_ratings(comp);

        match fault {
            FaultMode::Open => {
                // Non-destructive OPEN fault: 1 TOhm resistor across first two terminals keeps matrix non-singular
                let _ = writeln!(
                    body_lines,
                    "R_OPEN_{safe_ref} {} {} 1e12",
                    nodes[0], nodes[1]
                );
                continue;
            }
            FaultMode::Short => {
                let _ = writeln!(
                    body_lines,
                    "R_SHORT_{safe_ref} {} {} 1e-4",
                    nodes[0], nodes[1]
                );
                continue;
            }
            FaultMode::Normal => {}
        }

        // Inject exact 0V Kirchhoff SPICE ammeter in series with pin 0 of every non-source part!
        if opts.inject_ammeters && class != ComponentClass::Source {
            let am_name = format!("V_AM_{safe_ref}");
            let am_node = format!("am_{safe_ref}");
            let _ = writeln!(body_lines, "{am_name} {} {am_node} dc 0", nodes[0]);
            ammeter_branches.insert(
                comp.reference.clone(),
                format!("{}#branch", am_name.to_ascii_lowercase()),
            );
            nodes[0] = am_node;
        }

        match class {
            ComponentClass::Resistor | ComponentClass::Capacitor | ComponentClass::Inductor => {
                let prefix = match class {
                    ComponentClass::Capacitor => 'C',
                    ComponentClass::Inductor => 'L',
                    _ => 'R',
                };
                let elem_name = ensure_prefix(&safe_ref, prefix);
                let num_val = parse_engineering_value(&safe_val).map_or(1.0, |p| p.value);
                let p_name = format!("p_{}", safe_ref.to_ascii_lowercase());
                let _ = writeln!(param_lines, ".param {p_name} = {num_val:e}");
                param_bindings.insert(comp.reference.clone(), p_name.clone());

                // Explicit Sim.Params ESR / DCR / Rser parasitic expansion (`FR-KICAD-07`)
                let series_r = match class {
                    ComponentClass::Capacitor => ratings.esr_ohm.or(ratings.rser_ohm),
                    ComponentClass::Inductor => ratings.dcr_ohm.or(ratings.rser_ohm),
                    _ => None,
                };
                if let Some(r_ser) = series_r.filter(|&r| r > 0.0) {
                    let mid = format!("int_{safe_ref}_ser");
                    let _ = writeln!(body_lines, "{elem_name} {} {mid} {{{p_name}}}", nodes[0]);
                    let _ = writeln!(body_lines, "R_SER_{safe_ref} {mid} {} {r_ser:e}", nodes[1]);
                } else {
                    let _ = writeln!(
                        body_lines,
                        "{elem_name} {} {} {{{p_name}}}",
                        nodes[0], nodes[1]
                    );
                }
            }
            ComponentClass::Source => {
                let is_curr = comp.reference.to_ascii_uppercase().starts_with('I')
                    || comp.lib_id.to_ascii_uppercase().contains("ISOURCE");
                let elem = ensure_prefix(&safe_ref, if is_curr { 'I' } else { 'V' });
                if !is_curr {
                    ammeter_branches.insert(
                        comp.reference.clone(),
                        format!("{}#branch", elem.to_ascii_lowercase()),
                    );
                }
                let sim_params = comp.prop("Sim.Params").unwrap_or("");
                let spec = build_source_spec(
                    &safe_val,
                    sim_params,
                    comp.prop("Sim.Type"),
                    is_ac_analysis && !ac_excited,
                );
                if spec.to_ascii_lowercase().contains("ac ") {
                    ac_excited = true;
                }
                let _ = writeln!(body_lines, "{elem} {} {} {spec}", nodes[0], nodes[1]);
            }
            ComponentClass::Diode | ComponentClass::Zener | ComponentClass::Led => {
                let elem = ensure_prefix(&safe_ref, 'D');
                let model = resolve_model_name(comp, class, &mut models_needed);
                let _ = writeln!(body_lines, "{elem} {} {} {model}", nodes[0], nodes[1]);
            }
            ComponentClass::Bjt => {
                if nodes.len() >= 3 {
                    let elem = ensure_prefix(&safe_ref, 'Q');
                    let model = resolve_model_name(comp, class, &mut models_needed);
                    let _ = writeln!(
                        body_lines,
                        "{elem} {} {} {} {model}",
                        nodes[0], nodes[1], nodes[2]
                    );
                }
            }
            ComponentClass::Mosfet => {
                if nodes.len() >= 3 {
                    let elem = ensure_prefix(&safe_ref, 'M');
                    let model = resolve_model_name(comp, class, &mut models_needed);
                    // 4-terminal MOSFET card: D G S B (bulk tied to source by default for 3-pin FET)
                    let bulk = nodes.get(3).unwrap_or(&nodes[2]);
                    let _ = writeln!(
                        body_lines,
                        "{elem} {} {} {} {bulk} {model}",
                        nodes[0], nodes[1], nodes[2]
                    );
                }
            }
            ComponentClass::Jfet => {
                if nodes.len() >= 3 {
                    let elem = ensure_prefix(&safe_ref, 'J');
                    let model = resolve_model_name(comp, class, &mut models_needed);
                    let _ = writeln!(
                        body_lines,
                        "{elem} {} {} {} {model}",
                        nodes[0], nodes[1], nodes[2]
                    );
                }
            }
            ComponentClass::OpAmp
            | ComponentClass::Comparator
            | ComponentClass::Regulator
            | ComponentClass::Subcircuit => {
                let elem = ensure_prefix(&safe_ref, 'X');
                let model = resolve_model_name(comp, class, &mut models_needed);
                let _ = writeln!(body_lines, "{elem} {} {model}", nodes.join(" "));
            }
            ComponentClass::Switch | ComponentClass::Transformer => {
                let _ = writeln!(body_lines, "R_SW_{safe_ref} {} {} 1e-2", nodes[0], nodes[1]);
            }
            ComponentClass::DnpMechanical => {}
        }
    }

    // Inject Virtual Bench overlays (`FR-SIM-05`)
    for (i, vb) in opts.virtual_bench.iter().enumerate() {
        match vb {
            VirtualBenchElement::ScopeProbeLoad { net_name } => {
                let sp = net_map
                    .get(net_name)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_name));
                let _ = writeln!(body_lines, "R_VPROBE_{i} {sp} 0 10Meg");
                let _ = writeln!(body_lines, "C_VPROBE_{i} {sp} 0 10p");
            }
            VirtualBenchElement::Jumper { net_a, net_b } => {
                let na = net_map
                    .get(net_a)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_a));
                let nb = net_map
                    .get(net_b)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_b));
                let _ = writeln!(body_lines, "R_VJUMP_{i} {na} {nb} 1m");
            }
            VirtualBenchElement::TianLoopProbe { net_name } => {
                let sp = net_map
                    .get(net_name)
                    .cloned()
                    .unwrap_or_else(|| sanitize_node_name(net_name));
                let _ = writeln!(body_lines, "V_TIAN_{i} {sp} {sp}_tian dc 0 ac 1");
                let _ = writeln!(body_lines, "R_TIAN_{i} {sp}_tian {sp} 1u");
            }
            VirtualBenchElement::Fault { .. } => {}
        }
    }

    // Optional `.kicad_pcb` copper parasitic shunt/series annotations (`FR-KICAD-06`)
    if opts.include_pcb_parasitics {
        for (i, p) in opts.pcb_parasitics.iter().enumerate() {
            if let Some(sp) = net_map.get(&p.net_name) {
                if sp != "0" && p.inductance_nh > 0.0 {
                    let _ = writeln!(
                        body_lines,
                        "* PCB parasitic on {}: L={:.2}nH R={:.4}Ohm Z0={:.1}Ohm",
                        p.net_name, p.inductance_nh, p.resistance_ohm, p.approx_z0_ohm
                    );
                    // Model modest trace-to-ground capacitance (~0.1 pF/mm)
                    let c_pf = (p.total_length_mm * 0.1).max(0.1);
                    let _ = writeln!(body_lines, "C_PCB_{i} {sp} 0 {c_pf:.3}p");
                }
            }
        }
    }

    deck.push_str(&param_lines);
    deck.push_str(&body_lines);

    for model_card in &models_needed {
        deck.push_str(model_card);
        deck.push('\n');
    }
    for extra in &opts.extra_models {
        deck.push_str(extra);
        deck.push('\n');
    }

    deck.push_str(&analysis.to_spice_card());
    deck.push_str("\n.end\n");

    let sanitized = sanitize_spice_deck(&deck, &opts.sanitize_policy)?;
    Ok(GeneratedDeck {
        spice_deck: sanitized,
        param_bindings,
        ammeter_branches,
        net_map,
    })
}

fn resolve_model_name(
    comp: &SchematicComponent,
    class: ComponentClass,
    models_needed: &mut BTreeSet<String>,
) -> String {
    let candidate = comp
        .prop("Sim.Name")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&comp.value);
    if let Some(curated) = find_curated_model(candidate) {
        models_needed.insert(curated.spice_card.to_string());
        return curated.name.to_string();
    }
    // Fallback sensible default curated model for common schematic placeholder names (e.g. `NMOS`, `D`)
    let fallback_name = match class {
        ComponentClass::Mosfet => Some("2N7002"),
        ComponentClass::Bjt => Some("2N2222"),
        ComponentClass::Diode => Some("1N4148"),
        ComponentClass::Zener => Some("BZX84C5V1"),
        ComponentClass::Led => Some("LED_GREEN"),
        ComponentClass::Jfet => Some("2N5457"),
        ComponentClass::OpAmp => Some("LM358"),
        ComponentClass::Regulator => Some("LM7805"),
        _ => None,
    };
    if let Some(fb) = fallback_name.and_then(find_curated_model) {
        models_needed.insert(fb.spice_card.to_string());
        return fb.name.to_string();
    }
    sanitize_node_name(candidate)
}

fn component_pin_nodes(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    net_map: &HashMap<String, String>,
) -> Vec<String> {
    // Respect KiCad `Sim.Pins` ordering if provided (e.g., "1=D 2=G 3=S" or "1=+ 2=-")
    let mut ordered_pins: Vec<(usize, &probio_kicad::PlacedPin)> = comp
        .pins
        .iter()
        .filter_map(|pid| doc.pins.get(pid.0 as usize))
        .enumerate()
        .map(|(idx, p)| {
            let num_rank = p.number.parse::<usize>().unwrap_or(idx + 100);
            (num_rank, p)
        })
        .collect();
    ordered_pins.sort_by_key(|(rank, _)| *rank);

    ordered_pins
        .into_iter()
        .map(|(_, pin)| {
            pin.net
                .and_then(|nid| doc.nets.get(nid.0 as usize))
                .and_then(|n| net_map.get(&n.name))
                .cloned()
                .unwrap_or_else(|| {
                    format!("nc_{}_{}", sanitize_node_name(&comp.reference), pin.number)
                })
        })
        .collect()
}

fn build_source_spec(
    val: &str,
    sim_params: &str,
    sim_type: Option<&str>,
    needs_ac_stimulus: bool,
) -> String {
    let v_up = val.to_ascii_uppercase();
    if v_up.starts_with("PULSE") || v_up.starts_with("SIN") || v_up.starts_with("PWL") {
        if needs_ac_stimulus {
            // Bias pulse/signal source at active mid-rail DC + 1 V AC small-signal perturbation
            let dc_bias = extract_pulse_mid_bias(val).unwrap_or(2.5);
            return format!("dc {dc_bias:.3} ac 1");
        }
        return val.to_string();
    }
    if v_up.starts_with("DC ") || v_up.contains("AC ") {
        if needs_ac_stimulus && !v_up.contains("AC ") {
            return format!("{val} ac 1");
        }
        return val.to_string();
    }
    if sim_type.is_some_and(|t| t.eq_ignore_ascii_case("PULSE")) && !sim_params.is_empty() {
        if needs_ac_stimulus {
            return "dc 2.5 ac 1".to_string();
        }
        return format!("PULSE({sim_params})");
    }
    if let Ok(p) = parse_engineering_value(val) {
        if needs_ac_stimulus {
            return format!("dc {:e} ac 1", p.value);
        }
        return format!("dc {:e}", p.value);
    }
    if !sim_params.is_empty() {
        return sim_params.to_string();
    }
    if needs_ac_stimulus {
        "dc 5 ac 1".to_string()
    } else {
        "dc 5".to_string()
    }
}

fn extract_pulse_mid_bias(pulse_str: &str) -> Option<f64> {
    let inner = pulse_str.split('(').nth(1)?.split(')').next()?;
    let nums: Vec<f64> = inner
        .split_whitespace()
        .take(2)
        .filter_map(|t| parse_engineering_value(t).ok().map(|p| p.value))
        .collect();
    if nums.len() == 2 {
        Some((nums[0] + nums[1]) * 0.5)
    } else {
        None
    }
}

fn ensure_prefix(name: &str, prefix: char) -> String {
    if name
        .chars()
        .next()
        .is_some_and(|c| c.eq_ignore_ascii_case(&prefix))
    {
        name.to_string()
    } else {
        format!("{prefix}_{name}")
    }
}

/// Sanitize a KiCad net name into a valid SPICE node identifier (no spaces or special chars).
#[must_use]
pub fn sanitize_node_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "n_unnamed".to_string()
    } else {
        out
    }
}
