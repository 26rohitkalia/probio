//! What a capacitor is worth in a circuit: how much is left of it at the voltage across it, over
//! temperature and after years, and the resistance inside it.

use std::collections::HashMap;
use std::hash::BuildHasher;

use probio_core::{ComponentId, NetId};
use probio_kicad::part_data::written_ratings;
use probio_kicad::{harvest_ratings, ComponentClass, SchematicComponent, SchematicDocument};
use serde::Serialize;

use crate::regulators::{is_ground, pins_of};
use crate::supply_names::named_supplies;

/// Stored energy per volume at which a ceramic of class II has lost half, in µF·V²/mm³, for the
/// weakest and the best of its kind. See `docs/BOARD_PHYSICS.md` for the parts it is fitted to.
const HALF_LEFT: [f64; 2] = [80.0, 200.0];
const STEEPNESS: f64 = 1.3;
/// Below this a ceramic is usually of class I, which keeps its value.
const CLASS_ONE_FARAD: f64 = 1.05e-9;

/// Loss of a ceramic of class II per decade of hours after it was last soldered, without voltage.
const LOSS_PER_DECADE: f64 = 0.02;
/// From one hour to ten years.
const DECADES: f64 = 5.0;
/// The most that four makers' X7R lost over 1000 hours under voltage, on top of what the voltage
/// takes at once. It settles there.
const LOST_UNDER_VOLTAGE: f64 = 0.30;
/// The least share of the rated voltage that this was measured at.
const MEASURED_FROM: f64 = 0.4;

/// What a dielectric may gain and lose over its range of temperature, by the letters of EIA-198.
const CODES: &[(&str, f64, f64)] = &[
    ("X7R", 0.15, 0.15),
    ("X5R", 0.15, 0.15),
    ("X6R", 0.15, 0.15),
    ("X8R", 0.15, 0.15),
    ("X5S", 0.22, 0.22),
    ("X6S", 0.22, 0.22),
    ("X7S", 0.22, 0.22),
    ("X6T", 0.22, 0.33),
    ("X7T", 0.22, 0.33),
    ("X7U", 0.22, 0.56),
    ("Z5U", 0.22, 0.56),
    ("Y5V", 0.22, 0.82),
];
/// Most ceramics are X5R or X7R, which promise the same.
const USUAL_CODE: (&str, f64, f64) = ("", 0.15, 0.15);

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
    /// What may be left of it at the voltage it is at, over temperature and age, least and most.
    pub farads: [f64; 2],
    /// Share left at its voltage when new, at 25 °C.
    pub at_volts: [f64; 2],
    /// Such as X7R, if the schematic says so.
    pub dielectric: Option<&'static str>,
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

fn kind_of(
    comp: &SchematicComponent,
    farads: f64,
) -> (CapacitorKind, Option<(&'static str, f64, f64)>) {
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
    let code = CODES.iter().find(|c| text.contains(c.0)).copied();
    let kind = if has(&["C0G", "COG", "NP0", "NPO"]) {
        CapacitorKind::ClassOne
    } else if code.is_some() {
        CapacitorKind::ClassTwo
    } else if has(&["POLARIZED", "CP_", "TANTAL", "ELEC", "POLYMER", "ELKO"]) || farads > 150e-6 {
        CapacitorKind::Electrolytic
    } else if farads < CLASS_ONE_FARAD {
        CapacitorKind::ClassOne
    } else {
        CapacitorKind::ClassTwo
    };
    (kind, code.filter(|_| kind == CapacitorKind::ClassTwo))
}

/// Share left of a ceramic of class II, least and most, at a voltage.
#[must_use]
pub fn left_at(farads: f64, volume_mm3: f64, volts: f64) -> [f64; 2] {
    let packed = farads * 1e6 * volts * volts / volume_mm3;
    HALF_LEFT.map(|half| 1.0 / (1.0 + (packed / half).powf(STEEPNESS)))
}

/// Share left of a ceramic of class II after ten years, least and most, relative to a new one. The
/// loss under voltage was measured from 40 % of the rated voltage on. Below that it is taken in
/// proportion, and without a rating the most counts.
#[must_use]
pub fn left_after_years(volts: Option<f64>, rated_volts: Option<f64>) -> [f64; 2] {
    let idle = LOSS_PER_DECADE * DECADES;
    let under = match (volts, rated_volts.filter(|r| *r > 0.0)) {
        (Some(v), Some(r)) => (v.abs() / r / MEASURED_FROM).min(1.0),
        (Some(v), None) if v.abs() > 1e-3 => 1.0,
        _ => 0.0,
    };
    [1.0 - (LOST_UNDER_VOLTAGE - idle).mul_add(under, idle), 1.0]
}

/// Usual resistance of a capacitor near where it resonates.
fn usual_ohm(kind: CapacitorKind, farads: f64) -> f64 {
    let uf = farads * 1e6;
    match kind {
        CapacitorKind::Electrolytic => (30.0 / uf).clamp(0.02, 3.0),
        _ => (0.008 * uf.powf(-0.35)).clamp(0.002, 0.3),
    }
}

/// Voltage, temperature and age together. They are multiplied, as if none changed the others.
fn whole_range(
    kind: CapacitorKind,
    code: Option<(&str, f64, f64)>,
    at_volts: [f64; 2],
    aged: [f64; 2],
) -> [f64; 2] {
    if kind != CapacitorKind::ClassTwo {
        return at_volts;
    }
    let (_, gains, loses) = code.unwrap_or(USUAL_CODE);
    [
        at_volts[0] * (1.0 - loses) * aged[0],
        at_volts[1] * (1.0 + gains) * aged[1],
    ]
}

impl CapacitorModel {
    /// The middle of what may be left of it.
    #[must_use]
    pub fn middle(&self) -> f64 {
        (self.farads[0] * self.farads[1]).sqrt()
    }

    /// None if its value can't be read.
    #[must_use]
    pub fn new(comp: &SchematicComponent, volts: Option<f64>) -> Option<Self> {
        let nominal = probio_core::value::parse_kicad_component_value(&comp.value, true)
            .ok()
            .map(|v| v.value)
            .filter(|v| v.is_finite() && *v > 1e-14 && *v < 1.0)?;
        let (kind, code) = kind_of(comp, nominal);
        let case = case_of(comp);
        let share = match (kind, case, volts) {
            (CapacitorKind::ClassTwo, Some((_, volume)), Some(v)) => left_at(nominal, volume, v),
            _ => [1.0; 2],
        };
        let ratings = harvest_ratings(comp);
        let known = ratings.esr_ohm.filter(|r| *r > 0.0);
        let rated = ratings.v_max_v.or_else(|| written_ratings(comp).volts);
        let farads = whole_range(kind, code, share, left_after_years(volts, rated));
        Some(Self {
            part: comp.part.clone(),
            kind,
            nominal_f: nominal,
            farads: farads.map(|s| s * nominal),
            at_volts: share,
            dielectric: code.map(|c| c.0),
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
            farads: whole_range(
                CapacitorKind::ClassTwo,
                None,
                share,
                left_after_years(volts, None),
            )
            .map(|s| s * farads),
            at_volts: share,
            dielectric: None,
            case: Some("0603".to_string()),
            ohm: usual_ohm(CapacitorKind::ClassTwo, farads),
            ohm_assumed: true,
        }
    }
}

/// A ceramic at a supply, with the value that a simulation of the board uses.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AsBuilt {
    pub part: String,
    pub nominal_f: f64,
    pub farads: f64,
}

/// Ceramics of class II between two nets whose voltages the names of the supplies state. The others
/// keep the printed value, because their voltage is not known before the run.
pub(crate) fn as_built<S: BuildHasher>(
    doc: &SchematicDocument,
    edits: &HashMap<ComponentId, String, S>,
) -> Vec<AsBuilt> {
    let mut volts: HashMap<NetId, f64> = named_supplies(doc)
        .into_iter()
        .filter_map(|(net, v)| Some((net, v?)))
        .collect();
    volts.extend(
        doc.nets
            .iter()
            .filter(|n| is_ground(doc, n.id))
            .map(|n| (n.id, 0.0)),
    );
    doc.components
        .iter()
        .filter(|c| ComponentClass::classify(c) == ComponentClass::Capacitor)
        .filter_map(|c| {
            let at: Vec<f64> = pins_of(doc, c)
                .filter_map(|p| volts.get(&p.net?).copied())
                .collect();
            let [a, b] = at[..] else { return None };
            let edited = edits.get(&c.id).map(|value| SchematicComponent {
                value: value.clone(),
                ..c.clone()
            });
            let model = CapacitorModel::new(edited.as_ref().unwrap_or(c), Some((a - b).abs()))?;
            (model.kind == CapacitorKind::ClassTwo).then(|| AsBuilt {
                part: c.part.clone(),
                nominal_f: model.nominal_f,
                farads: model.middle(),
            })
        })
        .collect()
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
        // Vishay, “Time-dependent capacitance drift of X7R MLCCs under exposure to a constant DC
        // bias voltage”: 100 nF 0603 for 50 V of four makers after 1000 hours, read from its curves.
        for (volts, left) in [
            (20.0, [0.95, 0.76, 0.74, 0.705]),
            (50.0, [0.87, 0.85, 0.795, 0.75]),
        ] {
            let [low, high] = left_after_years(Some(volts), Some(50.0));
            assert!(left.iter().all(|l| (low..=high).contains(l)), "{volts} V");
        }
        // Würth Elektronik SN011: 2.5 % (X7R) to 6 % (X5R) after 1000 hours without voltage.
        let [low, _] = left_after_years(None, Some(50.0));
        assert!((low - 0.9).abs() < 1e-9);
        // Nothing across it, nothing lost.
        assert!(left_at(1e-5, 1.0, 0.0)[0] > 0.999);
    }
}
