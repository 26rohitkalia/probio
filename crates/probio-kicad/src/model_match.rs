//! Decides which SPICE model stands in for a part, and how far that choice can be trusted.
//!
//! A simulation that quietly swaps a 12 V regulator for a 5 V one gives a confident wrong answer.
//! So: use the real model when the part is recognised, a labelled stand-in only when the part's
//! type is certain, and otherwise leave the part out. Polarity and voltage are never guessed.

use crate::library::{described_drain_amps, described_output_volts, volts_in};
use crate::part_data::regulator_own_amps;
use crate::schema::{curated_model_named, ComponentClass, CuratedModel};

/// Model chosen for a part that has no user-supplied one.
#[derive(Debug, Clone, PartialEq)]
pub enum ModelMatch {
    /// A built-in model of this part.
    Exact(&'static CuratedModel),
    /// Right type of part, but not this part.
    StandIn {
        name: String,
        card: String,
        pins: usize,
        reason: String,
    },
    /// Nothing trustworthy is available. The part must not take part in the simulation.
    LeftOut { reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Polarity {
    N,
    P,
}

/// Find a built-in model by part number as printed on schematics: `TL072CD`, `1N5819S4(SOD-123)`
/// and `1N5822/SS34/SMA` all name parts we know, plus a package or an alternative.
#[must_use]
pub fn curated_model_for_part(text: &str) -> Option<&'static CuratedModel> {
    if let Some(m) = curated_model_named(text.trim()) {
        return Some(m);
    }
    let tokens = || {
        text.split(['/', '(', ')', ' ', ','])
            .map(str::trim)
            .filter(|t| !t.is_empty())
    };
    tokens().find_map(|token| {
        // Shorten one character at a time. What is cut off must look like a package or grade code,
        // so `2N2222A` matches but `LM3581` (a different part) does not.
        (4..=token.len())
            .rev()
            .filter(|&end| token.is_char_boundary(end))
            .find_map(|end| {
                let (head, tail) = token.split_at(end);
                let is_suffix = tail.is_empty()
                    || tail.starts_with(|c: char| c.is_ascii_alphabetic() || c == '-');
                (is_suffix && tail.len() <= 9)
                    .then(|| curated_model_named(head))
                    .flatten()
            })
    })
}

/// Choose a model from the part's name, symbol and (if set) `Sim.Device`. `about` is what KiCad's
/// library says about the part.
#[must_use]
pub fn match_model(
    class: ComponentClass,
    part: &str,
    lib_id: &str,
    sim_device: &str,
    about: &str,
) -> ModelMatch {
    if let Some(m) = curated_model_for_part(part).filter(|m| same_kind(m.class, class)) {
        return ModelMatch::Exact(m);
    }
    let up = part.to_ascii_uppercase();
    let hay = format!(
        "{up} {} {} {}",
        lib_id.to_ascii_uppercase(),
        sim_device.to_ascii_uppercase(),
        about.to_ascii_uppercase()
    );
    let polarity = polarity_of(class, &up, &hay);
    let left_out = |reason: &str| ModelMatch::LeftOut {
        reason: reason.to_string(),
    };

    match class {
        ComponentClass::Bjt => match polarity {
            Some(side) if hay.contains("DARLINGTON") => darlington(side),
            Some(side) if is_digital(&up, &hay) => digital_transistor(side, about),
            Some(Polarity::N) => stand_in("2N2222", "generic NPN transistor"),
            Some(Polarity::P) => stand_in("2N3906", "generic PNP transistor"),
            None => left_out("can't tell whether it is NPN or PNP"),
        },
        ComponentClass::Mosfet => match polarity {
            Some(side) if fet_amps(&up, about).is_some_and(|a| a >= 0.6) => power_fet(
                side,
                fet_amps(&up, about).unwrap_or_default(),
                about,
            ),
            Some(Polarity::N) => stand_in("2N7002", "generic small N-channel MOSFET"),
            Some(Polarity::P) => stand_in("BS250P", "generic small P-channel MOSFET"),
            None => left_out("can't tell whether it is N- or P-channel"),
        },
        ComponentClass::Jfet => match polarity {
            Some(Polarity::N) => stand_in("2N5457", "generic N-channel JFET"),
            Some(Polarity::P) => left_out("no P-channel JFET model available"),
            None => left_out("can't tell whether it is N- or P-channel"),
        },
        ComponentClass::Diode => {
            if ["TVS", "SMAJ", "SMBJ", "SMCJ", "ESD", "P6KE", "USBLC"]
                .iter()
                .any(|k| hay.contains(k))
            {
                left_out("surge protector: its clamping is not simulated")
            } else if hay.contains("SCHOTTKY")
                || ["SS1", "SS2", "SS3", "SS5", "BAT", "MBR", "1N58", "SB1", "SK3"]
                    .iter()
                    .any(|k| up.starts_with(k))
            {
                stand_in("1N5819", "generic Schottky diode")
            } else {
                stand_in("1N4148", "generic small-signal diode")
            }
        }
        ComponentClass::Zener => zener_volts(&up)
            .or_else(|| volts_in(&about.to_ascii_uppercase()))
            .map_or_else(
            || left_out("its Zener voltage isn't in the part name"),
            |v| {
                let name = format!("ZENER_{}", volts_code(v));
                ModelMatch::StandIn {
                    card: format!(".model {name} D(Is=1n Rs=1.5 N=1.5 BV={v} IBV=5m Cjo=45p)"),
                    name,
                    pins: 2,
                    reason: format!("generic {v} V Zener"),
                }
            },
        ),
        ComponentClass::Led => led(&up, &hay),
        ComponentClass::OpAmp if swings_to_its_rails(&up, &hay) => generated(
            "OPAMP_RAIL".to_string(),
            RAIL_TO_RAIL_CARD.to_string(),
            5,
            "generic rail-to-rail op-amp".to_string(),
        ),
        ComponentClass::OpAmp => stand_in("LM358", "generic op-amp (LM358)"),
        ComponentClass::Comparator => stand_in("LM393", "generic open-collector comparator (LM393)"),
        ComponentClass::Regulator if negative_volts(&up, about).is_some() => {
            negative_regulator(negative_volts(&up, about).unwrap_or_default())
        }
        ComponentClass::Regulator => regulator_volts(&up)
            .or_else(|| {
                let v = described_output_volts(about)?;
                Some((v, dropout(&hay)))
            })
            .map_or_else(
            || left_out("its output voltage isn't in the part name"),
            |(v, dropout)| {
                // Bipolar ones waste milliamps, which nothing else can be assumed to do.
                let own = regulator_own_amps(&up).unwrap_or(0.0);
                let name = if own > 1e-3 {
                    format!("REG_{}", volts_code(v))
                } else {
                    format!("REG_{}_{:.0}UA", volts_code(v), own * 1e6)
                };
                ModelMatch::StandIn {
                    card: format!(".subckt {name} in gnd out en params: pol=1\nBen n_on 0 V=1/(1+exp(-20*pol*(v(en,gnd)-1)))\nBin in gnd I={own:e}*min(1,max(0,v(in,gnd)))*v(n_on)+max(0,i(Vs))\nBout n_reg gnd V=min({v}, max(0, v(in,gnd)-{dropout}))*v(n_on)\nVs n_reg n_out dc 0\nRout n_out out 0.02\n.ends {name}"),
                    name,
                    pins: 3,
                    reason: format!("generic {v} V linear regulator"),
                }
            },
        ),
        _ => left_out("no model for this part"),
    }
}

fn dropout(hay: &str) -> f64 {
    if hay.contains("DROPOUT") || hay.contains("DROP-OUT") || hay.contains("LDO") {
        0.3
    } else {
        2.0
    }
}

fn generated(name: String, card: String, pins: usize, reason: String) -> ModelMatch {
    ModelMatch::StandIn {
        name,
        card,
        pins,
        reason,
    }
}

/// `LM7912` makes -12 V, and so does what KiCad describes as a negative regulator.
fn negative_volts(part: &str, about: &str) -> Option<f64> {
    let coded = part.find("79").filter(|&at| at <= 2).and_then(|at| {
        let digits: String = part[at + 2..]
            .trim_start_matches(['L', 'M'])
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        match digits.parse::<u8>() {
            Ok(v @ (5 | 6 | 8 | 9 | 12 | 15 | 18 | 24)) => Some(f64::from(v)),
            _ => None,
        }
    });
    coded.or_else(|| {
        let up = about.to_ascii_uppercase();
        (up.contains("NEGATIVE") && !up.contains("ADJUSTABLE"))
            .then(|| described_output_volts(&up.replace("NEGATIVE", "")))
            .flatten()
    })
}

fn negative_regulator(v: f64) -> ModelMatch {
    let name = format!("REG_NEG_{}", volts_code(v));
    let card = format!(".subckt {name} in gnd out en params: pol=1\nBin in gnd I=-5m*min(1,max(0,v(gnd,in)))+min(0,i(Vs))\nBout n_reg gnd V=-min({v}, max(0, v(gnd,in)-1.5))\nVs n_reg n_out dc 0\nRout n_out out 0.02\n.ends {name}");
    generated(name, card, 3, format!("generic -{v} V linear regulator"))
}

/// 3 MHz, 2 V/µs. The stage that integrates is held within the supplies, so it neither winds up nor
/// leaves the solver a corner to trip over.
const RAIL_TO_RAIL_CARD: &str = ".subckt OPAMP_RAIL inp inn vcc vee out\nRin inp inn 1T\nBq vcc vee I=0.5m*min(1,max(0,v(vcc,vee)))\nBgm 0 n2 I=10.6m*tanh(9.4*v(inp,inn))\nRp n2 0 1Meg\nCp n2 0 5.3n\nBhi nh 0 V=v(vcc)-0.14\nBlo nl 0 V=v(vee)+0.14\nDhi n2 nh DLIM\nDlo nl n2 DLIM\n.model DLIM D(Is=1e-12 N=0.2)\nEout n_int 0 n2 0 1\nRout n_int out 50\n.ends OPAMP_RAIL";

fn swings_to_its_rails(part: &str, hay: &str) -> bool {
    hay.contains("RAIL-TO-RAIL")
        || hay.contains("RAIL TO RAIL")
        || [
            "TLV9", "TLV24", "TLV23", "MCP60", "LMV3", "LMC6", "TSV", "OPA3", "OPA23", "OPA43",
            "AD820", "AD822", "AD860", "AD855",
        ]
        .iter()
        .any(|p| part.starts_with(p))
}

fn darlington(side: Polarity) -> ModelMatch {
    let (name, kind) = match side {
        Polarity::N => ("DARLINGTON_N", "NPN"),
        Polarity::P => ("DARLINGTON_P", "PNP"),
    };
    generated(
        name.to_string(),
        format!(
            ".model {name} {kind}(Is=1e-14 Bf=3000 Nf=2 Ne=3 Rb=5 Rc=0.3 Cje=100p Cjc=50p Tf=100n)"
        ),
        3,
        format!("generic {kind} Darlington transistor"),
    )
}

/// Transistors with resistors at the base, driven straight from logic.
fn is_digital(part: &str, hay: &str) -> bool {
    ["DTC", "DTA", "MUN5", "PDTC", "PDTA", "BCR1"]
        .iter()
        .any(|p| part.starts_with(p))
        || hay.contains("_BRT")
        || hay.contains("DIGITAL")
        || hay.contains("BIAS RESISTOR")
}

fn digital_transistor(side: Polarity, about: &str) -> ModelMatch {
    let lower = about.to_ascii_lowercase();
    let ohms: Vec<f64> = lower
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .filter_map(|w| {
            let w = w.strip_suffix("ohms").unwrap_or(w);
            w.strip_suffix('k')?.parse::<f64>().ok()
        })
        .collect();
    let r1 = ohms.first().copied().unwrap_or(10.0);
    let r2 = ohms.get(1).copied().unwrap_or(10.0);
    let (letter, kind) = match side {
        Polarity::N => ('N', "NPN"),
        Polarity::P => ('P', "PNP"),
    };
    let name = format!("BRT_{letter}_{r1:.0}K_{r2:.0}K");
    let card = format!(".subckt {name} c b e\nR1 b bi {r1}k\nR2 bi e {r2}k\nQ1 c bi e QB\n.model QB {kind}(Is=1e-14 Bf=150 Vaf=100 Cje=10p Cjc=5p Tf=400p)\n.ends {name}");
    let assumed = if ohms.is_empty() {
        ", taken to be"
    } else {
        " of"
    };
    generated(
        name,
        card,
        3,
        format!("generic {kind} transistor with base resistors{assumed} {r1:.0} kΩ and {r2:.0} kΩ"),
    )
}

/// How much current a MOSFET is made for: from its description, or from the series it belongs to.
fn fet_amps(part: &str, about: &str) -> Option<f64> {
    const SERIES: &[(&str, f64)] = &[
        ("IRLML", 4.0),
        ("IRF", 20.0),
        ("IRL", 30.0),
        ("FQP", 30.0),
        ("AO3", 4.0),
        ("AO4", 10.0),
        ("SI23", 3.0),
        ("CSD", 30.0),
        ("JMSH", 30.0),
        ("DMG", 3.0),
        ("DMP", 3.0),
        ("DMN", 3.0),
        ("FDN", 2.0),
        ("2SK", 5.0),
        ("2SJ", 5.0),
    ];
    described_drain_amps(about).or_else(|| {
        SERIES
            .iter()
            .find(|(start, _)| part.starts_with(start))
            .map(|&(_, a)| a)
            .or_else(|| channel_in_number(part).map(|(_, amps)| amps))
    })
}

/// A MOSFET with about the resistance usual for its size, or what its description says.
fn power_fet(side: Polarity, amps: f64, about: &str) -> ModelMatch {
    let up = about.to_ascii_uppercase();
    let described = up.split(',').find_map(|phrase| {
        let at = phrase.find("MOHM")?;
        let digits = phrase[..at].trim_end();
        let start = digits
            .rfind(|c: char| !c.is_ascii_digit() && c != '.')
            .map_or(0, |i| i + 1);
        digits[start..].parse::<f64>().ok().map(|m| m / 1e3)
    });
    let on = described.unwrap_or(0.25 / amps).clamp(1e-3, 1.0);
    // Small ones for low voltages and those said to be so switch from logic.
    let low = up
        .split(',')
        .find(|p| p.contains("VDS"))
        .and_then(|p| volts_in(p.trim().trim_start_matches('-')))
        .map_or(amps < 8.0, |v| v <= 30.0);
    let threshold = if low || up.contains("LOGIC") {
        1.2
    } else {
        3.0
    };
    let (letter, kind, words, sign) = match side {
        Polarity::N => ('N', "NMOS", "N-channel", 1.0),
        Polarity::P => ('P', "PMOS", "P-channel", -1.0),
    };
    // Half of the resistance is the channel, at 3.3 V over the threshold.
    let kp = 1.0 / (on * 0.5 * 3.3);
    let name = format!(
        "FET_{letter}_{:.0}M_{}",
        on * 1e4,
        if threshold < 2.0 { "L" } else { "S" }
    );
    let card = format!(
        ".model {name} {kind}(Level=1 Vto={} Kp={kp:.4} Lambda=0.01 Rd={:.5} Rs={:.5} Cgso={:.3}n Cgdo={:.3}n)",
        sign * threshold,
        on * 0.35,
        on * 0.15,
        0.1 * amps,
        0.03 * amps,
    );
    generated(name, card, 3, format!("generic {amps} A {words} MOSFET"))
}

/// An LED drops what its color takes.
fn led(part: &str, hay: &str) -> ModelMatch {
    const COLORS: &[(&str, &str, f64)] = &[
        ("INFRARED", "infrared", 1.18),
        ("ORANGE", "orange", 1.98),
        ("YELLOW", "yellow", 2.0),
        ("AMBER", "amber", 1.98),
        ("WHITE", "white", 3.07),
        ("BLUE", "blue", 3.07),
        ("RED", "red", 1.91),
        ("GREEN", "green", 2.2),
    ];
    let find = |text: &str| {
        COLORS.iter().find(|(word, _, _)| {
            text.split(|c: char| !c.is_ascii_alphabetic())
                .any(|w| w == *word)
        })
    };
    // One color must be named, by the part itself first.
    let several = COLORS
        .iter()
        .filter(|(w, _, _)| {
            hay.split(|c: char| !c.is_ascii_alphabetic())
                .any(|x| x == *w)
        })
        .count()
        > 1;
    match find(part).or_else(|| (!several).then(|| find(hay)).flatten()) {
        Some(&(word, color, n)) if word != "GREEN" => generated(
            format!("LED_{word}"),
            format!(".model LED_{word} D(Is=1e-18 Rs=8 N={n} Cjo=15p BV=5)"),
            2,
            format!("generic {color} LED"),
        ),
        _ => stand_in("LED_GREEN", "generic green LED"),
    }
}

fn stand_in(name: &str, reason: &str) -> ModelMatch {
    curated_model_named(name).map_or_else(
        || ModelMatch::LeftOut {
            reason: "no model for this part".to_string(),
        },
        |m| ModelMatch::StandIn {
            name: m.name.to_string(),
            card: m.spice_card.to_string(),
            pins: m.pins.len(),
            reason: reason.to_string(),
        },
    )
}

/// Models may be shared within a family, never across one: a diode must not become a transistor.
fn same_kind(model: ComponentClass, part: ComponentClass) -> bool {
    use ComponentClass::{Comparator, Diode, Led, OpAmp, Subcircuit, Zener};
    let family = |c| match c {
        Diode | Zener | Led => 1,
        OpAmp | Comparator => 2,
        _ => 0,
    };
    model == part || (family(model) != 0 && family(model) == family(part)) || part == Subcircuit
}

const PNP_PARTS: &[&str] = &[
    "2N2905", "2N2907", "2N3702", "2N3906", "2N4403", "2N5087", "2N5401", "MPSA55", "MPSA56",
    "MPSA64", "MPSA92", "MPSA93", "BC177", "BC212", "BC307", "BC327", "BC328", "BC55", "BC560",
    "BC807", "BC808", "BC85", "BC860", "BCP51", "BCP52", "BCP53", "BD136", "BD138", "BD140",
    "BD238", "BD242", "TIP30", "TIP32", "TIP42", "TIP105", "TIP107", "TIP125", "TIP126", "TIP127",
    "TIP147", "TIP2955", "MMDT3906", "BCX51", "BCX52", "BCX53", "MJ2955", "MJE2955", "MMBT2907",
    "MMBT3906", "MMBT4403", "MMBT5401", "MMBTA56", "MMBTA92", "S8550", "SS8550", "S9012", "S9015",
    "2SA", "2SB",
];
const NPN_PARTS: &[&str] = &[
    "2N2219", "2N2222", "2N3055", "2N3904", "2N4401", "2N5088", "2N5551", "MPSA05", "MPSA06",
    "MPSA13", "MPSA14", "MPSA18", "MPSA42", "MPSA43", "BC107", "BC108", "BC109", "BC182", "BC237",
    "BC337", "BC338", "BC54", "BC550", "BC817", "BC818", "BC84", "BC850", "BCP54", "BCP55",
    "BCP56", "BD135", "BD137", "BD139", "BD237", "BD241", "TIP29", "TIP31", "TIP41", "TIP100",
    "TIP102", "TIP120", "TIP121", "TIP122", "TIP142", "TIP3055", "MJE3055", "MMBT2222", "MMBT3904",
    "MMDT3904", "BCX54", "BCX55", "BCX56", "MMBT4401", "MMBT5551", "MMBTA06", "MMBTA42", "S8050",
    "SS8050", "S9013", "S9014", "2SC", "2SD",
];
const PMOS_PARTS: &[&str] = &[
    "BS250", "BSS84", "IRF9", "IRFR9", "IRLML5", "IRLML64", "IRLML22", "AO3401", "AO3407",
    "AO4407", "SI2301", "SI2305", "SI2307", "SI2323", "DMP", "FDN340", "FDN338", "FDN306",
    "AO3413", "AO3415", "BSH205", "CSD2", "NDS352", "NDS332P", "FQP27P06", "2SJ", "DMG2305",
    "DMG3415",
];
const NMOS_PARTS: &[&str] = &[
    "2N7000", "2N7002", "BS170", "BSS123", "BSS138", "IRF1", "IRF2", "IRF3", "IRF5", "IRF6",
    "IRF7", "IRF8", "IRFZ", "IRLZ", "IRLB", "IRL5", "IRLML25", "IRLML63", "IRLML00", "IRLML28",
    "AO3400", "AO3402", "AO3404", "SI2300", "SI2302", "SI2304", "DMN", "FDN337", "FQP30N06", "2SK",
    "DMG2302", "DMG3414", "AO3406", "AO3414", "AO3416", "CSD1", "CSD8", "JMSH",
];

/// The channel and the amps of `STF40N60M2` and `FQP27P06`: 40 A, N, 600 V.
fn channel_in_number(part: &str) -> Option<(Polarity, f64)> {
    let maker = part.bytes().take_while(u8::is_ascii_alphabetic).count();
    if !(2..=4).contains(&maker) {
        return None;
    }
    let rest = &part[maker..];
    let amps = rest.bytes().take_while(u8::is_ascii_digit).count();
    let mut after = rest[amps..].chars();
    let side = match after.next() {
        Some('N') => Polarity::N,
        Some('P') => Polarity::P,
        _ => return None,
    };
    (amps > 0 && after.take(2).filter(char::is_ascii_digit).count() == 2)
        .then(|| Some((side, rest[..amps].parse().ok()?)))?
}

pub(crate) fn is_known_mosfet(part: &str) -> bool {
    NMOS_PARTS
        .iter()
        .chain(PMOS_PARTS)
        .any(|p| part.starts_with(p))
}

fn polarity_of(class: ComponentClass, part: &str, hay: &str) -> Option<Polarity> {
    let named = |list: &[&str]| list.iter().any(|p| part.starts_with(p));
    let says = |list: &[&str]| list.iter().any(|k| hay.contains(k));
    let (p_side, n_side) = match class {
        ComponentClass::Bjt => (
            says(&["PNP"]) || named(PNP_PARTS),
            says(&["NPN"]) || named(NPN_PARTS),
        ),
        ComponentClass::Mosfet => (
            says(&["PMOS", "P-MOS", "P_MOS", "PCH", "P-CH"])
                || named(PMOS_PARTS)
                || channel_in_number(part).is_some_and(|(side, _)| side == Polarity::P),
            says(&["NMOS", "N-MOS", "N_MOS", "NCH", "N-CH"])
                || named(NMOS_PARTS)
                || channel_in_number(part).is_some_and(|(side, _)| side == Polarity::N),
        ),
        ComponentClass::Jfet => (
            says(&["PJF", "P-JF", "PCH", "P-CH"]),
            says(&[
                "NJF", "N-JF", "NCH", "N-CH", "2N3819", "2N5457", "2N5458", "J113", "J112", "BF245",
            ]),
        ),
        _ => return None,
    };
    match (p_side, n_side) {
        (true, false) => Some(Polarity::P),
        (false, true) => Some(Polarity::N),
        _ => None, // nothing said, or the symbol and the part number disagree
    }
}

/// `5.1` -> `5V1`, usable in a SPICE name.
fn volts_code(v: f64) -> String {
    format!("{v:.1}").replace('.', "V")
}

/// First voltage written as `5V1`, `3.3V` or `12V`.
fn written_volts(text: &str) -> Option<f64> {
    let b = text.as_bytes();
    (0..b.len()).find_map(|i| {
        if b[i] != b'V' {
            return None;
        }
        let start = (0..i)
            .rev()
            .take_while(|&k| b[k].is_ascii_digit() || b[k] == b'.')
            .last()?;
        let whole = &text[start..i];
        let frac: String = text[i + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let written = if frac.is_empty() || whole.contains('.') {
            whole.to_string()
        } else {
            format!("{whole}.{frac}")
        };
        written.parse().ok().filter(|v| (0.5..=400.0).contains(v))
    })
}

fn zener_volts(part: &str) -> Option<f64> {
    /// 1N4728 to 1N4764, in order.
    const SERIES_1N47: [f64; 37] = [
        3.3, 3.6, 3.9, 4.3, 4.7, 5.1, 5.6, 6.2, 6.8, 7.5, 8.2, 9.1, 10.0, 11.0, 12.0, 13.0, 15.0,
        16.0, 18.0, 20.0, 22.0, 24.0, 27.0, 30.0, 33.0, 36.0, 39.0, 43.0, 47.0, 51.0, 56.0, 62.0,
        68.0, 75.0, 82.0, 91.0, 100.0,
    ];
    if let Some(n) = part
        .strip_prefix("1N")
        .and_then(|r| r.get(..4))
        .and_then(|d| d.parse::<usize>().ok())
    {
        return n
            .checked_sub(4728)
            .and_then(|i| SERIES_1N47.get(i))
            .copied();
    }
    // `BZX84C12`, `BZT52-C3V3`: tolerance letter, then the voltage.
    let coded = part.strip_prefix("BZ").and_then(|rest| {
        let after = &rest[rest.rfind(['B', 'C'])? + 1..];
        let code: String = after
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == 'V')
            .collect();
        code.replace('V', ".").trim_end_matches('.').parse().ok()
    });
    coded
        .or_else(|| written_volts(part))
        .filter(|v| (1.0..=400.0).contains(v))
}

/// `LM7805`, `78L12`, `UA7815`: at most a short maker prefix, then 78, a grade, and the voltage.
fn volts_78xx(part: &str) -> Option<f64> {
    let at = part.find("78")?;
    if at > 2 || !part[..at].bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let digits: String = part[at + 2..]
        .trim_start_matches(['L', 'M', 'S', 'T'])
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    match digits.parse::<u8>() {
        Ok(v @ (5 | 6 | 8 | 9 | 10 | 12 | 15 | 18 | 24)) => Some(f64::from(v)),
        _ => None,
    }
}

pub(crate) fn is_78xx(part: &str) -> bool {
    volts_78xx(part).is_some()
}

/// Output voltage and dropout of a positive fixed regulator, from its part number in capitals.
#[must_use]
pub fn regulator_volts(part: &str) -> Option<(f64, f64)> {
    if let Some(v) = volts_78xx(part) {
        return Some((v, 2.0));
    }
    if part.contains("ADJ") || part.contains("79") {
        return None; // adjustable, or negative
    }
    written_volts(part)
        .or_else(|| {
            // `AMS1117-3.3`, `LD1117-50` is ambiguous, so only a decimal counts.
            part.split(['-', '_', ' '])
                .find_map(|t| t.contains('.').then(|| t.parse().ok()).flatten())
        })
        .filter(|v| (0.8..=24.0).contains(v))
        .map(|v| (v, 1.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(class: ComponentClass, part: &str, lib: &str) -> String {
        match match_model(class, part, lib, "", "") {
            ModelMatch::Exact(m) => m.name.to_string(),
            ModelMatch::StandIn { name, .. } => format!("~{name}"),
            ModelMatch::LeftOut { .. } => "-".to_string(),
        }
    }

    #[test]
    fn part_numbers_with_packages_and_alternatives_are_recognised() {
        for (text, model) in [
            ("TL072CD", "TL072"),
            ("LM358N", "LM358"),
            ("2N2222A", "2N2222"),
            ("1N5819S4(SOD-123)", "1N5819"),
            ("NE555P", "NE555"),
            ("BSS138LT1G", "BSS138"),
        ] {
            assert_eq!(
                curated_model_for_part(text).map(|m| m.name),
                Some(model),
                "{text}"
            );
        }
        for other in ["LM3581", "1N41480", "TPS62A02", "2N", "", "USB"] {
            assert!(curated_model_for_part(other).is_none(), "{other}");
        }
    }

    #[test]
    fn a_transistor_never_changes_polarity() {
        use ComponentClass::{Bjt, Jfet, Mosfet};
        assert_eq!(pick(Bjt, "MPSA92", "lib:MPSA92"), "~2N3906");
        assert_eq!(pick(Bjt, "MPSA42", "lib:MPSA42"), "~2N2222");
        assert_eq!(pick(Bjt, "BC817-40(SOT23)", "x:Q_NPN_BEC"), "~2N2222");
        assert_eq!(pick(Bjt, "XYZ1", "Device:Q"), "-");
        assert_eq!(pick(Bjt, "MPSA92", "Device:Q_NPN_BCE"), "-"); // symbol and part disagree
        assert_eq!(pick(Mosfet, "WPM2015-3/TR", "x:P-MOS+DIOD"), "~BS250P");
        assert_eq!(pick(Mosfet, "IRF9540", "x:Q"), "~FET_P_125M_S");
        assert_eq!(pick(Mosfet, "IRFZ44N", "x:Q"), "~FET_N_125M_S");
        assert_eq!(pick(Mosfet, "Q", "x:MOSFET"), "-");
        assert_eq!(pick(Jfet, "J175", "Device:Q_PJFET_DGS"), "-");
        assert_eq!(pick(Mosfet, "1N4148", "x:Q_NMOS"), "~2N7002"); // a diode is not a MOSFET
    }

    #[test]
    fn voltages_come_from_the_part_or_not_at_all() {
        use ComponentClass::{Regulator, Zener};
        for (part, model) in [
            ("BZX84C12", "~ZENER_12V0"),
            ("BZT52C3V3", "~ZENER_3V3"),
            ("1N4742A", "~ZENER_12V0"),
            ("5V6", "~ZENER_5V6"),
            ("BZX84C5V1", "BZX84C5V1"),
            ("D_Zener", "-"),
        ] {
            assert_eq!(pick(Zener, part, "Device:D_Zener"), model, "{part}");
        }
        for (part, model) in [
            ("LM7805", "LM7805"),
            ("LM7812CT", "~REG_12V0"),
            ("78L05", "~REG_5V0"),
            ("AMS1117-3.3", "~REG_3V3"),
            ("MCP1700-3302E", "-"),
            ("AP2112K-3.3", "~REG_3V3_55UA"),
            ("XYZ-3.3", "~REG_3V3_0UA"),
            ("AMS1117-ADJ", "-"),
            ("LM7905", "~REG_NEG_5V0"),
            ("TPS62A02ADRLR(SOT-563-6)", "-"),
        ] {
            assert_eq!(pick(Regulator, part, "Regulator_Linear:x"), model, "{part}");
        }
    }
}
