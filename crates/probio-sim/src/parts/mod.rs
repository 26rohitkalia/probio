//! Parts described by what they do instead of by a manufacturer's model: relays, driver chips, logic,
//! motors, bridges. Each is built from the names KiCad gives its pins, so any symbol with the same
//! names works.
//!
//! What a part does not do here is said in its note. A part whose pins can't be told apart is not
//! guessed at: `place` returns None and it is left out by name.

mod drivers;
mod everyday;
mod logic;

use std::collections::HashMap;
use std::fmt::Write as _;

use probio_core::NetId;
use probio_kicad::{PinKind, PlacedPin, SchematicComponent, SchematicDocument};

use crate::deck::sanitize_node_name;

/// A pin with the node it is on.
#[derive(Debug, Clone)]
pub(crate) struct Pin {
    /// In capitals, without KiCad's marks for overlines and subscripts.
    pub name: String,
    pub number: String,
    pub node: String,
    pub net: Option<NetId>,
    pub kind: PinKind,
    /// Drawn with a line over its name: it acts when it is low.
    pub low: bool,
}

/// How a part goes into the circuit.
#[derive(Debug, Clone, Default)]
pub(crate) struct Placed {
    /// Its SPICE lines.
    pub text: String,
    /// What to know about them.
    pub note: Option<String>,
    /// Models its lines name, which other parts may need too.
    pub models: Vec<String>,
    /// The source its current can be read from.
    pub ammeter: Option<String>,
}

/// Collects the SPICE lines of one part under names of its own.
pub(crate) struct Lines<'a> {
    pub reference: &'a str,
    pub text: String,
    count: usize,
}

impl<'a> Lines<'a> {
    pub fn new(reference: &'a str) -> Self {
        Self {
            reference,
            text: String::new(),
            count: 0,
        }
    }

    /// A node inside the part. Its name marks it as not worth showing.
    pub fn inner(&self, name: &str) -> String {
        format!("int_{}_{name}", self.reference)
    }

    /// One element of the kind its first letter says.
    pub fn add(&mut self, letter: char, rest: &str) -> String {
        self.count += 1;
        let name = format!("{letter}_{}_{}", self.reference, self.count);
        let _ = writeln!(self.text, "{name} {rest}");
        name
    }

    pub fn resistor(&mut self, a: &str, b: &str, ohms: f64) {
        self.add('R', &format!("{a} {b} {ohms:e}"));
    }

    /// A diode with about the drop of a silicon rectifier.
    pub fn diode(&mut self, anode: &str, cathode: &str) {
        let model = format!("D_{}", self.reference);
        self.add('D', &format!("{anode} {cathode} {model}"));
        let card = format!(".model {model} D(Is=1e-9 N=1.8 Rs=0.05 Cjo=20p)\n");
        if !self.text.contains(&card) {
            self.text.push_str(&card);
        }
    }

    /// Joins two nodes through something its current can be read from.
    pub fn sensed_resistor(&mut self, a: &str, b: &str, ohms: f64) -> String {
        let middle = self.inner("sense");
        let name = self.add('V', &format!("{a} {middle} dc 0"));
        self.resistor(&middle, b, ohms);
        name
    }

    pub fn done(self, note: Option<String>) -> Placed {
        Placed {
            text: self.text,
            note,
            ..Placed::default()
        }
    }
}

/// 1 where a voltage is above a level, 0 where it is below, without a corner the solver trips over.
pub(crate) fn above(volts: &str, level: &str, sharpness: f64) -> String {
    format!("(0.5+0.5*tanh({sharpness}*({volts}-({level}))))")
}

pub(crate) fn clean_name(raw: &str) -> String {
    raw.to_ascii_uppercase()
        .replace(['~', '{', '}', '*', ' ', '_'], "")
}

pub(crate) fn pins(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    net_map: &HashMap<String, String>,
) -> Vec<Pin> {
    comp.pins
        .iter()
        .filter_map(|p| doc.pins.get(p.0 as usize))
        .map(|p| Pin {
            name: clean_name(&p.name),
            number: p.number.clone(),
            node: node_of(doc, comp, p, net_map),
            net: p.net,
            kind: p.kind,
            low: p.name.starts_with("~{") || p.name.starts_with('~') && p.name.len() > 1,
        })
        .collect()
}

fn node_of(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    pin: &PlacedPin,
    net_map: &HashMap<String, String>,
) -> String {
    pin.net
        .and_then(|n| doc.nets.get(n.0 as usize))
        .and_then(|n| net_map.get(&n.name))
        .cloned()
        .unwrap_or_else(|| format!("nc_{}_{}", sanitize_node_name(&comp.reference), pin.number))
}

/// The pins of the whole chip, also those drawn as another unit, such as its supply.
pub(crate) fn pins_of_chip(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    net_map: &HashMap<String, String>,
) -> Vec<Pin> {
    doc.units_of(comp.id)
        .into_iter()
        .filter_map(|id| doc.components.get(id.0 as usize))
        .flat_map(|c| pins(doc, c, net_map))
        .collect()
}

pub(crate) fn find<'a>(pins: &'a [Pin], names: &[&str]) -> Option<&'a Pin> {
    names
        .iter()
        .find_map(|n| pins.iter().find(|p| p.name == *n))
}

pub(crate) fn node<'a>(pins: &'a [Pin], names: &[&str]) -> Option<&'a str> {
    find(pins, names).map(|p| p.node.as_str())
}

/// The part as one of these, if it is one and its pins are what is expected.
pub(crate) fn place(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    net_map: &HashMap<String, String>,
    safe_ref: &str,
) -> Option<Placed> {
    // The user's own model comes first.
    if ["Sim.Device", "Sim.Library", "Sim.Name", "Spice_Primitive"]
        .iter()
        .any(|k| comp.prop(k).is_some_and(|v| !v.trim().is_empty()))
    {
        return None;
    }
    let own = pins(doc, comp, net_map);
    everyday::place(comp, &own, safe_ref)
        .or_else(|| drivers::place(comp, &own, safe_ref))
        .or_else(|| logic::place(comp, &own, &pins_of_chip(doc, comp, net_map), safe_ref))
}

/// Nets that a part on the board gets its power from outside for: the supply pin of a USB connector,
/// the supply outputs of an Arduino or a Pico that is plugged in. With the voltage and the part.
pub(crate) fn fed_from_outside(doc: &SchematicDocument) -> Vec<(NetId, f64, &str)> {
    let mut out: Vec<(NetId, f64, &str)> = Vec::new();
    for comp in &doc.components {
        if comp.dnp || comp.exclude_from_sim {
            continue;
        }
        let (library, symbol) = comp.lib_id.split_once(':').unwrap_or(("", &comp.lib_id));
        let connector = library.starts_with("Connector")
            || ["J", "P", "X", "CN", "CON", "USB"].contains(
                &comp
                    .reference
                    .trim_end_matches(|c: char| c.is_ascii_digit() || c == '?'),
            );
        // The large socket of a computer or charger gives power to what is plugged in.
        let host = ["USB_A", "USB3_A"].iter().any(|s| symbol.starts_with(s));
        let module = library == "MCU_Module" || symbol.contains("DevKit");
        for pin in comp.pins.iter().filter_map(|p| doc.pins.get(p.0 as usize)) {
            let Some(net) = pin.net else { continue };
            let name = clean_name(&pin.name);
            let volts = match name.trim_start_matches('+') {
                "VBUS" if (connector && !host) || (module && pin.kind == PinKind::PowerOut) => 5.0,
                "5V" | "VUSB/5V" if module && pin.kind == PinKind::PowerOut => 5.0,
                "3V3" | "3.3V" | "3V" if module && pin.kind == PinKind::PowerOut => 3.3,
                _ => continue,
            };
            let ground = doc.nets.get(net.0 as usize).map_or(true, |n| n.is_ground);
            if !ground && out.iter().all(|(n, ..)| *n != net) {
                out.push((net, volts, comp.reference.as_str()));
            }
        }
    }
    out
}

/// All pins of the part are one net for direct current, as those of a fuse are.
pub(crate) fn conducts(comp: &SchematicComponent) -> bool {
    everyday::is_net_tie(comp) || everyday::is_fuse(comp)
}

pub(crate) use everyday::{resistor_pairs, switch_pairs};
