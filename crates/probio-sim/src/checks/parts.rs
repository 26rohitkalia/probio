//! Parts that belong next to other parts, and values that disagree with each other.

use std::collections::{BTreeMap, BTreeSet};

use probio_core::value::{
    format_engineering, parse_engineering_value, parse_kicad_component_value, ESeries,
};
use probio_core::{NetId, Unit};
use probio_kicad::part_data::{crystal_load, written_ratings};
use probio_kicad::{ComponentClass, SchematicComponent};

use super::power::capacitors_on;
use super::{change, list, volts, Basis, Board, Draft, Grouped, NOTE, RISK};
use crate::capacitors::{CapacitorKind, CapacitorModel};
use crate::deck::resolve_ordered_pin_ids;
use crate::regulators::{is_ground, neighbours, pin_name, pins_of, regulator_output};
use crate::supply_names::named_supplies;

/// What the pins and tracks at a crystal add: from 2 pF on a tight layout to 5 pF.
const STRAY_F: (f64, f64) = (2e-12, 5e-12);

pub(super) fn check(board: &mut Board) {
    decoupling(board);
    crystals(board);
    super::signals::coils(board);
    disagreeing_ratings(board);
    ceramics_at_signals(board);
}

/// Each supply a chip uses needs a capacitor close to it.
fn decoupling(board: &mut Board) {
    let mut users: Grouped<NetId, String> = BTreeMap::new();
    for chip in &board.chips {
        for pin in chip.pins(board.doc).filter(|p| board.is_supply_pin(p)) {
            if let Some(net) = pin.net.filter(|n| !board.bench.contains(n)) {
                let parts = users.entry(net).or_default();
                if !parts.iter().any(|p| p == chip.part) {
                    parts.push(chip.part.to_string());
                }
            }
        }
        if chip.class == ComponentClass::Regulator {
            if let Some(net) =
                regulator_output(board.doc, chip.units[0]).filter(|n| !is_ground(board.doc, *n))
            {
                users.entry(net).or_default();
            }
        }
    }
    let checked = users.len();
    for (net, parts) in users {
        // An open supply pin is reported as that. Chips often have several, one on top of the other.
        let on_net: BTreeSet<_> = board.fitted_pins_on(net).map(|p| p.component.0).collect();
        let is_open = on_net.len() < 2;
        if is_open || capacitors_on(board, net) > 0 {
            continue;
        }
        let Some(reference) = parts.first().cloned().or_else(|| {
            board.fitted_pins_on(net).next().map(|p| {
                board.doc.components[p.component.0 as usize]
                    .reference
                    .clone()
            })
        }) else {
            continue;
        };
        board.report(Draft {
            rule: "decoupling",
            severity: RISK,
            basis: Basis::Calculated,
            reference: &reference,
            headline: format!("No capacitor on {}", board.describe(net)),
            why: if parts.is_empty() {
                "It is the output of a regulator, which needs one to be stable.".to_string()
            } else {
                format!(
                    "It supplies {}. Chips draw transient current that the wiring cannot deliver.",
                    list(&parts)
                )
            },
            fix: "Add 100 nF from it to ground at each chip.".to_string(),
        });
    }
    board.cover("Capacitors on supplies", checked, Vec::new());
}

/// Pins that take a small analog voltage and hardly any current.
const QUIET_PINS: [&str; 5] = ["VREF", "AREF", "REF", "AIN", "ADC_IN"];

/// A ceramic of class II turns vibration into voltage, and its value follows voltage, temperature
/// and age. That matters at references, inputs and filters.
fn ceramics_at_signals(board: &mut Board) {
    let doc = board.doc;
    let supplies: BTreeSet<NetId> = named_supplies(doc).into_iter().map(|(n, _)| n).collect();
    let mut nets: BTreeSet<NetId> = BTreeSet::new();
    for chip in &board.chips {
        for pin in chip.pins(doc) {
            let name = pin_name(pin);
            if QUIET_PINS.iter().any(|q| name.starts_with(q)) {
                nets.extend(pin.net);
            }
        }
        if chip.class == ComponentClass::OpAmp {
            for unit in &chip.units {
                let inputs = resolve_ordered_pin_ids(doc, unit).into_iter().take(2);
                nets.extend(inputs.filter_map(|p| doc.pins.get(p.0 as usize)?.net));
            }
        }
    }
    nets.retain(|n| !is_ground(doc, *n) && !supplies.contains(n));
    let mut found: BTreeMap<&str, (&SchematicComponent, NetId, bool)> = BTreeMap::new();
    let mut checked = BTreeSet::new();
    for net in nets {
        for (c, _) in neighbours(doc, net, ComponentClass::Capacitor) {
            if !board.fitted[c.id.0 as usize] {
                continue;
            }
            checked.insert(c.part.as_str());
            if let Some(m) = CapacitorModel::new(c, None) {
                if m.kind == CapacitorKind::ClassTwo {
                    found
                        .entry(&c.part)
                        .or_insert((c, net, m.dielectric.is_some()));
                }
            }
        }
    }
    if let Some((first, net, _)) = found.values().next() {
        let parts: Vec<&str> = found.keys().copied().collect();
        let stated = found.values().all(|f| f.2);
        let (is, they) = if parts.len() == 1 {
            ("is a class II ceramic", "it")
        } else {
            ("are class II ceramics", "them")
        };
        board.report(Draft {
            rule: "class-two-ceramic",
            severity: NOTE,
            basis: if stated {
                Basis::Calculated
            } else {
                Basis::Assumed
            },
            reference: &first.reference,
            headline: format!("Class II ceramic at {}", board.describe(*net)),
            why: format!(
                "{} {is}{} at a reference or an analog input. Vibration generates a voltage in {they}, and the capacitance changes with voltage, temperature and age. The size of the effect depends on mounting and is not calculated.",
                list(&parts),
                if stated { "" } else { ", going by the value," },
            ),
            fix: "For a precise or low-noise signal, use C0G up to about 100 nF, and film above. Otherwise accept it.".to_string(),
        });
    }
    board.cover("Ceramics at analog signals", checked.len(), Vec::new());
}

fn is_crystal(comp: &SchematicComponent) -> bool {
    let lib = comp.lib_id.to_ascii_uppercase();
    (lib.contains("CRYSTAL") || lib.contains("XTAL")) && !lib.contains("OSCILLATOR")
}

/// A crystal runs at its frequency only with the capacitance it was cut for.
fn crystals(board: &mut Board) {
    let doc = board.doc;
    let mut checked = 0;
    let mut skipped = Vec::new();
    for (i, comp) in doc.components.iter().enumerate() {
        if !board.fitted[i] || !is_crystal(comp) {
            continue;
        }
        let mut ends: Vec<NetId> = pins_of(doc, comp)
            .filter_map(|p| p.net)
            .filter(|n| !is_ground(doc, *n))
            .collect();
        ends.sort_unstable_by_key(|n| n.0);
        ends.dedup();
        let [a, b] = ends[..] else { continue };
        let to_ground = |net| -> f64 {
            neighbours(doc, net, ComponentClass::Capacitor)
                .filter(|(c, far)| board.fitted[c.id.0 as usize] && is_ground(doc, *far))
                .filter_map(|(c, _)| {
                    let text = board
                        .input
                        .edits
                        .get(&c.id)
                        .or(c.short_value.as_ref())
                        .unwrap_or(&c.value);
                    parse_kicad_component_value(text, false).ok()
                })
                .map(|v| v.value)
                .sum()
        };
        let (ca, cb) = (to_ground(a), to_ground(b));
        let farads = |v| format_engineering(v, Unit::Farad);
        if ca <= 0.0 || cb <= 0.0 {
            checked += 1;
            board.report(Draft {
                rule: "crystal-load",
                severity: NOTE,
                basis: Basis::Calculated,
                reference: &comp.reference,
                headline: "No load capacitors".to_string(),
                why:
                    "A crystal needs one from each side to ground, unless the chip has them inside."
                        .to_string(),
                fix: "Check the clock section of the chip's datasheet.".to_string(),
            });
            continue;
        }
        let Some((low, high)) = crystal_load(comp) else {
            skipped.push(format!(
                "{}: its load capacitance is not on the schematic. Set a CL field on it",
                comp.reference
            ));
            continue;
        };
        checked += 1;
        let series = ca * cb / (ca + cb);
        let (least, most) = (series + STRAY_F.0, series + STRAY_F.1);
        // Within a tenth of what it asks for is as good as the parts are.
        if most >= low * 0.9 && least <= high * 1.1 {
            continue;
        }
        let wanted = ESeries::E24.snap(low + high - 6e-12);
        let mut remedy = Vec::new();
        for end in [a, b] {
            let mut caps = neighbours(doc, end, ComponentClass::Capacitor)
                .filter(|(c, far)| board.fitted[c.id.0 as usize] && is_ground(doc, *far));
            if let (Some((cap, _)), None) = (caps.next(), caps.next()) {
                remedy.push(change(&cap.reference, wanted));
            }
        }
        if remedy.len() < 2 {
            remedy.clear(); // several in parallel: which one to change is not ours to say
        }
        board.report_with(Draft {
            rule: "crystal-load",
            severity: RISK,
            basis: Basis::Calculated,
            reference: &comp.reference,
            headline: format!(
                "Loaded with {}, specified for {}",
                farads(series + 3e-12),
                if (high - low).abs() < 1e-15 {
                    farads(low)
                } else {
                    format!("{} to {}", farads(low), farads(high))
                }
            ),
            why: format!(
                "Its capacitors are {} and {} in series, plus about 3 pF of wiring. It will run off frequency and may not start.",
                farads(ca),
                farads(cb)
            ),
            fix: format!("Use about {} on each side.", farads(wanted)),
        }, remedy);
    }
    board.cover("Crystal load capacitors", checked, skipped);
}

/// One capacitor with two voltage ratings: the buyer sees only one of them.
fn disagreeing_ratings(board: &mut Board) {
    let doc = board.doc;
    let mut checked = 0;
    // The same mistake is usually copied from part to part.
    let mut conflicts: Vec<(f64, f64, Vec<&str>)> = Vec::new();
    for (i, comp) in doc.components.iter().enumerate() {
        if board.class[i] != ComponentClass::Capacitor || !board.fitted[i] {
            continue;
        }
        let field = ["Voltage_Rating", "Max_Voltage", "Voltage"]
            .iter()
            .find_map(|f| comp.prop(f))
            .and_then(|v| parse_engineering_value(v).ok())
            .map(|v| v.value);
        let (Some(in_field), Some(in_value)) = (field, written_ratings(comp).volts) else {
            continue;
        };
        checked += 1;
        let same = |a: f64, b: f64| (a - b).abs() < 0.01 * b;
        if same(in_field, in_value) {
            continue;
        }
        match conflicts
            .iter_mut()
            .find(|(v, f, _)| same(*v, in_value) && same(*f, in_field))
        {
            Some((_, _, parts)) => parts.push(&comp.reference),
            None => conflicts.push((in_value, in_field, vec![&comp.reference])),
        }
    }
    for (in_value, in_field, parts) in conflicts {
        board.report(Draft {
            rule: "rating-conflict",
            severity: NOTE,
            basis: Basis::Calculated,
            reference: parts[0],
            headline: format!("Rated both {} and {}", volts(in_value), volts(in_field)),
            why: format!(
                "The value and the voltage field of {} disagree.",
                list(&parts)
            ),
            fix: "Correct the wrong one. The lower value is used until then.".to_string(),
        });
    }
    board.cover("Ratings that agree", checked, Vec::new());
}
