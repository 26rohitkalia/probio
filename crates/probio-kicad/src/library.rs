//! What KiCad's own libraries say about a part.
//!
//! The library a symbol comes from is stronger evidence than the letters of its reference: `M1` from
//! `Motor` is no transistor, and `Regulator_Switching` holds no switches.

use crate::model_match::{curated_model_for_part, is_known_mosfet};
use crate::schema::ComponentClass;
use crate::schematic::SchematicComponent;

const COMPARATORS: [&str; 22] = [
    "LM393", "LM2903", "LM293", "LM339", "LM2901", "LM239", "LM311", "TLV170", "TLV340", "TLV350",
    "TLV360", "TLV701", "TLV702", "TLV703", "MCP654", "MCP656", "LMV331", "LMV393", "LMV339",
    "TS391", "TS393", "AP331",
];
const OP_AMPS: [&str; 34] = [
    "LM358", "LM324", "LM2904", "LM2902", "LM258", "LM224", "TL061", "TL062", "TL064", "TL071",
    "TL072", "TL074", "TL081", "TL082", "TL084", "NE5532", "NE5534", "OPA", "LMV321", "LMV358",
    "LMV324", "MCP600", "MCP602", "TLV900", "TLV905", "TLV906", "TLV246", "TLV247", "TLV237",
    "TSV91", "LMC648", "LMC660", "LMC662", "RC4558",
];

/// Whether a part is an op-amp or a comparator, from its number.
#[must_use]
pub fn amplifier_kind(part: &str) -> Option<ComponentClass> {
    let up = part.trim().to_ascii_uppercase();
    let one_of = |list: &[&str]| list.iter().any(|p| up.starts_with(p));
    if one_of(&COMPARATORS) {
        Some(ComponentClass::Comparator)
    } else {
        one_of(&OP_AMPS).then_some(ComponentClass::OpAmp)
    }
}

/// What a symbol says about its part without words: the names of its pins, and its part number. A
/// symbol from KiCad's libraries has a description; one of the user's own often has nothing else.
pub(crate) fn told_by_symbol(comp: &SchematicComponent, pins: &[&str]) -> Option<&'static str> {
    if class_in_library(comp).is_some() {
        return None;
    }
    let up = comp.value.trim().to_ascii_uppercase();
    let begins = |list: &[&str]| list.iter().any(|p| up.starts_with(p));
    let names: Vec<String> = pins
        .iter()
        .map(|n| {
            let n = n.trim().to_ascii_uppercase();
            n.trim_end_matches(|c: char| c.is_ascii_digit()).to_string()
        })
        .collect();
    let has = |n: &str| names.iter().any(|p| p == n);
    let unnamed = names.iter().all(|n| n.is_empty() || n == "~");
    let letters = comp
        .part
        .trim_end_matches(|c: char| c.is_ascii_digit() || c == '?');
    match letters {
        "Q" | "M" | "T" if has("G") && has("D") && has("S") => {
            let jfet = curated_model_for_part(&up).is_some_and(|m| m.class == ComponentClass::Jfet)
                || comp.about.to_ascii_uppercase().contains("JFET");
            (!jfet).then_some("MOSFET")
        }
        "Q" if unnamed && is_known_mosfet(&up) => Some("MOSFET"),
        "D" | "Z" | "TVS" => {
            let clamps = names.iter().any(|n| matches!(n.as_str(), "GND" | "VSS"))
                || begins(&[
                    "TVS", "SMAJ", "SMBJ", "SMCJ", "SMDJ", "SMF5", "P6KE", "P4KE", "1.5KE",
                    "USBLC", "TPD", "PESD", "SM05", "SM12", "SM712", "SVSM712", "SP05", "SP30",
                    "PRTR", "NUP", "RCLAMP", "SRV05", "CDSOT",
                ]);
            if clamps {
                Some("TVS")
            } else {
                is_zener_value(&up).then_some("Zener")
            }
        }
        "U" | "OK" | "OC" | "IC" if pins.len() == 4 || pins.len() == 6 => begins(&[
            "PC817", "EL817", "LTV817", "LTV-817", "FOD817", "TLP785", "PC123", "SFH615", "SFH617",
            "4N25", "4N26", "4N28", "4N35", "CNY17", "TCLT10",
        ])
        .then_some("Optocoupler"),
        _ => None,
    }
}

/// `13V`, `18V 1.5W`: a diode sold by nothing but a voltage holds that voltage.
fn is_zener_value(up: &str) -> bool {
    if ["BZX", "BZV", "BZT", "1N47", "MMSZ", "ZMM"]
        .iter()
        .any(|p| up.starts_with(p))
    {
        return true;
    }
    let mut words = up.split_whitespace();
    let volts = words
        .next()
        .and_then(|w| w.strip_suffix('V'))
        .and_then(|v| v.parse::<f64>().ok())
        .is_some_and(|v| (1.8..=200.0).contains(&v));
    volts && words.all(|w| w.ends_with(['W', '%']))
}

/// The kind of part, if its symbol is from one of KiCad's libraries that hold a single kind.
/// None: the name and the reference must tell.
pub(crate) fn class_in_library(comp: &SchematicComponent) -> Option<ComponentClass> {
    use ComponentClass as C;
    let (library, symbol) = comp.lib_id.split_once(':')?;
    let known = |class| curated_model_for_part(&comp.value).is_some_and(|m| m.class == class);
    Some(match library {
        "Regulator_Linear" | "Regulator_Switching" | "Regulator_Controller" | "Converter_DCDC" => {
            C::Regulator
        }
        "Amplifier_Operational" => C::OpAmp,
        "Amplifier_Audio" | "Amplifier_Buffer" | "Amplifier_Video" if known(C::OpAmp) => C::OpAmp,
        "Comparator" => C::Comparator,
        "Jumper" | "Switch" if !symbol.starts_with("SW_Coded") && !symbol.contains("_E3_") => {
            C::Switch
        }
        "Device" => return class_of_device(comp, symbol),
        // Resistors and diodes that sense something are still that; a chip in here is not.
        "Sensor_Optical" | "Sensor_Temperature" | "Power_Protection" if comp.pins.len() == 2 => {
            return None
        }
        "Mechanical" | "Graphic" | "Auxiliary_Items" => C::DnpMechanical,
        "Diode_Bridge"
        | "Triac_Thyristor"
        | "Transistor_IGBT"
        | "Transistor_Power_Module"
        | "Transistor_Array"
        | "Reference_Voltage"
        | "Reference_Current"
        | "Relay"
        | "Relay_SolidState"
        | "Regulator_SwitchedCapacitor"
        | "Regulator_Current"
        | "Oscillator"
        | "Motor"
        | "Switch"
        | "Valve"
        | "Fiber_Optic" => C::Subcircuit,
        _ if ["Amplifier_", "Analog_", "RF_", "Sensor_", "Display_"]
            .iter()
            .any(|p| library.starts_with(p))
            || library.starts_with("Driver_")
            || library.starts_with("Power_")
            || library.starts_with("Battery_")
            || matches!(library, "Sensor" | "RF" | "Analog" | "Driver") =>
        {
            C::Subcircuit
        }
        _ => return None,
    })
}

/// Symbols of `Device` whose reference letter suggests something else.
fn class_of_device(comp: &SchematicComponent, symbol: &str) -> Option<ComponentClass> {
    const OF_THEIR_OWN: &[&str] = &[
        "Ammeter",
        "Antenna",
        "Buzzer",
        "CircuitBreaker",
        "Circulator",
        "C_Network",
        "D_Bridge",
        "DelayLine",
        "DIAC",
        "Earphone",
        "ElectromagneticActor",
        "Filter_",
        "FrequencyCounter",
        "Fuse",
        "Galvanometer",
        "GDT_",
        "L_Pack",
        "Lamp",
        "Memristor",
        "Microphone",
        "NetTie",
        "Ohmmeter",
        "Oscilloscope",
        "Peltier",
        "Polyfuse",
        "Q_NIGBT",
        "Q_NUJT",
        "Q_PUJT",
        "Q_SCR",
        "Q_Triac",
        "RotaryEncoder",
        "Solar_",
        "SparkGap",
        "Speaker",
        "Thermocouple",
        "Varistor",
        "Voltmeter",
    ];
    if is_battery(comp) {
        // One without a known voltage is left out by name instead of being given a wrong one.
        return Some(if battery_volts(comp).is_some() {
            ComponentClass::Source
        } else {
            ComponentClass::Subcircuit
        });
    }
    if symbol.starts_with("L_") && symbol.contains("Coupled") {
        return Some(ComponentClass::Transformer);
    }
    OF_THEIR_OWN
        .iter()
        .any(|p| symbol.starts_with(p))
        .then_some(ComponentClass::Subcircuit)
}

/// The symbol draws a battery or a cell.
#[must_use]
pub fn is_battery(comp: &SchematicComponent) -> bool {
    let symbol = comp.lib_id.rsplit(':').next().unwrap_or("");
    let numbered = comp
        .part
        .strip_prefix("BT")
        .or_else(|| comp.part.strip_prefix("BAT"))
        .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit() || c == '?'));
    (symbol.starts_with("Battery") || numbered) && comp.pins.len() == 2
}

/// Voltage of a battery, written in its value or known from its size. Never assumed.
#[must_use]
pub fn battery_volts(comp: &SchematicComponent) -> Option<f64> {
    // By size, longest name first where one starts another.
    const SIZES: &[(&str, f64)] = &[
        ("CR", 3.0),
        ("BR", 3.0),
        ("LIR", 3.7),
        ("LR", 1.5),
        ("SR", 1.55),
        ("PP3", 9.0),
        ("AAA", 1.5),
        ("AA", 1.5),
        ("18650", 3.7),
        ("21700", 3.7),
        ("14500", 3.7),
        ("LIFEPO4", 3.2),
        ("LIPO", 3.7),
        ("LI-ION", 3.7),
        ("LIION", 3.7),
        ("NIMH", 1.2),
        ("ALKALINE", 1.5),
    ];
    let value = comp.value.trim().to_ascii_uppercase();
    volts_in(&value).or_else(|| {
        let words = || value.split([' ', '_', '/', ',', '(', ')']);
        words().find_map(|word| {
            SIZES
                .iter()
                .find(|(size, _)| {
                    word.strip_prefix(size).is_some_and(|rest| {
                        // `CR2032` and `LR44`, not `CRYSTAL`.
                        if size.len() <= 3 && size.ends_with('R') {
                            rest.len() >= 2 && rest.starts_with(|c: char| c.is_ascii_digit())
                        } else {
                            rest.is_empty()
                        }
                    })
                })
                .map(|&(_, v)| v)
        })
    })
}

/// First voltage in a text in capitals, as in `3.7V 2000MAH`, `9V` or `3V7`.
#[must_use]
pub fn volts_in(text: &str) -> Option<f64> {
    number_before(text, "V", |rest| {
        rest.is_empty() || !rest.starts_with(|c: char| c.is_ascii_alphabetic())
    })
}

/// The number right before a unit, with at most one space between: `5.7A`, `12 V`, `3V7`.
fn number_before(text: &str, unit: &str, ends: impl Fn(&str) -> bool) -> Option<f64> {
    text.match_indices(unit).find_map(|(at, _)| {
        let after = &text[at + unit.len()..];
        let before = text[..at].strip_suffix(' ').unwrap_or(&text[..at]);
        let start = before
            .rfind(|c: char| !c.is_ascii_digit() && c != '.')
            .map_or(0, |i| {
                i + before[i..].chars().next().map_or(1, char::len_utf8)
            });
        let whole = &before[start..];
        if whole.is_empty() || whole.starts_with('.') {
            return None;
        }
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() && !whole.contains('.') {
            return format!("{whole}.{digits}").parse().ok();
        }
        ends(after).then(|| whole.parse().ok()).flatten()
    })
}

/// The voltage a description gives for a fixed output: `3.3V fixed output`, `5V 3A Step-Down`.
///
/// Descriptions also give input ranges and limits. Only a voltage next to a word that makes it the
/// output counts, or one the description begins with.
#[must_use]
pub fn described_output_volts(about: &str) -> Option<f64> {
    let up = about.to_ascii_uppercase();
    if up.contains("ADJUSTABLE") || up.contains("NEGATIVE") {
        return None;
    }
    let in_range = |v: &f64| (0.5..=60.0).contains(v);
    for phrase in up.split([',', ';']).map(str::trim) {
        if phrase.contains("INPUT") || phrase.contains("VIN") || phrase.contains("DROPOUT") {
            continue;
        }
        if ["OUTPUT", "FIXED", "OUT "]
            .iter()
            .any(|w| phrase.contains(w))
        {
            if let Some(v) = volts_in(phrase).filter(in_range) {
                return Some(v);
            }
        }
    }
    let first = up.split([',', ' ', ';']).next().unwrap_or("");
    volts_in(first).filter(in_range)
}

/// Current a transistor is made for, from a description such as `5.7A Id, 30V Vds`.
#[must_use]
pub fn described_drain_amps(about: &str) -> Option<f64> {
    let up = about.to_ascii_uppercase();
    up.split(',').find_map(|phrase| {
        let phrase = phrase.trim().trim_start_matches('-');
        if !phrase.contains("ID") && !phrase.contains("IC") {
            return None;
        }
        number_before(phrase, "MA", |_| true)
            .map(|v| v / 1e3)
            .or_else(|| number_before(phrase, "A", |r| !r.starts_with(char::is_alphanumeric)))
    })
}

/// A current written in a value: `500mA`, `2A`, `1.5 A slow`.
#[must_use]
pub fn rated_amps(value: &str) -> Option<f64> {
    let up = value.to_ascii_uppercase();
    let ends = |r: &str| !r.starts_with(|c: char| c.is_ascii_alphanumeric());
    number_before(&up, "MA", ends)
        .map(|v| v / 1e3)
        .or_else(|| number_before(&up, "A", ends))
        .filter(|a| (1e-3..=500.0).contains(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voltages_are_read_from_kicads_descriptions() {
        for (text, volts) in [
            ("600mA low dropout linear regulator, with enable pin, 3.8V-6V input voltage range, 3.3V fixed positive output, SOT-23-5", Some(3.3)),
            ("5V 3A Step-Down Voltage Regulator, TO-263", Some(5.0)),
            ("500mA low dropout linear regulator, fixed 3.3V output, SOT-23-5", Some(3.3)),
            ("2A, 1.1MHz Buck DC/DC Converter, fixed 3.3V output voltage, TSOT-23-6", Some(3.3)),
            ("Adjustable 3A Step-Down Voltage Regulator, TO-263", None),
            ("Negative 1A 35V Linear Regulator, Fixed Output 12V, TO-220", None),
            ("Positive 60-250mA Low Dropout Regulator, Fixed Output, SOT-23", None),
            ("High Efficiency 1.2MHz 2A Step Up Converter, 2-24V Vin, 28V Vout, 4A current limit", None),
            ("2.5V Voltage Reference, SOT-23", Some(2.5)),
        ] {
            assert_eq!(described_output_volts(text), volts, "{text}");
        }
        assert_eq!(
            described_drain_amps("-4.0A Id, -30V Vds, P-Channel MOSFET"),
            Some(4.0)
        );
        assert_eq!(
            described_drain_amps("50V Vds, 0.22A Id, N-Channel MOSFET"),
            Some(0.22)
        );
        assert_eq!(
            described_drain_amps("100mA IC, 65V Vce, Dual NPN"),
            Some(0.1)
        );
        assert_eq!(described_drain_amps("Dual Gate MOSFET"), None);
        assert_eq!(volts_in("3V7 LIPO"), Some(3.7));
        assert_eq!(volts_in("VCC"), None);
    }
}
