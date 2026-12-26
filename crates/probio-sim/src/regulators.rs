//! What each voltage regulator is set to make, and whether anything powers it.
//!
//! A supply net can get its voltage from the regulator that feeds it or, when nothing else can say,
//! from its own name (`+3.3V`). Using both at once would hide a wrong regulator behind a perfect
//! supply, so this decides which one it is.

use std::collections::{HashMap, HashSet};

use probio_core::value::parse_kicad_component_value;
use probio_core::{ComponentId, NetId};
use probio_kicad::part_data::{fixed_volts, is_three_pin_adjustable, regulator_reference_volts};
use probio_kicad::{ComponentClass, PlacedPin, SchematicComponent, SchematicDocument};

use crate::deck::power_name_volts;
use crate::supply_names::{named_supplies, prefixed_volts};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegulatorShape {
    /// Drops the voltage and wastes the difference as heat.
    Linear,
    /// Switches through an inductor to a lower voltage.
    StepDown,
    /// Switches through an inductor to a higher voltage.
    StepUp,
}

/// An adjustable regulator and the two resistors that set its output.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedbackDesign {
    pub input: NetId,
    pub ground: Option<NetId>,
    pub output: NetId,
    pub shape: RegulatorShape,
    pub reference_volts: f64,
    /// The two resistors, as their part references and values in ohms. The output is
    /// `reference · (1 + upper / lower)`: `lower` is the one with the reference across it.
    pub upper: (String, f64),
    pub lower: (String, f64),
}

impl FeedbackDesign {
    #[must_use]
    pub fn volts(&self) -> f64 {
        self.reference_volts * (1.0 + self.upper.1 / self.lower.1)
    }

    /// The resistors are inside the chip: `LM2596S-5`.
    #[must_use]
    pub fn is_fixed(&self) -> bool {
        self.upper.0.is_empty()
    }
}

/// The pin's own name in capitals, without the marks KiCad uses for overlines and small letters:
/// `V_{IN}` is `VIN`.
pub(crate) fn pin_name(pin: &PlacedPin) -> String {
    pin.name
        .to_ascii_uppercase()
        .replace("_{", "")
        .replace("^{", "")
        .replace(['~', '{', '}', '*', ' '], "")
}

pub(crate) fn pins_of<'a>(
    doc: &'a SchematicDocument,
    comp: &'a SchematicComponent,
) -> impl Iterator<Item = &'a PlacedPin> {
    comp.pins.iter().filter_map(|p| doc.pins.get(p.0 as usize))
}

pub(crate) fn is_ground(doc: &SchematicDocument, net: NetId) -> bool {
    doc.nets.get(net.0 as usize).is_some_and(|n| n.is_ground)
}

/// Net of the first pin with one of these names.
pub(crate) fn net_of_pin(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    names: &[&str],
) -> Option<NetId> {
    pins_of(doc, comp)
        .find(|p| names.contains(&pin_name(p).as_str()))
        .and_then(|p| p.net)
}

/// Net that a regulator switches: the one with a coil. Some chips have both `SW` and `PHASE`, one of
/// them for the bootstrap capacitor alone.
pub(crate) fn switch_net(doc: &SchematicDocument, comp: &SchematicComponent) -> Option<NetId> {
    let switches = || {
        pins_of(doc, comp)
            .filter(|p| SWITCH.contains(&pin_name(p).as_str()))
            .filter_map(|p| p.net)
    };
    switches()
        .find(|n| {
            neighbours(doc, *n, ComponentClass::Inductor)
                .next()
                .is_some()
        })
        .or_else(|| switches().next())
}

pub(crate) const INPUT: &[&str] = &["VIN", "IN", "VI", "PVIN", "VCC", "VIN1", "+VIN", "VIN+"];
pub(crate) const OUTPUT: &[&str] = &["VOUT", "OUT", "VO", "+VOUT", "VOUT+"];
pub(crate) const GROUND: &[&str] = &["GND", "AGND", "PGND", "VSS", "GND/PAD", "COM"];
pub(crate) const FEEDBACK: &[&str] = &[
    "FB", "VFB", "ADJ", "FBX", "VSENSE", "VSNS", "V_SNS", "V_SENSE", "FEEDBACK",
];
const SWITCH: &[&str] = &["SW", "LX", "PH", "PHASE", "SWITCH", "VSW", "BOOT_SW"];

pub(crate) fn regulator_input(doc: &SchematicDocument, comp: &SchematicComponent) -> Option<NetId> {
    net_of_pin(doc, comp, INPUT)
}

pub(crate) fn regulator_output(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
) -> Option<NetId> {
    net_of_pin(doc, comp, OUTPUT)
}

/// Resistance of a fitted resistor, with the change the user is trying out if there is one.
pub(crate) fn ohms<S: std::hash::BuildHasher>(
    comp: &SchematicComponent,
    edits: &HashMap<ComponentId, String, S>,
) -> Option<f64> {
    let text = edits.get(&comp.id).or(comp.short_value.as_ref());
    parse_kicad_component_value(text.unwrap_or(&comp.value), true)
        .ok()
        .map(|v| v.value)
        .filter(|v| v.is_finite() && *v > 0.0)
}

/// The other net of a two-pin part on `net`.
pub(crate) fn far_side(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    net: NetId,
) -> Option<NetId> {
    let nets: Vec<NetId> = pins_of(doc, comp).filter_map(|p| p.net).collect();
    match nets[..] {
        [a, b] if a == net && b != net => Some(b),
        [a, b] if b == net && a != net => Some(a),
        _ => None,
    }
}

/// Fitted parts of one kind on a net, each with the net on its other side.
pub(crate) fn neighbours(
    doc: &SchematicDocument,
    net: NetId,
    class: ComponentClass,
) -> impl Iterator<Item = (&SchematicComponent, NetId)> + '_ {
    doc.nets
        .get(net.0 as usize)
        .into_iter()
        .flat_map(|n| n.pins.iter())
        .filter_map(|p| doc.pins.get(p.0 as usize))
        .filter_map(|p| doc.components.get(p.component.0 as usize))
        .filter(move |c| ComponentClass::classify(c) == class)
        .filter_map(move |c| far_side(doc, c, net).map(|n| (c, n)))
}

/// Read an adjustable regulator's setting from its feedback resistors. None unless every piece is
/// there and unambiguous.
#[must_use]
pub fn feedback_design<S: std::hash::BuildHasher>(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    edits: &HashMap<ComponentId, String, S>,
) -> Option<FeedbackDesign> {
    let feedback = net_of_pin(doc, comp, FEEDBACK).filter(|n| !is_ground(doc, *n))?;
    let input = regulator_input(doc, comp)?;
    if let Some(design) = fixed_step_down(doc, comp, feedback, input) {
        return Some(design);
    }
    let reference_volts = regulator_reference_volts(comp)?;
    let resistors: Vec<(&SchematicComponent, NetId, f64)> =
        neighbours(doc, feedback, ComponentClass::Resistor)
            .filter_map(|(r, far)| Some((r, far, ohms(r, edits)?)))
            .collect();
    let [a, b] = resistors[..] else { return None };
    let (to_ground, to_output) = match (is_ground(doc, a.1), is_ground(doc, b.1)) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => return None,
    };
    let output = to_output.1;
    if output == input {
        return None;
    }
    let side = |r: (&SchematicComponent, NetId, f64)| (r.0.reference.clone(), r.2);
    let three_pin = is_three_pin_adjustable(comp);
    let (upper, lower) = if three_pin {
        (side(to_ground), side(to_output))
    } else {
        (side(to_output), side(to_ground))
    };
    let shape = if let Some(switch) = switch_net(doc, comp) {
        let coils: Vec<NetId> = neighbours(doc, switch, ComponentClass::Inductor)
            .map(|(_, far)| far)
            .collect();
        if coils.contains(&output) {
            RegulatorShape::StepDown
        } else if coils.contains(&input) {
            RegulatorShape::StepUp
        } else {
            return None;
        }
    } else if net_of_pin(doc, comp, OUTPUT) == Some(output) {
        RegulatorShape::Linear
    } else {
        return None;
    };
    Some(FeedbackDesign {
        input,
        ground: net_of_pin(doc, comp, GROUND),
        output,
        shape,
        reference_volts,
        upper,
        lower,
    })
}

/// A switching regulator for one voltage, which feels its output directly behind the coil.
fn fixed_step_down(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    output: NetId,
    input: NetId,
) -> Option<FeedbackDesign> {
    let (volts, _) = fixed_volts(comp)?;
    let switch = switch_net(doc, comp).or_else(|| net_of_pin(doc, comp, OUTPUT))?;
    (switch != output
        && input != output
        && neighbours(doc, switch, ComponentClass::Inductor).any(|(_, far)| far == output))
    .then(|| FeedbackDesign {
        input,
        ground: net_of_pin(doc, comp, GROUND),
        output,
        shape: RegulatorShape::StepDown,
        reference_volts: volts,
        upper: (String::new(), 0.0),
        lower: (String::new(), 1.0),
    })
}

/// Where a regulator's output goes: the feedback design knows, otherwise its output pin.
fn output_net(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    design: Option<&FeedbackDesign>,
) -> Option<NetId> {
    design
        .map(|d| d.output)
        .or_else(|| regulator_output(doc, comp))
}

/// How the regulators take part in one simulation.
#[derive(Debug, Default)]
pub(crate) struct RegulatorPlan {
    pub designs: HashMap<ComponentId, FeedbackDesign>,
    /// Regulators with nothing feeding their input. If their output has a voltage in its name, it
    /// keeps that without them.
    pub unpowered: HashMap<ComponentId, Option<NetId>>,
    /// Nets a powered regulator feeds. Their names do not set their voltage.
    pub fed: HashSet<NetId>,
}

/// Nets that direct current can reach from `seeds` without crossing a large resistor.
fn reach(doc: &SchematicDocument, seeds: &HashSet<NetId>) -> HashSet<NetId> {
    let mut seen = seeds.clone();
    let mut todo: Vec<NetId> = seeds.iter().copied().collect();
    while let Some(net) = todo.pop() {
        let Some(n) = doc.nets.get(net.0 as usize) else {
            continue;
        };
        for pin in n.pins.iter().filter_map(|p| doc.pins.get(p.0 as usize)) {
            let Some(comp) = doc.components.get(pin.component.0 as usize) else {
                continue;
            };
            let through: Vec<NetId> = match ComponentClass::classify(comp) {
                _ if crate::parts::conducts(comp) => {
                    pins_of(doc, comp).filter_map(|p| p.net).collect()
                }
                ComponentClass::Resistor
                    if ohms(comp, &HashMap::<ComponentId, String>::new())
                        .is_some_and(|r| r <= 100.0) =>
                {
                    pins_of(doc, comp).filter_map(|p| p.net).collect()
                }
                ComponentClass::Inductor
                | ComponentClass::Diode
                | ComponentClass::Switch
                | ComponentClass::Transformer => pins_of(doc, comp).filter_map(|p| p.net).collect(),
                ComponentClass::Mosfet | ComponentClass::Bjt | ComponentClass::Jfet => {
                    let ordered = crate::deck::resolve_ordered_pin_ids(doc, comp);
                    let ends: Vec<NetId> = [0, 2]
                        .iter()
                        .filter_map(|&i| ordered.get(i))
                        .filter_map(|p| doc.pins.get(p.0 as usize)?.net)
                        .collect();
                    if ends.contains(&net) {
                        ends
                    } else {
                        Vec::new()
                    }
                }
                _ => Vec::new(),
            };
            for next in through {
                if !is_ground(doc, next) && seen.insert(next) {
                    todo.push(next);
                }
            }
        }
    }
    seen
}

/// `driven` are the nets a source or the user already holds at a voltage. `has_model` says whether
/// a regulator can be simulated without its feedback design.
pub(crate) fn plan(
    doc: &SchematicDocument,
    edits: &HashMap<ComponentId, String>,
    driven: &HashSet<NetId>,
    has_model: impl Fn(&SchematicComponent) -> bool,
) -> RegulatorPlan {
    let mut out = RegulatorPlan::default();
    // Each regulator that can be simulated, with its input and output net.
    let mut waiting: Vec<(ComponentId, NetId, NetId)> = Vec::new();
    for comp in &doc.components {
        if ComponentClass::classify(comp) != ComponentClass::Regulator {
            continue;
        }
        let design = feedback_design(doc, comp, edits);
        // A model of the part itself comes first, but those for fixed voltages are linear ones.
        let modelled = !design.as_ref().is_some_and(FeedbackDesign::is_fixed) && has_model(comp);
        let design = design.filter(|_| !modelled);
        if !modelled && design.is_none() {
            continue;
        }
        if let (Some(i), Some(o)) = (
            regulator_input(doc, comp),
            output_net(doc, comp, design.as_ref()),
        ) {
            if i != o && !is_ground(doc, o) && !driven.contains(&o) {
                waiting.push((comp.id, i, o));
            }
        }
        if let Some(d) = design {
            out.designs.insert(comp.id, d);
        }
    }
    if waiting.is_empty() {
        return out;
    }

    let mut named: Vec<NetId> = named_supplies(doc)
        .into_iter()
        .filter(|(_, volts)| volts.is_some())
        .map(|(net, _)| net)
        .collect();
    named.sort_unstable_by_key(|n| n.0);

    let mut live = driven.clone();
    live.extend(
        named
            .iter()
            .filter(|n| !waiting.iter().any(|(_, _, o)| o == *n)),
    );
    loop {
        live = reach(doc, &live);
        let before = waiting.len();
        waiting.retain(|&(_, input, output)| {
            let powered = live.contains(&input);
            if powered {
                live.insert(output);
                out.fed.insert(output);
            }
            !powered
        });
        if waiting.is_empty() {
            break;
        }
        if waiting.len() < before {
            continue;
        }
        // Nothing reaches the rest. Their named outputs keep the voltage in the name, which may in
        // turn power others.
        let Some(k) = waiting
            .iter()
            .position(|(_, _, o)| named.contains(o) && !out.fed.contains(o))
        else {
            // An ideal regulator without an input would short its output to ground. A model of the
            // part itself knows what to do.
            waiting.retain(|(id, _, _)| out.designs.contains_key(id));
            out.unpowered
                .extend(waiting.iter().map(|&(id, _, _)| (id, None)));
            break;
        };
        let (id, _, output) = waiting.remove(k);
        out.unpowered.insert(id, Some(output));
        live.insert(output);
    }
    out
}

/// Behaviour of a regulator set by resistors, averaged over its switching. `ratio` is the text of
/// `upper / lower`, which may name `.param`s so that a changed resistor takes effect at once.
pub(crate) fn design_card(
    design: &FeedbackDesign,
    safe_ref: &str,
    [input, ground, output]: [&str; 3],
    ratio: &str,
) -> String {
    let volts = format!("{:e}*(1+{ratio})", design.reference_volts);
    let supply = format!("v({input},{ground})");
    // What the output can reach at this input voltage, and the current that takes from the input.
    let (most, drawn) = match design.shape {
        RegulatorShape::Linear => (
            format!("{supply}-1.1"),
            format!("max(0,i(V_REG_{safe_ref}))"),
        ),
        RegulatorShape::StepDown | RegulatorShape::StepUp => (
            if design.shape == RegulatorShape::StepDown {
                format!("0.97*{supply}")
            } else {
                format!("5*({supply}-0.5)")
            },
            format!(
                "max(0,v(int_reg_{safe_ref},{ground})*i(V_REG_{safe_ref}))/(0.9*max({supply},0.5))"
            ),
        ),
    };
    format!(
        "B_REG_{safe_ref} int_reg_{safe_ref} {ground} V=min({volts},max(0,{most}))\n\
         R_REG_{safe_ref} int_reg_{safe_ref} int_regs_{safe_ref} 0.02\n\
         V_REG_{safe_ref} int_regs_{safe_ref} {output} dc 0\n\
         B_REGI_{safe_ref} {input} {ground} I={drawn}\n"
    )
}

/// The voltage a supply's name states, with or without a sign: `+3V3`, `5V_USB`, `VCC_1V8`, `VCC3V3`.
#[must_use]
pub fn stated_volts(net: &str) -> Option<f64> {
    if let Some(v) = power_name_volts(net) {
        return Some(v);
    }
    let name = net.trim_start_matches('/').to_ascii_uppercase();
    if name.starts_with('-') {
        return None;
    }
    let mut found = name.split(['_', '/', ' ', '-']).filter_map(|word| {
        power_name_volts(&format!("+{}", word.trim_start_matches('+')))
            .or_else(|| prefixed_volts(word))
    });
    let first = found.next()?;
    // `3V3_5V_SELECT` states no voltage.
    found.next().is_none().then_some(first)
}
