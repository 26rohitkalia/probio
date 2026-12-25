//! The net a drawing measures its voltages against.
//!
//! SPICE needs one net at zero volts. KiCad calls it `GND`, but a drawing with isolated sides names its
//! returns after the side (`PRI0`, `SEC_RET`, `BAT_NEG`), and a sheet copied out of a project may have no
//! name on it at all. Any net will do: only differences between voltages mean something.

use std::collections::HashSet;

use crate::schema::ComponentClass;
use crate::schematic::{SchematicComponent, SchematicDocument};

/// Words for a return, as whole words of a net name.
const RETURNS: [&str; 9] = [
    "RET", "RETURN", "RTN", "COM", "COMMON", "0V", "0VDC", "NEG", "GROUND",
];
/// Names that end in a zero because they are counted, not because they are at zero volts.
const COUNTED: [&str; 16] = [
    "BOOT", "GPIO", "LED", "SEL", "ADDR", "ADD", "INT", "IRQ", "OUT", "CLK", "ROW", "COL", "TIM",
    "USART", "RESET", "MODE",
];

/// Mark the returns of `doc`, and choose the net at zero volts if the drawing names none.
pub(crate) fn settle_reference(doc: &mut SchematicDocument) {
    let names: HashSet<String> = doc
        .nets
        .iter()
        .map(|n| n.name.to_ascii_uppercase())
        .collect();
    let by_name: Vec<bool> = doc
        .nets
        .iter()
        .map(|n| is_return_name(&n.name, &names))
        .collect();
    for (net, is_return) in doc.nets.iter_mut().zip(&by_name) {
        net.is_return = *is_return && !net.is_ground;
    }
    if doc.nets.iter().any(|n| n.is_ground) {
        return;
    }

    let mut scores = vec![0_u32; doc.nets.len()];
    let mut joined = vec![0_u32; doc.nets.len()];
    for comp in doc.components.iter().filter(|c| !c.is_power_symbol()) {
        let class = ComponentClass::classify(comp);
        for pin in comp.pins.iter().filter_map(|p| doc.pins.get(p.0 as usize)) {
            let Some(net) = pin.net.map(|n| n.0 as usize) else {
                continue;
            };
            joined[net] += 1;
            if is_ground_pin(&pin.name) || is_low_end(comp, class, &pin.name, &pin.number) {
                scores[net] += 30;
            }
        }
    }
    let best = (0..doc.nets.len())
        .filter(|&i| joined[i] > 0)
        .filter(|&i| by_name[i] || scores[i] > 0 || !is_supply_name(&doc.nets[i].name))
        .max_by_key(|&i| {
            let name = if by_name[i] { 50 } else { 0 };
            // Among equals the first drawn, so that the choice doesn't move as the drawing grows.
            (name + scores[i].min(90) + joined[i].min(40), usize::MAX - i)
        });
    if let Some(best) = best {
        doc.nets[best].is_ground = true;
        doc.nets[best].is_return = false;
        doc.assumed_ground = Some(doc.nets[best].name.clone());
    }
}

fn is_return_name(name: &str, all: &HashSet<String>) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    let words: Vec<&str> = upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let plain = |w: &str| w.trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
    if words
        .iter()
        .any(|w| w.contains("GND") || w.starts_with("VSS") || RETURNS.contains(&plain(w).as_str()))
        || words.contains(&"0V")
        || words.contains(&"0VDC")
    {
        return true;
    }
    // `PRI0`, `ISO0`, `REF0`: a side and its zero. `ROW0` next to `ROW1` is only counted.
    let Some(side) = words.last().and_then(|w| w.strip_suffix('0')) else {
        return false;
    };
    let whole = upper.strip_suffix('0').unwrap_or(&upper);
    side.len() >= 3
        && side.chars().all(|c| c.is_ascii_alphabetic())
        && !COUNTED.contains(&side)
        && !all.contains(&format!("{whole}1"))
}

/// `+5V`, `V33`, `VCC`: a net that is a supply is the last one to call zero volts.
fn is_supply_name(name: &str) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    let last = upper.rsplit('_').next().unwrap_or(&upper);
    let digits = |s: &str| s.starts_with(|c: char| c.is_ascii_digit());
    upper.starts_with('+')
        || matches!(last, "VCC" | "VDD" | "VIN" | "VBUS" | "VBAT" | "VREF")
        || last.strip_prefix('V').is_some_and(digits)
        || (digits(last) && last.contains('V'))
}

fn is_ground_pin(name: &str) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    upper.contains("GND") || upper.starts_with("VSS") || matches!(upper.as_str(), "COM" | "0V")
}

/// The minus end of a source or a battery.
fn is_low_end(comp: &SchematicComponent, class: ComponentClass, name: &str, number: &str) -> bool {
    let sources = matches!(class, ComponentClass::Source)
        || comp.part.starts_with("BT")
        || comp.lib_id.contains(":Battery");
    sources && (name == "-" || (name != "+" && number == "2"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| (*n).to_string()).collect()
    }

    #[test]
    fn knows_a_return_by_its_name() {
        let none = all(&[]);
        for name in [
            "AGND",
            "GNDA",
            "PRI0",
            "ISO0",
            "LOG0",
            "REF0",
            "PRI_RET",
            "RET",
            "RET2",
            "RETURN",
            "BAT_NEG",
            "CT_RET",
            "Supply_RET",
            "VSS",
            "0V",
        ] {
            assert!(is_return_name(name, &none), "{name}");
        }
        for name in [
            "RESET", "RETRY", "COMP", "D0", "IO0", "BOOT0", "GPIO0", "VREF", "LINE", "+10",
            "Net_10", "NEGATE", "V50",
        ] {
            assert!(!is_return_name(name, &none), "{name}");
        }
        assert!(!is_return_name("ZONE0", &all(&["ZONE0", "ZONE1"])));
    }

    #[test]
    fn knows_a_supply_by_its_name() {
        for name in ["+5V", "V33", "VCC", "Supply_V12", "3V3"] {
            assert!(is_supply_name(name), "{name}");
        }
        for name in ["PRI0", "VSENSE", "OUT", "HG"] {
            assert!(!is_supply_name(name), "{name}");
        }
    }
}
