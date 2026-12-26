//! What parts can take and what regulators aim for: the facts a circuit check needs that are in
//! datasheets, not in the schematic.
//!
//! The regulator table is based on the one in kicad-happy (<https://github.com/aklofas/kicad-happy>,
//! Copyright (c) 2025 Andrew Klofas, MIT License; see `NOTICE`), without its catch-all entries for
//! whole families: a missing value is better than a wrong one.

use probio_core::value::parse_engineering_value;

use crate::library::described_output_volts;
use crate::model_match::regulator_volts;
use crate::schematic::SchematicComponent;

/// Start of the part number, and the voltage the regulator holds its feedback pin at.
const REGULATOR_REFERENCES: &[(&str, f64)] = &[
    ("AMS1085", 1.25),
    ("AMS1117", 1.25),
    ("AP2112", 0.8),
    ("AP3015A", 1.23),
    ("AP632", 0.8),
    ("AP633", 0.8),
    ("AP7335", 0.8),
    ("AP7362", 0.6),
    ("AP7363", 0.6),
    ("AP7365", 0.8),
    ("AP7366", 0.8),
    ("ISL850", 0.8),
    ("ISL854", 0.6),
    ("LD1117", 1.25),
    ("LM1117", 1.25),
    ("LM22676", 1.285),
    ("LM2585", 1.23),
    ("LM2594", 1.23),
    ("LM2595", 1.23),
    ("LM2596", 1.23),
    ("LM2731", 1.23),
    ("LM27313", 1.23),
    ("LM317", 1.25),
    ("LM337", 1.25),
    ("LM338", 1.24),
    ("LM350", 1.25),
    ("LM5122", 1.2),
    ("LM61495", 1.0),
    ("LMR336", 1.0),
    ("LMR33640", 1.0),
    ("LMR338", 1.0),
    ("LMR380", 1.0),
    ("LMR50410", 1.0),
    ("LMR51410", 0.6),
    ("LMR51420", 0.6),
    ("LMR51430", 0.6),
    ("LMR51440", 0.8),
    ("LMR51460", 0.8),
    ("LMR51606", 0.8),
    ("LMR51610", 0.8),
    ("LMR51625", 0.8),
    ("LMR51635", 0.8),
    ("LMZ236", 0.795),
    ("LT8606", 0.778),
    ("LT8607", 0.778),
    ("LT8608", 0.778),
    ("LT8608S", 0.774),
    ("LT8609", 0.782),
    ("LT8609S", 0.774),
    ("LT8610", 0.97),
    ("LT8614", 0.97),
    ("LT8620", 0.97),
    ("LT8640", 0.97),
    ("LT8710", 1.213),
    ("LTC3558", 0.8),
    ("LTC3610", 0.6),
    ("LTC3620", 0.6),
    ("LTM46", 0.6),
    ("MAX1709", 1.25),
    ("MAX1771", 1.5),
    ("MAX17760", 0.8),
    ("MAX5033", 1.22),
    ("MAX5035", 1.22),
    ("MIC29", 1.24),
    ("MP1584", 0.8),
    ("MP2143", 0.6),
    ("MP2162", 0.6),
    ("MP2236", 0.6),
    ("MP2303", 0.8),
    ("MP2307", 0.925),
    ("MP2315", 0.8),
    ("MP2338", 0.5),
    ("MP2359", 0.81),
    ("MP2384", 0.6),
    ("MP2403", 0.8),
    ("MP2451", 0.8),
    ("MP2459", 0.81),
    ("MP28167", 1.0),
    ("NCP1117", 1.25),
    ("RT2875", 0.6),
    ("RT5785", 0.6),
    ("RT6150", 0.5),
    ("SPX1117", 1.25),
    ("SY8088", 0.6),
    ("SY8089", 0.6),
    ("SY8113", 0.6),
    ("TLV759", 0.55),
    ("TPS54040", 0.8),
    ("TPS54060", 0.8),
    ("TPS5410", 1.221),
    ("TPS54140", 0.8),
    ("TPS54160", 0.8),
    ("TPS5420", 1.221),
    ("TPS54202", 0.596),
    ("TPS54218", 0.803),
    ("TPS54231", 0.8),
    ("TPS54232", 0.8),
    ("TPS54233", 0.8),
    ("TPS54240", 0.8),
    ("TPS54260", 0.8),
    ("TPS5430", 1.221),
    ("TPS54302", 0.596),
    ("TPS54308", 0.596),
    ("TPS5431", 1.221),
    ("TPS54318", 0.803),
    ("TPS54320", 0.8),
    ("TPS54331", 0.8),
    ("TPS54332", 0.8),
    ("TPS54340", 0.8),
    ("TPS54360", 0.8),
    ("TPS54418", 0.803),
    ("TPS54478", 0.6),
    ("TPS5450", 1.221),
    ("TPS54540", 0.8),
    ("TPS54560", 0.8),
    ("TPS54561", 0.8),
    ("TPS54620", 0.8),
    ("TPS560200", 0.8),
    ("TPS560430", 1.0),
    ("TPS561201", 0.768),
    ("TPS561208", 0.768),
    ("TPS561243", 0.6),
    ("TPS562200", 0.765),
    ("TPS562201", 0.768),
    ("TPS562202", 0.804),
    ("TPS562207", 0.804),
    ("TPS562208", 0.768),
    ("TPS562212", 0.6),
    ("TPS563200", 0.765),
    ("TPS563201", 0.768),
    ("TPS563202S", 0.806),
    ("TPS563208", 0.768),
    ("TPS563240", 0.6),
    ("TPS563249", 0.6),
    ("TPS5633", 0.8),
    ("TPS56339", 0.8),
    ("TPS564247", 0.6),
    ("TPS564257", 0.6),
    ("TPS5652", 0.6),
    ("TPS565201", 0.76),
    ("TPS565208", 0.76),
    ("TPS566", 0.6),
    ("TPS56637", 0.6),
    ("TPS56A", 0.6),
    ("TPS57040", 0.8),
    ("TPS6100", 0.5),
    ("TPS61020", 0.5),
    ("TPS61021", 0.795),
    ("TPS61022", 0.6),
    ("TPS61023", 0.595),
    ("TPS61028", 0.5),
    ("TPS61029", 0.5),
    ("TPS61030", 0.5),
    ("TPS6291", 0.8),
    ("TPS62A0", 0.6),
    ("TPS6300", 0.5),
    ("TPS6301", 0.5),
    ("TPS63020", 0.5),
    ("TPS6310", 0.5),
    ("TPS73101", 1.204),
    ("TPS736", 1.204),
    ("TPS79301", 1.225),
    ("TPS7A16", 1.2),
    ("TPS7A25", 1.24),
    ("TPS7A26", 1.24),
    ("TPS7A30", 1.18),
    ("TPS7A33", 1.18),
    ("TPS7A45", 1.21),
    ("TPS7A47", 1.4),
    ("TPS7A49", 1.194),
    ("TPS7A70", 0.5),
    ("TPS7A73", 0.9),
    ("TPS7A92", 0.8),
    ("TPS82084", 0.8),
    ("TPS82085", 0.8),
    ("TX4138", 0.805),
    ("XL6009", 1.25),
    ("XL6019", 1.25),
    ("XL70", 1.25),
];

/// Start of the part number, and the most output current its datasheet allows, in amps.
const REGULATOR_LIMITS: &[(&str, f64)] = &[
    ("AMS1085", 3.0),
    ("AMS1117", 1.0),
    ("AP2112", 0.6),
    ("AP2127", 0.3),
    ("AP6320", 2.0),
    ("AP6330", 3.0),
    ("HT73", 0.25),
    ("HT75", 0.1),
    ("L78L", 0.1),
    ("L78M", 0.5),
    ("LD1117", 0.8),
    ("LM1117", 0.8),
    ("LM2594", 0.5),
    ("LM2595", 1.0),
    ("LM2596", 3.0),
    ("LM317", 1.5),
    ("LM317L", 0.1),
    ("LM317M", 0.5),
    ("LM338", 5.0),
    ("LM350", 3.0),
    ("LM78L", 0.1),
    ("LM78M", 0.5),
    ("LP2985", 0.15),
    ("LP5907", 0.25),
    ("MCP1700", 0.25),
    ("MCP1702", 0.25),
    ("MCP1703", 0.25),
    ("ME6211", 0.5),
    ("MIC5205", 0.15),
    ("MIC5219", 0.5),
    ("MP1584", 3.0),
    ("MP2307", 3.0),
    ("NCP1117", 1.0),
    ("RT9013", 0.5),
    ("SPX1117", 0.8),
    ("SY8088", 1.0),
    ("SY8089", 2.0),
    ("SY8113", 3.0),
    ("TLV1117", 0.8),
    ("TLV755", 0.5),
    ("TLV759", 1.0),
    ("TPS5430", 3.0),
    ("TPS5450", 5.0),
    ("TPS54302", 3.0),
    ("TPS54331", 3.0),
    ("TPS54360", 3.5),
    ("TPS54560", 5.0),
    ("TPS562200", 2.0),
    ("TPS562201", 2.0),
    ("TPS563200", 3.0),
    ("TPS563201", 3.0),
    ("TPS7A47", 1.0),
    ("XC6206", 0.2),
];

/// Three-pin adjustable regulators. They hold their reference between output and adjust pin, not
/// between feedback pin and ground.
const THREE_PIN_ADJUSTABLE: &[&str] = &[
    "LM317", "LM337", "LM338", "LM350", "LM1117", "LD1117", "AMS1117", "NCP1117", "SPX1117",
    "AMS1085",
];

/// The names a part goes by: value, library symbol and order number.
pub fn part_names(comp: &SchematicComponent) -> impl Iterator<Item = String> + '_ {
    [
        Some(comp.value.as_str()),
        comp.lib_id.rsplit(':').next(),
        comp.prop("MPN")
            .or_else(|| comp.prop("Manufacturer_Part_Number")),
    ]
    .into_iter()
    .flatten()
    .map(|name| name.trim().to_ascii_uppercase())
}

/// Voltage a regulator holds its feedback pin at. A `Vref` field on the symbol comes first, so a
/// part that isn't in the table can be described in KiCad.
#[must_use]
pub fn regulator_reference_volts(comp: &SchematicComponent) -> Option<f64> {
    if let Some(v) = comp
        .prop("Vref")
        .and_then(|v| parse_engineering_value(v).ok())
        .map(|v| v.value)
        .filter(|v| (0.1..=10.0).contains(v))
    {
        return Some(v);
    }
    part_names(comp).find_map(|name| {
        REGULATOR_REFERENCES
            .iter()
            .filter(|(part, _)| name.starts_with(part))
            .max_by_key(|(part, _)| part.len())
            .map(|&(_, v)| v)
    })
}

/// What a regulator takes for itself with nothing connected, typically, in amps.
const REGULATOR_OWN: &[(&str, f64)] = &[
    ("AMS1117", 5e-3),
    ("AP2112", 55e-6),
    ("LD1117", 5e-3),
    ("LM1117", 5e-3),
    ("LP5907", 12e-6),
    ("MCP1700", 1.6e-6),
    ("ME6211", 40e-6),
    ("NCP1117", 5e-3),
    ("SPX1117", 5e-3),
    ("TLV1117", 5e-3),
    ("XC6206", 1e-6),
];

/// What a regulator takes for itself, from its part number in capitals. None if not known here.
#[must_use]
pub fn regulator_own_amps(part: &str) -> Option<f64> {
    if crate::model_match::is_78xx(part) {
        return Some(5e-3);
    }
    REGULATOR_OWN
        .iter()
        .find(|(start, _)| {
            part.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word.starts_with(start))
        })
        .map(|&(_, a)| a)
}

/// The same, from everything a symbol says about its part.
#[must_use]
pub fn own_amps_of(comp: &SchematicComponent) -> Option<f64> {
    part_names(comp).find_map(|name| regulator_own_amps(&name))
}

/// Voltage a regulator is made for and what it needs above that, from its part number or from what
/// KiCad says about it. None for one that is set by resistors.
#[must_use]
pub fn fixed_volts(comp: &SchematicComponent) -> Option<(f64, f64)> {
    let name = comp.prop("Sim.Name").unwrap_or(&comp.value);
    let up = name.to_ascii_uppercase();
    regulator_volts(&up).or_else(|| {
        let dropout = if comp.about.to_ascii_uppercase().contains("DROPOUT") {
            0.3
        } else {
            1.1
        };
        described_output_volts(&comp.about)
            // `LM2596S-5` and `LM2576T-12`, on symbols that say nothing more.
            .or_else(|| {
                up.starts_with("LM25")
                    .then(|| up.rsplit('-').next()?.parse().ok())
                    .flatten()
                    .filter(|v| (1.0..=24.0).contains(v))
            })
            .map(|v| (v, dropout))
    })
}

/// The most current a regulator is made to give. An `Imax` field on the symbol comes first.
#[must_use]
pub fn regulator_limit_amps(comp: &SchematicComponent) -> Option<f64> {
    if let Some(v) = comp
        .prop("Imax")
        .and_then(|v| parse_engineering_value(v).ok())
        .map(|v| v.value)
        .filter(|v| (1e-3..=100.0).contains(v))
    {
        return Some(v);
    }
    part_names(comp).find_map(|name| {
        REGULATOR_LIMITS
            .iter()
            .filter(|(part, _)| name.starts_with(part))
            .max_by_key(|(part, _)| part.len())
            .map(|&(_, a)| a)
    })
}

/// The part's name is that of an adjustable regulator in the table.
#[must_use]
pub fn is_known_regulator(comp: &SchematicComponent) -> bool {
    part_names(comp).any(|name| {
        REGULATOR_REFERENCES
            .iter()
            .any(|(part, _)| name.starts_with(part))
    })
}

/// The regulator holds its reference between output and adjust pin.
#[must_use]
pub fn is_three_pin_adjustable(comp: &SchematicComponent) -> bool {
    part_names(comp).any(|name| THREE_PIN_ADJUSTABLE.iter().any(|p| name.starts_with(p)))
}

/// Limits written in a passive part's value, as in `10uF/6.3V/20%/X5R` or `1.0uH/4.2A`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WrittenRatings {
    pub volts: Option<f64>,
    pub amps: Option<f64>,
    pub watts: Option<f64>,
}

#[must_use]
pub fn written_ratings(comp: &SchematicComponent) -> WrittenRatings {
    let kind = comp
        .reference
        .trim_start_matches(|c: char| !c.is_ascii_alphabetic())
        .to_ascii_uppercase();
    let mut out = WrittenRatings::default();
    // Elsewhere a voltage is what the part makes or clamps at, not what it survives.
    if !["C", "R", "L", "FB"].iter().any(|p| {
        kind.strip_prefix(p)
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit() || c == '?'))
    }) {
        return out;
    }
    let text = comp.value.to_ascii_uppercase();
    for (written, watts) in [
        ("1/16W", 0.0625),
        ("1/10W", 0.1),
        ("1/8W", 0.125),
        ("1/4W", 0.25),
        ("1/2W", 0.5),
        ("3/4W", 0.75),
    ] {
        if text.contains(written) {
            out.watts = Some(watts);
        }
    }
    for word in text
        .split(|c: char| c.is_whitespace() || "/,;_()|".contains(c))
        .skip(1)
    {
        if kind.starts_with('C') {
            out.volts = out.volts.or_else(|| number_before(word, 'V'));
        } else if kind.starts_with('R') {
            out.watts = out.watts.or_else(|| number_before(word, 'W'));
        } else {
            out.amps = out.amps.or_else(|| number_before(word, 'A'));
        }
    }
    out
}

/// Impedance at 100 MHz of a ferrite bead, which is what its value states: `600R`, `120Ω@100MHz`,
/// `FB0805/600R/2A`, `FB_120Z_3A`. None for a coil, whose value is in henries.
#[must_use]
pub fn bead_ohms(comp: &SchematicComponent, value: &str) -> Option<f64> {
    let named_bead = comp.lib_id.to_ascii_uppercase().contains("FERRITE")
        || comp
            .reference
            .strip_prefix("FB")
            .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()));
    let text = value.trim().replace(['Ω', 'Ω'], "R").to_ascii_uppercase();
    let words = || text.split(|c: char| c.is_whitespace() || "/,;_()@|".contains(c));
    if words().any(|w| w.ends_with('H') && w.starts_with(|c: char| c.is_ascii_digit())) {
        return None;
    }
    words()
        .find_map(|w| {
            let number = w.strip_suffix("OHM").or_else(|| w.strip_suffix('R'));
            // `120Z`: some libraries write an impedance so.
            let number = number.or_else(|| w.strip_suffix('Z'));
            let number = number.or(named_bead.then_some(w))?;
            let (number, scale) = number.strip_suffix('K').map_or((number, 1.0), |n| (n, 1e3));
            number.parse::<f64>().ok().map(|v| v * scale)
        })
        .filter(|z| (1.0..=10_000.0).contains(z))
}

/// `6.3V`, `6V3`, `1KV` and `500MA`, and nothing else in the word.
fn number_before(word: &str, unit: char) -> Option<f64> {
    let (before, after) = word.split_once(unit)?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if digits(after) {
        return digits(before)
            .then(|| format!("{before}.{after}").parse().ok())
            .flatten();
    }
    if !after.is_empty() && after != "DC" {
        return None;
    }
    let (number, scale) = match before.strip_suffix(['K', 'M']) {
        Some(n) if before.ends_with('K') => (n, 1e3),
        Some(n) => (n, 1e-3),
        None => (before, 1.0),
    };
    number
        .parse::<f64>()
        .ok()
        .map(|v| v * scale)
        .filter(|v| v.is_finite() && *v > 0.0)
}

/// Power a resistor of this size usually takes.
#[must_use]
pub fn resistor_watts(comp: &SchematicComponent) -> Option<f64> {
    /// Size in inches and in millimetres, as footprints name them.
    const CHIPS: [(&str, &str, f64); 8] = [
        ("0201", "", 0.05),
        ("0402", "1005", 0.0625),
        ("0603", "1608", 0.1),
        ("0805", "2012", 0.125),
        ("1206", "3216", 0.25),
        ("1210", "3225", 0.5),
        ("2010", "5025", 0.75),
        ("2512", "6332", 1.0),
    ];
    const THROUGH_HOLE: [(&str, f64); 7] = [
        ("DIN0204", 0.25),
        ("DIN0207", 0.25),
        ("DIN0309", 0.5),
        ("DIN0411", 1.0),
        ("DIN0414", 2.0),
        ("DIN0516", 2.0),
        ("DIN0617", 3.0),
    ];
    let footprint = comp.prop("Footprint")?.to_ascii_uppercase();
    let name = footprint.rsplit(':').next()?;
    if let Some(&(_, w)) = THROUGH_HOLE.iter().find(|(f, _)| name.contains(f)) {
        return Some(w);
    }
    // The first size in the name: `R_0201_0603Metric` is an 0201.
    name.split(|c: char| !c.is_ascii_digit()).find_map(|n| {
        CHIPS
            .iter()
            .find(|(inch, mm, _)| n == *inch || (!mm.is_empty() && n == *mm))
            .map(|&(_, _, w)| w)
    })
}

/// How much hotter than the air a chip in this package gets, in °C per watt, on an ordinary board.
/// None if the package is not one we know.
#[must_use]
pub fn package_heating(footprint: &str) -> Option<f64> {
    const PACKAGES: [(&str, f64); 18] = [
        ("SOT-223", 90.0),
        ("SOT223", 90.0),
        ("SOT-23", 220.0),
        ("SOT23", 220.0),
        ("SOT-89", 120.0),
        ("SOT89", 120.0),
        ("TO-252", 60.0),
        ("DPAK", 60.0),
        ("TO-263", 45.0),
        ("TO-220", 62.0),
        ("TO-92", 160.0),
        ("SC-70", 300.0),
        ("SOT-353", 300.0),
        ("HSOIC", 45.0),
        ("ESOIC", 45.0),
        ("HSOP", 45.0),
        ("SOIC-8", 125.0),
        ("SO-8", 125.0),
    ];
    let name = footprint.rsplit(':').next()?.to_ascii_uppercase();
    PACKAGES
        .iter()
        .find(|(p, _)| name.contains(p))
        .map(|&(_, heating)| heating)
}

/// Joules a part takes for each kelvin it warms, from the outline of its body and 2 J/(K·cm³), which
/// plastic, silicon and alumina all have at least. None if the package is not one of them.
#[must_use]
pub fn package_stores(footprint: &str) -> Option<f64> {
    /// Cubic millimetres.
    const BODIES: [(&str, f64); 18] = [
        ("SOT-223", 36.0),
        ("SOT223", 36.0),
        ("SOT-23", 3.8),
        ("SOT23", 3.8),
        ("SOT-89", 17.0),
        ("TO-252", 92.0),
        ("DPAK", 92.0),
        ("TO-263", 410.0),
        ("D2PAK", 410.0),
        ("HSOIC", 29.0),
        ("ESOIC", 29.0),
        ("HSOP", 29.0),
        ("SOIC-8", 29.0),
        ("SO-8", 29.0),
        ("R_0402", 0.18),
        ("R_0603", 0.58),
        ("R_0805", 1.25),
        ("R_1206", 2.8),
    ];
    let name = footprint.rsplit(':').next()?.to_ascii_uppercase();
    let of = |known: &&(&str, f64)| name.contains(known.0);
    let body = BODIES.iter().filter(of).max_by_key(|(p, _)| p.len())?;
    Some(body.1 * 2.0e-3)
}

/// How much hotter than the board next to it the inside of a part gets, in °C per watt. For chips,
/// ψJB from TI's datasheets of LM317 (SOT-223, TO-263), TPS7B81-Q1 (TO-252), TPS54331 (SOIC-8,
/// `HSOIC`) and TLV755P (SOT-23). For chip resistors, as measured by Vishay, “Thermal Management in
/// Surface-Mounted Resistor Applications”. None if the package is not one of them.
#[must_use]
pub fn inside_heating(footprint: &str) -> Option<f64> {
    const PACKAGES: [(&str, f64); 14] = [
        ("SOT-223", 17.0),
        ("SOT223", 17.0),
        ("SOT-23", 64.0),
        ("SOT23", 64.0),
        ("TO-252", 10.0),
        ("DPAK", 10.0),
        ("TO-263", 23.0),
        ("D2PAK", 23.0),
        ("HSOIC", 25.0),
        ("ESOIC", 25.0),
        ("HSOP", 25.0),
        ("POWERPAD", 25.0),
        ("SOIC-8", 57.0),
        ("SO-8", 57.0),
    ];
    const RESISTORS: [(&str, f64); 4] = [
        ("R_0402", 90.0),
        ("R_0603", 63.0),
        ("R_0805", 38.0),
        ("R_1206", 32.0),
    ];
    let name = footprint.rsplit(':').next()?.to_ascii_uppercase();
    let resistor = RESISTORS.iter().find(|(p, _)| name.starts_with(p));
    // A TO-263 is also called D2PAK, which has DPAK's letters in it.
    let package = || {
        let of = |known: &&(&str, f64)| name.contains(known.0);
        PACKAGES.iter().filter(of).max_by_key(|(p, _)| p.len())
    };
    resistor.or_else(package).map(|&(_, heating)| heating)
}

/// The package stands on its leads, so its heat goes to the air around it and not into the board.
#[must_use]
pub fn stands_free(footprint: &str) -> bool {
    let name = footprint.to_ascii_uppercase();
    let upright = ["TO-220", "TO-247", "TO-92", "TO-3P"];
    upright.iter().any(|p| name.contains(p)) && !name.contains("SMD")
}

/// Load capacitance a crystal asks for, in farads, as the lowest and highest value it accepts.
#[must_use]
pub fn crystal_load(comp: &SchematicComponent) -> Option<(f64, f64)> {
    let field = ["Load_Capacitance", "Load Capacitance", "CL"]
        .iter()
        .find_map(|f| comp.prop(f));
    let text = field.unwrap_or(&comp.value).to_ascii_uppercase();
    let word = text
        .split(|c: char| c.is_whitespace() || "/,;_()=".contains(c))
        .find(|w| w.ends_with("PF") && w.starts_with(|c: char| c.is_ascii_digit()))?
        .trim_end_matches("PF");
    let (low, high) = word.split_once('-').unwrap_or((word, word));
    let parse = |s: &str| s.trim_end_matches("PF").parse::<f64>().ok();
    let (low, high) = (parse(low)?, parse(high)?);
    // More than this is not a crystal's load.
    (low > 0.0 && low <= high && high <= 60.0).then_some((low * 1e-12, high * 1e-12))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::parse_kicad_sch_str;

    fn part(reference: &str, value: &str, footprint: &str, extra: &str) -> SchematicComponent {
        let src = format!(
            "(kicad_sch (version 20231120) (lib_symbols) (symbol (lib_id \"x:y\") (at 0 0 0) (uuid \"a\") (property \"Reference\" \"{reference}\") (property \"Value\" \"{value}\") (property \"Footprint\" \"{footprint}\") {extra}))"
        );
        parse_kicad_sch_str(&src, std::path::Path::new("t.kicad_sch"))
            .unwrap()
            .components
            .remove(0)
    }

    #[test]
    fn ratings_are_read_from_values_as_people_write_them() {
        let volts = |v| written_ratings(&part("C1", v, "", "")).volts;
        assert_eq!(volts("22uF/6.3V/20%/X5R/C0603"), Some(6.3));
        assert_eq!(volts("0.1uF 100V"), Some(100.0));
        assert_eq!(volts("1n/1kV"), Some(1000.0));
        assert_eq!(volts("4u7 6V3"), Some(6.3));
        assert_eq!(volts("100n"), None);
        assert_eq!(volts("10uF X7R"), None);
        assert_eq!(
            written_ratings(&part("L4", "33uH/2.1A/DCR=0.1R/20%", "", "")).amps,
            Some(2.1)
        );
        assert_eq!(
            written_ratings(&part("R1", "10k 1/4W", "", "")).watts,
            Some(0.25)
        );
        // A regulator's 3.3 V is what it makes.
        assert_eq!(written_ratings(&part("U1", "LDO 3.3V", "", "")).volts, None);
    }

    #[test]
    fn beads_are_told_from_coils() {
        let ohms = |r, v| bead_ohms(&part(r, v, "", ""), v);
        assert_eq!(ohms("L5", "FB0805/600R/2A"), Some(600.0));
        assert_eq!(ohms("FB1", "120Ω@100MHz"), Some(120.0));
        assert_eq!(ohms("FB1", "600"), Some(600.0));
        assert_eq!(ohms("L7", "FB_120Z_3A_Murata-BLM18SG_0603"), Some(120.0));
        assert_eq!(ohms("L1", "33uH/2.1A/DCR=0.1R/20%"), None);
        assert_eq!(ohms("L1", "10u"), None);
        assert_eq!(ohms("FB2", "1uH"), None);
    }

    #[test]
    fn resistor_size_is_the_first_one_in_the_footprint_name() {
        let watts = |f| resistor_watts(&part("R1", "10k", f, ""));
        assert_eq!(watts("Resistor_SMD:R_0201_0603Metric"), Some(0.05));
        assert_eq!(watts("Resistor_SMD:R_0402_1005Metric"), Some(0.0625));
        assert_eq!(watts("footprints:R_1005_C"), Some(0.0625));
        assert_eq!(
            watts("Resistor_THT:R_Axial_DIN0207_L6.3mm_D2.5mm_P10.16mm_Horizontal"),
            Some(0.25)
        );
        assert_eq!(watts("mine:SHUNT"), None);
    }

    #[test]
    fn references_come_from_the_longest_match_or_the_symbol() {
        let v = |value, extra| regulator_reference_volts(&part("U1", value, "", extra));
        assert_eq!(v("TPS62A02ADRLR(SOT-563-6)", ""), Some(0.6));
        assert_eq!(v("LT8608S", ""), Some(0.774));
        assert_eq!(v("LT8608", ""), Some(0.778));
        assert_eq!(v("XYZ123", ""), None);
        assert_eq!(v("XYZ123", "(property \"Vref\" \"0.8V\")"), Some(0.8));
    }

    #[test]
    fn crystal_load_is_only_what_the_part_says() {
        let load = |v| crystal_load(&part("Y1", v, "", ""));
        assert_eq!(load("12MHz 50ppm 16-20pF"), Some((16e-12, 20e-12)));
        assert_eq!(load("16MHz/8pF"), Some((8e-12, 8e-12)));
        assert_eq!(load("Crystal"), None);
    }
}
