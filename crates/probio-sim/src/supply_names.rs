//! Which nets of a drawing are supplies, and the voltage their names state.
//!
//! KiCad has power symbols for this, but many drawings name a supply with an ordinary label: `V33`,
//! `5V`, `VBUS`. A label can be anything, so it has to be plainer than a symbol to count.

use std::collections::{HashMap, HashSet};

use probio_core::value::parse_engineering_value;
use probio_core::NetId;
use probio_kicad::{is_fitted, ComponentClass, PinKind, SchematicComponent, SchematicDocument};

use crate::deck::power_name_volts;
use crate::regulators::{is_ground, pins_of, stated_volts};

/// `V33` is how a drawing without decimal points writes 3.3 V.
const SHORT_NAMES: [(&str, f64); 14] = [
    ("V09", 0.9),
    ("V11", 1.1),
    ("V12", 12.0),
    ("V15", 15.0),
    ("V18", 1.8),
    ("V24", 24.0),
    ("V25", 2.5),
    ("V28", 2.8),
    ("V33", 3.3),
    ("V36", 36.0),
    ("V48", 48.0),
    ("V5", 5.0),
    ("V9", 9.0),
    ("V10", 10.0),
];

const SUPPLY_WORDS: [&str; 20] = [
    "VCC", "VDD", "VBUS", "VIN", "VBAT", "VM", "VMOT", "VSUP", "VAA", "AVCC", "AVDD", "DVCC",
    "DVDD", "VCCA", "VDDA", "VCCIO", "VDDIO", "VSYS", "V3", "VEE",
];

/// Every supply once, with the voltage its name states, if it states one.
pub(crate) fn named_supplies(doc: &SchematicDocument) -> Vec<(NetId, Option<f64>)> {
    let mut out: Vec<(NetId, Option<f64>)> = Vec::new();
    let mut place: HashMap<NetId, usize> = HashMap::new();
    let mut add = |net: NetId, volts: Option<f64>| {
        if is_ground(doc, net) {
            return;
        }
        let i = *place.entry(net).or_insert_with(|| {
            out.push((net, None));
            out.len() - 1
        });
        out[i].1 = out[i].1.or(volts);
    };
    for comp in &doc.components {
        if comp.is_power_symbol() && !comp.value.is_empty() {
            if let Some(net) = pins_of(doc, comp).next().and_then(|p| p.net) {
                add(net, symbol_volts(&comp.value));
            }
        }
    }

    let labels: Vec<(&str, NetId)> = doc
        .labels
        .iter()
        .chain(doc.sub_sheets.iter().flat_map(|s| &s.labels))
        .filter_map(|l| Some((l.name.as_str(), l.net?)))
        .collect();
    // `V1`, `V2`: these are counted, and so is a `V5` among them.
    let counted = labels.iter().any(|(name, _)| {
        matches!(
            name.to_ascii_uppercase().as_str(),
            "V0" | "V1" | "V2" | "V4"
        )
    });
    let fed: HashSet<NetId> = doc
        .components
        .iter()
        .filter(|c| is_fitted(c) && !c.is_power_symbol() && !c.is_pwr_flag())
        .flat_map(|c| pins_of(doc, c))
        .filter(|p| p.kind == PinKind::PowerIn)
        .filter_map(|p| p.net)
        .collect();
    let mut from_labels: Vec<(NetId, Option<f64>)> = Vec::new();
    for (name, net) in labels {
        if doc.nets[net.0 as usize].is_return {
            continue;
        }
        let upper = name.trim().to_ascii_uppercase();
        let volts = label_volts(&upper, counted)
            .or_else(|| fed.contains(&net).then(|| rail_with_side(&upper)).flatten());
        if volts.is_some() || (SUPPLY_WORDS.contains(&upper.as_str()) && fed.contains(&net)) {
            from_labels.push((net, volts));
        }
    }
    for (net, volts) in from_labels {
        add(net, volts);
    }
    out
}

/// Supplies that get their power from another one of the same voltage, through a ferrite bead, an
/// inductor, a fuse or a few ohms. `driven` are those that something holds already. Of those that
/// only have a name, the one with the most on it feeds the others.
pub(crate) fn fed_by_another(
    doc: &SchematicDocument,
    supplies: &[(NetId, Option<f64>)],
    driven: &HashSet<NetId>,
) -> HashSet<NetId> {
    let volts: HashMap<NetId, f64> = supplies
        .iter()
        .filter_map(|(net, v)| Some((*net, (*v)?)))
        .collect();
    let mut joined: HashMap<NetId, Vec<NetId>> = HashMap::new();
    for comp in &doc.components {
        if !is_fitted(comp) || comp.exclude_from_sim || !passes_power(comp) {
            continue;
        }
        let nets: Vec<NetId> = pins_of(doc, comp).filter_map(|p| p.net).collect();
        let [a, b] = nets[..] else { continue };
        let same =
            matches!((volts.get(&a), volts.get(&b)), (Some(x), Some(y)) if (x - y).abs() < 1e-6);
        if a != b && same {
            joined.entry(a).or_default().push(b);
            joined.entry(b).or_default().push(a);
        }
    }
    let size = |n: &NetId| doc.nets.get(n.0 as usize).map_or(0, |n| n.pins.len());
    let mut starts: Vec<NetId> = joined.keys().copied().collect();
    starts.sort_by_key(|n| (!driven.contains(n), std::cmp::Reverse(size(n)), n.0));
    let mut seen: HashSet<NetId> = starts
        .iter()
        .copied()
        .filter(|n| driven.contains(n))
        .collect();
    let mut fed = HashSet::new();
    for start in starts {
        if !driven.contains(&start) && !seen.insert(start) {
            continue;
        }
        let mut next = vec![start];
        while let Some(net) = next.pop() {
            for &other in &joined[&net] {
                if seen.insert(other) {
                    fed.insert(other);
                    next.push(other);
                }
            }
        }
    }
    fed
}

fn passes_power(comp: &SchematicComponent) -> bool {
    match ComponentClass::classify(comp) {
        ComponentClass::Inductor => true,
        ComponentClass::Resistor => {
            crate::parts::conducts(comp)
                || parse_engineering_value(comp.short_value.as_ref().unwrap_or(&comp.value))
                    .is_ok_and(|v| (0.0..=10.0).contains(&v.value))
        }
        _ => crate::parts::conducts(comp),
    }
}

/// `+3V3`, `-12V`, and with the side it belongs to: `+12V_PRI`, `VCC_1V8`.
fn symbol_volts(name: &str) -> Option<f64> {
    power_name_volts(name)
        .or_else(|| signed_with_side(name))
        .or_else(|| stated_volts(name))
}

fn signed_with_side(name: &str) -> Option<f64> {
    power_name_volts(name.trim().split('_').next()?)
}

/// `VCC3V3`, `VDD1V1`, `AVDD1V8`: the kind of supply and its voltage in one word.
pub(crate) fn prefixed_volts(word: &str) -> Option<f64> {
    const KINDS: [&str; 12] = [
        "VCCIO", "VDDIO", "VCCA", "VDDA", "VBUS", "VSYS", "AVCC", "AVDD", "DVCC", "DVDD", "VCC",
        "VDD",
    ];
    let word = word.to_ascii_uppercase();
    let rest = KINDS.iter().find_map(|k| word.strip_prefix(k))?;
    power_name_volts(&format!("+{rest}"))
}

/// `5V_FB` and `3V3_EN` belong to a supply, but are not at its voltage.
pub(crate) fn is_signal(name: &str) -> bool {
    const SIGNALS: [&str; 34] = [
        "EN", "ENABLE", "PG", "PGOOD", "OK", "FB", "SW", "BOOT", "BST", "SNS", "SENSE", "SS",
        "COMP", "PHASE", "MODE", "ILIM", "ISET", "FSW", "GATE", "VDRV", "DET", "DIV", "ADC", "MON",
        "FAULT", "PEN", "SDA", "SCL", "TX", "RX", "TXD", "RXD", "INT", "RST",
    ];
    let upper = name.trim_start_matches('/').to_ascii_uppercase();
    let words: Vec<&str> = upper.split(['_', '-', '/', ' ']).collect();
    // `VCC5V0_INT` is an internal supply and no interrupt.
    let is_supply = prefixed_volts(words[0]).is_some();
    // `1V1_VIN` is what the converter for 1.1 V is fed with.
    let is_input = words[1..].contains(&"VIN")
        && power_name_volts(&format!("+{}", words[0].trim_start_matches('+'))).is_some();
    is_input
        || words
            .iter()
            .any(|w| SIGNALS.contains(w) && !(is_supply && *w == "INT"))
}

/// `3V3_SYS`, `VREG_1V8`: a label that chips take their power from. The same with `_EN` or `_SDA` is
/// a signal at that voltage.
fn rail_with_side(upper: &str) -> Option<f64> {
    if is_signal(upper) {
        return None;
    }
    stated_volts(upper)
}

fn label_volts(upper: &str, counted: bool) -> Option<f64> {
    if upper.starts_with(['+', '-']) {
        return signed_with_side(upper);
    }
    if upper.starts_with(|c: char| c.is_ascii_digit()) {
        return power_name_volts(&format!("+{upper}"));
    }
    let analog = upper.strip_prefix(['A', 'D']).unwrap_or(upper);
    if let Some(v) = analog
        .strip_prefix('V')
        .filter(|rest| rest.contains('V'))
        .and_then(|rest| power_name_volts(&format!("+{rest}")))
    {
        return Some(v); // V3V3
    }
    if let Some(v) = prefixed_volts(upper) {
        return Some(v);
    }
    SHORT_NAMES
        .iter()
        .find(|(short, _)| *short == analog && !counted)
        .map(|(_, v)| *v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_has_to_be_plain() {
        for (name, volts) in [
            ("V33", 3.3),
            ("AV33", 3.3),
            ("V5", 5.0),
            ("V12", 12.0),
            ("V3V3", 3.3),
            ("5V", 5.0),
            ("3V3", 3.3),
            ("+12V_PRI", 12.0),
            ("-15V", -15.0),
            ("VCC3V3", 3.3),
            ("VDD1V1", 1.1),
            ("AVDD1V8", 1.8),
            ("VCC5V", 5.0),
        ] {
            assert_eq!(label_volts(name, false), Some(volts), "{name}");
        }
        for name in [
            "V1",
            "V3",
            "V248",
            "12V_SENSE",
            "V5_OK",
            "DIV5",
            "VOUT",
            "3",
            "5V_EN",
            "VREF",
            "V",
            "VCC5V0_EN",
            "VCC1",
            "VCCINT",
        ] {
            assert_eq!(label_volts(name, false), None, "{name}");
        }
        assert_eq!(label_volts("V5", true), None);
        for (name, volts) in [
            ("3V3_SYS", Some(3.3)),
            ("VREG_S4A_1V8", Some(1.8)),
            ("VDD_5V_DCDC", Some(5.0)),
            ("5V_EN", None),
            ("I2C10_SDA_3V3", None),
            ("3V3_5V_SELECT", None),
            ("VCC5V0_INT", Some(5.0)),
            ("VCC3V3_EN", None),
            ("3V3_INT", None),
            ("1V1_VIN", None),
            ("1V1_VCC_INT", None),
            ("VIN_12V", Some(12.0)),
            ("12V_IN", Some(12.0)),
        ] {
            assert_eq!(rail_with_side(name), volts, "{name}");
        }
        assert_eq!(symbol_volts("-12V_PRI"), Some(-12.0));
        assert_eq!(symbol_volts("VCC_1V8"), Some(1.8));
        assert_eq!(symbol_volts("VCC"), None);
    }
}
