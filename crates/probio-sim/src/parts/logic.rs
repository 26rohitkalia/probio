//! Logic gates, buffers and analog switches of the 74 and 4000 families, at the supply they have on
//! the board. Chips that remember something are simulated as devices, not here.

use probio_kicad::{PinKind, SchematicComponent};

use super::{above, find, Lines, Pin, Placed};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    And,
    Or,
    Xor,
}

/// What a gate does: how it joins its inputs, whether it inverts, and how it reads and drives.
#[derive(Debug, Clone, Copy)]
struct Kind {
    gate: Gate,
    inverts: bool,
    schmitt: bool,
    open_drain: bool,
}

/// The number that says what a chip of these families does: `74HC1G14` and `SN74LVC14A` are a `14`,
/// `CD4011BE` is a `4011`.
pub(crate) fn function_of(part: &str) -> Option<u32> {
    let up = part.trim().to_ascii_uppercase();
    let makers = [
        "", "SN", "MC", "DM", "MM", "CD", "M", "TC", "HD", "NC7", "U",
    ];
    let start = up.find("74").filter(|&at| makers.contains(&&up[..at]));
    if let Some(at) = start {
        let rest = &up[at + 2..];
        let after = rest.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        let families = [
            "HC", "HCT", "LS", "LVC", "AHC", "AHCT", "LV", "AC", "ACT", "ALS", "F", "S", "AUP",
            "VHC", "VHCT", "LVX", "AUC", "ABT", "LVT", "",
        ];
        let family = &rest[..rest.len() - after.len()];
        if !families.contains(&family) {
            return None;
        }
        // `1G`, `2G` and `3G`: so many gates in a small package.
        let after = ["1G", "2G", "3G"]
            .iter()
            .find_map(|g| after.strip_prefix(g))
            .unwrap_or(after);
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        return digits.parse().ok();
    }
    let at = up.find('4').filter(|&at| at <= 3)?;
    if !["", "CD", "HEF", "MC1", "HCF", "TC"].contains(&&up[..at]) {
        return None;
    }
    let digits: String = up[at..].chars().take_while(char::is_ascii_digit).collect();
    (digits.len() == 4 || digits.len() == 5)
        .then(|| digits.parse().ok())
        .flatten()
}

fn kind_of(function: u32) -> Option<Kind> {
    use Gate::{And, Or, Xor};
    let kind = |gate, inverts| Kind {
        gate,
        inverts,
        schmitt: false,
        open_drain: false,
    };
    let schmitt = |k: Kind| Kind { schmitt: true, ..k };
    let open = |k: Kind| Kind {
        open_drain: true,
        ..k
    };
    Some(match function {
        // One input is an inverter, or with no inversion a buffer.
        0 | 4 | 10 | 20 | 30 | 4011 | 4012 | 4023 | 4049 | 4069 => kind(And, true),
        1 | 3 | 5 | 6 => open(kind(And, true)),
        8 | 11 | 21 | 34 | 125 | 126 | 4010 | 4050 | 4073 | 4081 | 4082 => kind(And, false),
        2 | 27 | 4001 | 4002 | 4025 => kind(Or, true),
        32 | 4071 | 4072 | 4075 => kind(Or, false),
        86 | 4030 | 4070 => kind(Xor, false),
        4077 | 7266 => kind(Xor, true),
        7 => open(kind(And, false)),
        14 | 132 | 4093 | 4584 | 40106 => schmitt(kind(And, true)),
        17 => schmitt(kind(And, false)),
        _ => return None,
    })
}

/// The supply of a chip: its two nodes, and whether it had to be assumed.
struct Supply {
    plus: String,
    minus: String,
    assumed: bool,
}

const PLUS: &[&str] = &["VCC", "VDD", "V+"];
const MINUS: &[&str] = &["GND", "VSS"];

fn supply(chip: &[Pin], out: &mut Lines) -> Supply {
    match (find(chip, PLUS), find(chip, MINUS)) {
        (Some(p), m) if p.net.is_some() => Supply {
            plus: p.node.clone(),
            minus: m
                .filter(|m| m.net.is_some())
                .map_or("0".to_string(), |m| m.node.clone()),
            assumed: false,
        },
        // Many schematics leave out the unit with the supply pins.
        _ => {
            let plus = out.inner("vcc");
            out.add('V', &format!("{plus} 0 dc 5"));
            Supply {
                plus,
                minus: "0".to_string(),
                assumed: true,
            }
        }
    }
}

const ASSUMED: &str = "its supply isn't drawn; taken to be 5 V";

impl Supply {
    fn note(&self) -> Option<String> {
        self.assumed.then(|| ASSUMED.to_string())
    }

    /// Volts between its supply pins, never zero.
    fn volts(&self) -> String {
        format!("max(0.5,v({},{}))", self.plus, self.minus)
    }

    /// An input as 0 or 1, read at half of the supply.
    fn reads(&self, pin: &str) -> String {
        above(
            &format!("v({pin},{})/{}", self.minus, self.volts()),
            "0.5",
            25.0,
        )
    }
}

fn is_output(pin: &Pin) -> bool {
    matches!(
        pin.kind,
        PinKind::Output | PinKind::TriState | PinKind::OpenCollector
    )
}

fn is_power(pin: &Pin) -> bool {
    PLUS.contains(&pin.name.as_str())
        || MINUS.contains(&pin.name.as_str())
        || pin.name == "VEE"
        || matches!(pin.kind, PinKind::PowerIn | PinKind::NoConnect)
        || pin.name == "NC"
}

pub(super) fn place(
    comp: &SchematicComponent,
    own: &[Pin],
    chip: &[Pin],
    safe_ref: &str,
) -> Option<Placed> {
    let function = function_of(&comp.value)
        .or_else(|| function_of(comp.lib_id.rsplit(':').next().unwrap_or("")))?;
    let mut out = Lines::new(safe_ref);
    let signals: Vec<&Pin> = own.iter().filter(|p| !is_power(p)).collect();
    if signals.is_empty() {
        // The unit with the supply pins: what the chip takes at rest is next to nothing.
        let known = kind_of(function).is_some() || matches!(function, 4066 | 4016);
        return known.then(|| out.done(None));
    }
    if let Some(kind) = kind_of(function) {
        return gate(function, kind, &signals, chip, out);
    }
    match function {
        // Four switches, one per unit: the two unnamed pins that are no input.
        4016 | 4066 => {
            let control = signals.iter().find(|p| p.kind == PinKind::Input)?;
            let ends: Vec<&&Pin> = signals
                .iter()
                .filter(|p| p.number != control.number)
                .collect();
            let [a, b] = ends[..] else { return None };
            let s = supply(chip, &mut out);
            contact(&mut out, &a.node, &b.node, &s.reads(&control.node));
            Some(out.done(s.note()))
        }
        4051 => multiplexer(&signals, chip, out),
        4053 => changeover(&signals, chip, out),
        138 => decoder(&signals, chip, out),
        240 | 241 | 244 => buffers(function, &signals, chip, out),
        245 => transceiver(&signals, chip, out),
        _ => None,
    }
}

fn contact(out: &mut Lines, a: &str, b: &str, closed: &str) {
    out.add('B', &format!("{a} {b} I=v({a},{b})*(1e-9+{closed}/80)"));
}

/// Drives a pin with a level from 0 to 1, a few nanoseconds later. `enabled` is 0 to let go of it.
fn drive(out: &mut Lines, s: &Supply, pin: &str, level: &str, enabled: Option<&str>, open: bool) {
    let n = out.text.len();
    let (raw, late) = (out.inner(&format!("y{n}")), out.inner(&format!("q{n}")));
    out.add('B', &format!("{raw} 0 V={level}"));
    out.resistor(&raw, &late, 1e3);
    out.add('C', &format!("{late} 0 7p"));
    let (plus, minus) = (&s.plus, &s.minus);
    let on = enabled.map_or(String::new(), |e| format!("*{e}"));
    if open {
        out.add(
            'B',
            &format!("{pin} {minus} I=v({pin},{minus})*(1e-9+(1-v({late})){on}/40)"),
        );
        return;
    }
    // What a high output gives comes out of the supply.
    out.add(
        'B',
        &format!("{plus} {pin} I=v({plus},{pin})*(1e-9+max(0,v({late})){on}/45)"),
    );
    out.add(
        'B',
        &format!("{pin} {minus} I=v({pin},{minus})*(1e-9+max(0,1-v({late})){on}/45)"),
    );
}

fn gate(
    function: u32,
    kind: Kind,
    signals: &[&Pin],
    chip: &[Pin],
    mut out: Lines,
) -> Option<Placed> {
    let mut ordered = signals.to_vec();
    ordered.sort_by_key(|p| p.number.parse::<u32>().unwrap_or(u32::MAX));
    let mut outputs: Vec<&Pin> = ordered.iter().copied().filter(|p| is_output(p)).collect();
    if outputs.is_empty() {
        // Symbols without pin types: the output comes last, but first on a 02.
        outputs.push(if matches!(function, 2 | 1) {
            ordered.first()?
        } else {
            ordered.last()?
        });
    }
    let inputs: Vec<&Pin> = ordered
        .iter()
        .copied()
        .filter(|p| !outputs.iter().any(|o| o.number == p.number))
        .collect();
    let s = supply(chip, &mut out);
    // A whole chip in one symbol has several gates: `1A` and `2A`, not told apart here.
    let [output] = outputs[..] else { return None };
    let enable = matches!(function, 125 | 126)
        .then(|| {
            inputs
                .iter()
                .copied()
                .find(|p| p.name.contains("OE") || p.name == "G" || p.name == "E")
                .or_else(|| inputs.first().copied())
        })
        .flatten();
    let inputs: Vec<&Pin> = inputs
        .into_iter()
        .filter(|p| enable.map_or(true, |e| e.number != p.number))
        .collect();
    if inputs.is_empty() {
        return None;
    }
    let read: Vec<String> = inputs
        .iter()
        .enumerate()
        .map(|(k, p)| {
            if !kind.schmitt {
                return s.reads(&p.node);
            }
            // Its level is lower on the way down than on the way up. Not in the operating point,
            // which would be the balance between the two: an oscillator would rest there for ever.
            let state = out.inner(&format!("s{k}"));
            let target = out.inner(&format!("t{k}"));
            let high = above(
                &format!("v({},{})/{}", p.node, s.minus, s.volts()),
                &format!("0.6-0.2*v({state})*min(1,time*1e9)"),
                60.0,
            );
            out.add('B', &format!("{target} 0 V={high}"));
            out.resistor(&target, &state, 1e3);
            out.add('C', &format!("{state} 0 3p"));
            format!("v({state})")
        })
        .collect();
    let joined = match kind.gate {
        Gate::And => read.join("*"),
        Gate::Or => format!(
            "(1-{})",
            read.iter()
                .map(|r| format!("(1-{r})"))
                .collect::<Vec<_>>()
                .join("*")
        ),
        Gate::Xor => read[1..]
            .iter()
            .fold(read[0].clone(), |a, b| format!("({a}+{b}-2*{a}*{b})")),
    };
    let level = if kind.inverts {
        format!("1-{joined}")
    } else {
        joined
    };
    let enabled = enable.map(|e| {
        let on = s.reads(&e.node);
        if function == 125 {
            format!("(1-{on})")
        } else {
            on
        }
    });
    drive(
        &mut out,
        &s,
        &output.node,
        &level,
        enabled.as_deref(),
        kind.open_drain,
    );
    Some(out.done(s.note()))
}

/// 1 when these inputs together say `value`, first one lowest.
fn says(s: &Supply, inputs: &[&str], value: usize) -> String {
    inputs
        .iter()
        .enumerate()
        .map(|(bit, pin)| {
            let on = s.reads(pin);
            if value >> bit & 1 == 1 {
                on
            } else {
                format!("(1-{on})")
            }
        })
        .collect::<Vec<_>>()
        .join("*")
}

fn named<'a>(pins: &[&'a Pin], names: &[&str]) -> Option<&'a str> {
    names
        .iter()
        .find_map(|n| pins.iter().find(|p| p.name == *n))
        .map(|p| p.node.as_str())
}

/// 4051: one of eight to a common pin.
fn multiplexer(signals: &[&Pin], chip: &[Pin], mut out: Lines) -> Option<Placed> {
    let old = named(signals, &["X0"]).is_some();
    let (common, select, inhibit) = if old {
        (
            named(signals, &["X"])?,
            [
                named(signals, &["A"])?,
                named(signals, &["B"])?,
                named(signals, &["C"])?,
            ],
            named(signals, &["INH"])?,
        )
    } else {
        (
            named(signals, &["A", "Z", "COM"])?,
            [
                named(signals, &["S0"])?,
                named(signals, &["S1"])?,
                named(signals, &["S2"])?,
            ],
            named(signals, &["E", "INH"])?,
        )
    };
    let s = supply(chip, &mut out);
    for k in 0..8 {
        let end = named(
            signals,
            &[&format!("X{k}"), &format!("A{k}"), &format!("Y{k}")],
        )?;
        let closed = format!("(1-{})*{}", s.reads(inhibit), says(&s, &select, k));
        contact(&mut out, common, end, &closed);
    }
    Some(out.done(s.note()))
}

/// 4053: three changeover switches.
fn changeover(signals: &[&Pin], chip: &[Pin], mut out: Lines) -> Option<Placed> {
    let s = supply(chip, &mut out);
    let inhibit = named(signals, &["INH", "E"])?;
    for (pole, select) in [("X", "A"), ("Y", "B"), ("Z", "C")] {
        let common = named(signals, &[pole])?;
        let select = named(signals, &[select])?;
        for k in 0..2 {
            let end = named(signals, &[&format!("{pole}{k}")])?;
            let closed = format!("(1-{})*{}", s.reads(inhibit), says(&s, &[select], k));
            contact(&mut out, common, end, &closed);
        }
    }
    Some(out.done(s.note()))
}

/// 138: one of eight outputs low.
fn decoder(signals: &[&Pin], chip: &[Pin], mut out: Lines) -> Option<Placed> {
    let select = [
        named(signals, &["A0", "A"])?,
        named(signals, &["A1", "B"])?,
        named(signals, &["A2", "C"])?,
    ];
    // Its enable pins are numbered from 0 by some and from 1 by others.
    let [first, second, high] = [["E0", "E1", "E2"], ["E1", "E2", "E3"], ["G2A", "G2B", "G1"]]
        .into_iter()
        .find_map(|[a, b, c]| {
            Some([
                named(signals, &[a])?,
                named(signals, &[b])?,
                named(signals, &[c])?,
            ])
        })?;
    let s = supply(chip, &mut out);
    let on = out.inner("on");
    let enabled = format!(
        "(1-{})*(1-{})*{}",
        s.reads(first),
        s.reads(second),
        s.reads(high)
    );
    out.add('B', &format!("{on} 0 V={enabled}"));
    for k in 0..8 {
        let output = named(signals, &[&format!("Y{k}"), &format!("O{k}")])?;
        let level = format!("1-v({on})*{}", says(&s, &select, k));
        drive(&mut out, &s, output, &level, None, false);
    }
    Some(out.done(s.note()))
}

/// 240, 241 and 244: two groups of four buffers.
fn buffers(function: u32, signals: &[&Pin], chip: &[Pin], mut out: Lines) -> Option<Placed> {
    let s = supply(chip, &mut out);
    for group in 1..=2 {
        let enable = named(
            signals,
            &[
                &format!("{group}OE"),
                &format!("OE{group}"),
                &format!("{group}G"),
            ],
        )?;
        let on = s.reads(enable);
        let enabled = if function == 241 && group == 2 {
            on
        } else {
            format!("(1-{on})")
        };
        for k in 0..4 {
            let input = named(signals, &[&format!("{group}A{k}")])?;
            let output = named(signals, &[&format!("{group}Y{k}")])?;
            let on = s.reads(input);
            let level = if function == 240 {
                format!("1-{on}")
            } else {
                on
            };
            drive(&mut out, &s, output, &level, Some(&enabled), false);
        }
    }
    Some(out.done(s.note()))
}

/// 245: eight wires in one direction or the other.
fn transceiver(signals: &[&Pin], chip: &[Pin], mut out: Lines) -> Option<Placed> {
    let direction = named(signals, &["A->B", "DIR"])?;
    let enable = named(signals, &["CE", "OE", "G"])?;
    let s = supply(chip, &mut out);
    let (forth, on) = (s.reads(direction), format!("(1-{})", s.reads(enable)));
    let first = usize::from(named(signals, &["A0"]).is_none());
    for k in first..first + 8 {
        let a = named(signals, &[&format!("A{k}")])?;
        let b = named(signals, &[&format!("B{k}")])?;
        drive(
            &mut out,
            &s,
            b,
            &s.reads(a),
            Some(&format!("{on}*{forth}")),
            false,
        );
        drive(
            &mut out,
            &s,
            a,
            &s.reads(b),
            Some(&format!("{on}*(1-{forth})")),
            false,
        );
    }
    Some(out.done(s.note()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_of_a_logic_chip_is_found_in_its_name() {
        for (part, function) in [
            ("74HC04", Some(4)),
            ("SN74LVC1G14DBV", Some(14)),
            ("74LVC2G04", Some(4)),
            ("74LS00", Some(0)),
            ("7400", Some(0)),
            ("CD4011BE", Some(4011)),
            ("CD40106", Some(40106)),
            ("4066", Some(4066)),
            ("HEF4053B", Some(4053)),
            ("74HC4051", Some(4051)),
            ("LM741", None),
            ("1N4148", None),
            ("4N25", None),
            ("24LC256", None),
        ] {
            assert_eq!(function_of(part), function, "{part}");
        }
    }
}
