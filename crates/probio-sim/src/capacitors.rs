//! What a capacitor is worth in a circuit: how much is left of it at the voltage across it, and
//! the resistance and inductance inside it.

use probio_kicad::{harvest_ratings, SchematicComponent};
use serde::Serialize;

/// Stored energy per volume at which a ceramic of class II has lost half, in µF·V²/mm³, for the
/// weakest and the best of its kind. See `docs/BOARD_PHYSICS.md` for the parts it is fitted to.
const HALF_LEFT: [f64; 2] = [80.0, 200.0];
const STEEPNESS: f64 = 1.3;
/// Below this a ceramic is usually of class I, which keeps its value.
const CLASS_ONE_FARAD: f64 = 1.05e-9;

/// Case sizes in metric, with their volume in mm³ at the height that the largest values have.
const CASES: &[(&str, &str, f64)] = &[
    ("0201", "0603", 0.6 * 0.3 * 0.3),
    ("0402", "1005", 1.0 * 0.5 * 0.5),
    ("0603", "1608", 1.6 * 0.8 * 0.8),
    ("0805", "2012", 2.0 * 1.25 * 1.25),
    ("1206", "3216", 3.2 * 1.6 * 1.6),
    ("1210", "3225", 3.2 * 2.5 * 2.5),
    ("1812", "4532", 4.5 * 3.2 * 2.5),
    ("2220", "5750", 5.7 * 5.0 * 2.5),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapacitorKind {
    /// C0G and the like, which don't care about voltage.
    ClassOne,
    /// X7R, X5R and the like.
    ClassTwo,
    /// Aluminium, tantalum, polymer.
    Electrolytic,
}

/// A capacitor as the circuit sees it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CapacitorModel {
    pub part: String,
    pub kind: CapacitorKind,
    pub nominal_f: f64,
    /// What may be left of it at the voltage it is at, least and most.
    pub farads: [f64; 2],
    /// Case, such as 0603, if it is known.
    pub case: Option<String>,
    pub ohm: f64,
    /// The resistance is not from the schematic.
    pub ohm_assumed: bool,
}

fn case_of(comp: &SchematicComponent) -> Option<(&'static str, f64)> {
    let name = comp.prop("Footprint").unwrap_or_default();
    let name = name.rsplit(':').next().unwrap_or(name);
    let numbers: Vec<&str> = name
        .split(|c: char| !c.is_ascii_digit())
        .filter(|t| t.len() == 4)
        .collect();
    let is_metric = name.to_ascii_lowercase().contains("metric") && numbers.len() < 2;
    numbers.iter().find_map(|n| {
        CASES
            .iter()
            .find(|(inch, metric, _)| if is_metric { n == metric } else { n == inch })
            .map(|(inch, _, volume)| (*inch, *volume))
    })
}

fn kind_of(comp: &SchematicComponent, farads: f64) -> CapacitorKind {
    let text = [
        "Value",
        "Footprint",
        "Description",
        "Dielectric",
        "Type",
        "MPN",
    ]
    .iter()
    .filter_map(|k| comp.prop(k))
    .chain([comp.value.as_str(), comp.lib_id.as_str()])
    .collect::<Vec<_>>()
    .join(" ")
    .to_ascii_uppercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&["C0G", "COG", "NP0", "NPO"]) {
        CapacitorKind::ClassOne
    } else if has(&["X7R", "X5R", "X6S", "X7S", "X8R", "X7T", "Y5V"]) {
        CapacitorKind::ClassTwo
    } else if has(&["POLARIZED", "CP_", "TANTAL", "ELEC", "POLYMER", "ELKO"]) || farads > 150e-6 {
        CapacitorKind::Electrolytic
    } else if farads < CLASS_ONE_FARAD {
        CapacitorKind::ClassOne
    } else {
        CapacitorKind::ClassTwo
    }
}

/// Share left of a ceramic of class II, least and most, at a voltage.
#[must_use]
pub fn left_at(farads: f64, volume_mm3: f64, volts: f64) -> [f64; 2] {
    let packed = farads * 1e6 * volts * volts / volume_mm3;
    HALF_LEFT.map(|half| 1.0 / (1.0 + (packed / half).powf(STEEPNESS)))
}

/// Usual resistance of a capacitor near where it resonates.
fn usual_ohm(kind: CapacitorKind, farads: f64) -> f64 {
    let uf = farads * 1e6;
    match kind {
        CapacitorKind::Electrolytic => (30.0 / uf).clamp(0.02, 3.0),
        _ => (0.008 * uf.powf(-0.35)).clamp(0.002, 0.3),
    }
}

impl CapacitorModel {
    /// None if its value can't be read.
    #[must_use]
    pub fn new(comp: &SchematicComponent, volts: Option<f64>) -> Option<Self> {
        let nominal = probio_core::value::parse_kicad_component_value(&comp.value, true)
            .ok()
            .map(|v| v.value)
            .filter(|v| v.is_finite() && *v > 1e-14 && *v < 1.0)?;
        let kind = kind_of(comp, nominal);
        let case = case_of(comp);
        let share = match (kind, case, volts) {
            (CapacitorKind::ClassTwo, Some((_, volume)), Some(v)) => left_at(nominal, volume, v),
            _ => [1.0; 2],
        };
        let known = harvest_ratings(comp).esr_ohm.filter(|r| *r > 0.0);
        Some(Self {
            part: comp.part.clone(),
            kind,
            nominal_f: nominal,
            farads: share.map(|s| s * nominal),
            case: case.map(|c| c.0.to_string()),
            ohm: known.unwrap_or_else(|| usual_ohm(kind, nominal)),
            ohm_assumed: known.is_none(),
        })
    }

    /// A ceramic of class II in a 0603 case, for adding one.
    #[must_use]
    pub fn to_add(farads: f64, volts: Option<f64>) -> Self {
        let share = volts.map_or([1.0; 2], |v| left_at(farads, 1.6 * 0.8 * 0.8, v));
        Self {
            part: String::new(),
            kind: CapacitorKind::ClassTwo,
            nominal_f: farads,
            farads: share.map(|s| s * farads),
            case: Some("0603".to_string()),
            ohm: usual_ohm(CapacitorKind::ClassTwo, farads),
            ohm_assumed: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_parts_are_within_the_range() {
        // Farads in µF, volume, volts, and the share left, least and most, by those who measured.
        for (uf, case, volts, [least, most]) in [
            // Murata X7R by Analog Devices, “Temperature and Voltage Variation of Ceramic Capacitors”.
            (4.7, "0805", 12.0, [0.326, 0.326]),
            (4.7, "1206", 12.0, [0.730, 0.730]),
            (4.7, "1210", 12.0, [0.885, 0.885]),
            (4.7, "1812", 12.0, [0.889, 0.889]),
            // 10 µF X7R of three makers, EPCI, “High CV MLCC DC bias and ageing capacitance loss explained”.
            (10.0, "0805", 6.3, [0.35, 0.65]),
            (10.0, "0805", 3.3, [0.68, 0.88]),
        ] {
            let volume = CASES.iter().find(|c| c.0 == case).unwrap().2;
            let [low, high] = left_at(uf * 1e-6, volume, volts);
            println!(
                "{uf} µF {case} at {volts} V: {low:.2} to {high:.2}, published {least} to {most}"
            );
            assert!(
                low < least + 0.07 && high > most - 0.05,
                "{uf} {case} {volts}"
            );
            assert!(high - low < 0.35);
        }
        // Nothing across it, nothing lost.
        assert!(left_at(1e-5, 1.0, 0.0)[0] > 0.999);
    }
}
