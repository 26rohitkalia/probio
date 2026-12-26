//! Buses, logic levels, and inputs that nothing drives.

use std::collections::BTreeMap;

use probio_core::value::ESeries;
use probio_core::NetId;
use probio_kicad::{ComponentClass, PinKind, PlacedPin, SchematicComponent};

use super::{amps, change, list, volts, Basis, Board, Draft, Grouped, NOTE, RISK};
use crate::regulators::{is_ground, neighbours, pin_name, pins_of};

pub(super) fn check(board: &mut Board) {
    i2c_pull_ups(board);
    open_inputs(board);
    logic_levels(board);
    over_supply(board);
}

fn has_word(text: &str, words: &[&str]) -> bool {
    text.to_ascii_uppercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| words.contains(&w.trim_end_matches(|c: char| c.is_ascii_digit())))
}

fn is_i2c_net(board: &Board, net: NetId) -> bool {
    const LINES: [&str; 2] = ["SDA", "SCL"];
    let name = board.net_name(net);
    // SPI boards call their clock SCLK or SCL; only a bus with both lines is I²C, which the pin
    // names of a chip settle.
    has_word(name, &LINES)
        || board
            .fitted_pins_on(net)
            .any(|p| LINES.contains(&pin_name(p).trim_end_matches(|c: char| c.is_ascii_digit())))
}

/// I²C lines are only ever pulled low. Without a resistor to the supply they never go high.
fn i2c_pull_ups(board: &mut Board) {
    let doc = board.doc;
    let mut checked = 0;
    let mut missing: Vec<(NetId, bool)> = Vec::new();
    for net in doc.nets.iter().filter(|n| !n.is_ground) {
        if !is_i2c_net(board, net.id) {
            continue;
        }
        let mut parts: Vec<_> = board
            .fitted_pins_on(net.id)
            .map(|p| p.component)
            .filter(|c| {
                matches!(
                    board.class[c.0 as usize],
                    ComponentClass::Subcircuit
                        | ComponentClass::Mcu
                        | ComponentClass::DnpMechanical
                )
            })
            .collect();
        parts.dedup();
        if parts.len() < 2 {
            continue; // not used as a bus here
        }
        checked += 1;
        let pulls: Vec<(&SchematicComponent, f64, f64)> =
            neighbours(doc, net.id, ComponentClass::Resistor)
                .filter(|(r, far)| board.fitted[r.id.0 as usize] && !is_ground(doc, *far))
                .filter_map(|(r, far)| {
                    let ohms = crate::regulators::ohms(r, board.input.edits)?;
                    Some((r, ohms, board.level(far)?.max))
                })
                .collect();
        let any_resistor = neighbours(doc, net.id, ComponentClass::Resistor)
            .any(|(r, far)| board.fitted[r.id.0 as usize] && !is_ground(doc, far));
        let leaves = parts
            .iter()
            .any(|c| board.class[c.0 as usize] == ComponentClass::DnpMechanical);
        let jumper = neighbours(doc, net.id, ComponentClass::Switch)
            .next()
            .is_some();
        if !any_resistor {
            if !jumper {
                missing.push((net.id, leaves));
            }
            continue;
        }
        let current: f64 = pulls.iter().map(|(_, ohms, v)| v / ohms).sum();
        if current > 0.0035 {
            let reference = first_part(board, net.id);
            let remedy = match pulls[..] {
                [(r, _, v)] => vec![change(&r.reference, ESeries::E24.at_least(v / 0.003))],
                _ => Vec::new(),
            };
            board.report_with(
                Draft {
                    rule: "i2c-pull-up",
                    severity: RISK,
                    basis: Basis::Calculated,
                    reference,
                    headline: format!("Pull-ups on {} are too strong", net.name),
                    why: format!(
                        "A chip has to sink {} to pull the line low. Standard I²C chips sink 3 mA.",
                        amps(current)
                    ),
                    fix: "Use larger resistors, or remove one if there are several on the line."
                        .to_string(),
                },
                remedy,
            );
        }
    }
    if !missing.is_empty() {
        let names: Vec<_> = missing
            .iter()
            .map(|(n, _)| board.describe(*n).into_owned())
            .collect();
        let leaves = missing.iter().all(|(_, l)| *l);
        let reference = first_part(board, missing[0].0);
        board.report(Draft {
            rule: "i2c-pull-up",
            severity: if leaves { NOTE } else { RISK },
            basis: Basis::Calculated,
            reference,
            headline: format!("No pull-up on {}", list(&names)),
            why: if leaves {
                "Chips on an I²C bus only pull it low. It leaves the board, so the resistors may be at the other end."
            } else {
                "Chips on an I²C bus only pull it low. Without a resistor to the supply it never goes high, unless a chip enables an internal pull-up."
            }
            .to_string(),
            fix: "Add 2.2 kΩ to 10 kΩ from each line to the supply of the bus.".to_string(),
        });
    }
    board.cover("I²C pull-ups", checked, Vec::new());
}

fn first_part<'a>(board: &Board<'a>, net: NetId) -> &'a str {
    let mut first = "";
    for pin in board.fitted_pins_on(net) {
        let comp = &board.doc.components[pin.component.0 as usize];
        if first.is_empty() || comp.reference.starts_with('U') {
            first = &comp.reference;
        }
    }
    first
}

/// Pins that decide whether a chip works at all.
fn is_control_pin(name: &str) -> bool {
    let name = name
        .trim_start_matches(['/', '!', '#'])
        .trim_end_matches(['#', 'N', 'B'])
        .trim_start_matches('N');
    matches!(
        name,
        "EN" | "E"
            | "ENABLE"
            | "CE"
            | "OE"
            | "SHD"
            | "SHDN"
            | "SHUTDOW"
            | "RST"
            | "RESET"
            | "CHIP_E"
            | "CHIP_EN"
            | "CHIP_PU"
    )
}

/// The reset pin of a microcontroller whose maker put a pull-up behind it.
fn holds_its_reset(symbol: &str, pin: &str) -> bool {
    let makers = [
        "MCU_ST_STM32",
        "MCU_Microchip_AT",
        "MCU_RaspberryPi",
        "MCU_Module:",
    ];
    makers.iter().any(|m| symbol.starts_with(m))
        && ["NRST", "RESET", "RUN"]
            .iter()
            .any(|name| pin.split('/').any(|p| p == *name))
}

/// Input pins with nothing on them, unless the sheet says that is on purpose.
fn open_inputs(board: &mut Board) {
    let doc = board.doc;
    let mut checked = 0;
    let mut open: Vec<(String, Vec<String>, bool)> = Vec::new();
    for chip in &board.chips {
        let mut names = Vec::new();
        let mut control = false;
        for pin in chip.pins(doc) {
            let name = pin_name(pin);
            let decides = is_control_pin(&name)
                && !matches!(
                    pin.kind,
                    PinKind::Output | PinKind::PowerOut | PinKind::NoConnect
                );
            let supply = pin.kind == PinKind::PowerIn;
            // A Pico or an Arduino connects its supplies inside, and what a debugger is plugged
            // into has a resistor in the chip.
            let inside = supply && chip.units[0].lib_id.starts_with("MCU_Module:");
            if inside
                || matches!(name.as_str(), "SWCLK" | "SWDIO")
                || holds_its_reset(&chip.units[0].lib_id, &name)
            {
                continue;
            }
            if !(decides || supply || pin.kind == PinKind::Input) {
                continue;
            }
            checked += 1;
            if pin.no_connect || !is_alone(board, pin) {
                continue;
            }
            let text = if name.is_empty() {
                format!("pin {}", pin.number)
            } else {
                pin.name.clone()
            };
            if !names.contains(&text) {
                names.push(text);
            }
            control |= decides || supply;
        }
        if !names.is_empty() {
            open.push((chip.reference().to_string(), names, control));
        }
    }
    for (reference, names, control) in open {
        board.report(Draft {
            rule: "open-input",
            severity: if control { RISK } else { NOTE },
            basis: Basis::Calculated,
            reference: &reference,
            headline: format!(
                "{} {} connected to nothing",
                list(&names),
                if names.len() == 1 { "is" } else { "are" }
            ),
            why: "An open input picks up noise and can take any level, unless the chip has a resistor inside.".to_string(),
            fix: "Tie it to a supply or ground, or put a no-connect cross on it if the datasheet allows it to be open.".to_string(),
        });
    }
    board.cover(
        "Inputs, enable and supply pins left open",
        checked,
        Vec::new(),
    );
}

/// Nothing else that is fitted shares the pin's net.
fn is_alone(board: &Board, pin: &PlacedPin) -> bool {
    pin.net.map_or(true, |net| {
        !is_ground(board.doc, net)
            && board.rail(net).is_none()
            && !board.fitted_pins_on(net).any(|p| p.id != pin.id)
    })
}

/// Chips with different supplies wired straight together.
fn logic_levels(board: &mut Board) {
    let doc = board.doc;
    let mut supply: BTreeMap<u32, (usize, f64)> = BTreeMap::new();
    for (k, chip) in board.chips.iter().enumerate() {
        if !matches!(chip.class, ComponentClass::Subcircuit | ComponentClass::Mcu) {
            continue;
        }
        if let Some(v) = board.single_supply(chip).filter(|v| *v <= 6.0) {
            for unit in &chip.units {
                supply.insert(unit.id.0, (k, v));
            }
        }
    }
    let mut checked = 0;
    // Driving chip and listening chip, with the nets between them.
    let mut clashes: Grouped<(usize, usize), NetId> = BTreeMap::new();
    for net in doc.nets.iter().filter(|n| !n.is_ground) {
        if is_i2c_net(board, net.id) || board.rail(net.id).is_some() {
            continue;
        }
        let pins: Vec<(&PlacedPin, usize, f64)> = board
            .fitted_pins_on(net.id)
            .filter(|p| !board.is_supply_pin(p))
            .filter_map(|p| supply.get(&p.component.0).map(|&(k, v)| (p, k, v)))
            .collect();
        for (driver, a, va) in &pins {
            if !matches!(driver.kind, PinKind::Output | PinKind::TriState) {
                continue; // a two-way pin may never drive
            }
            for (listener, b, vb) in &pins {
                if a == b || !matches!(listener.kind, PinKind::Input | PinKind::Bidirectional) {
                    continue;
                }
                checked += 1;
                if *va > vb + 0.6 || *va < 0.65 * vb {
                    clashes.entry((*a, *b)).or_default().push(net.id);
                }
            }
        }
    }
    for ((a, b), nets) in clashes {
        let volts_of = |k: usize| supply.values().find(|(i, _)| *i == k).map_or(0.0, |s| s.1);
        let (va, vb) = (volts_of(a), volts_of(b));
        let (from, to) = (board.chips[a].reference(), board.chips[b].reference());
        let mut names: Vec<_> = nets
            .iter()
            .map(|n| board.describe(*n).into_owned())
            .collect();
        names.dedup();
        let too_high = va > vb;
        board.report(Draft {
            rule: "logic-level",
            severity: if too_high { RISK } else { NOTE },
            basis: Basis::Calculated,
            reference: to,
            headline: format!(
                "Gets {} signals from {from}, but runs on {}",
                volts(va),
                volts(vb)
            ),
            why: if too_high {
                format!(
                    "On {}. Most inputs are limited to the supply voltage of the chip.",
                    list(&names)
                )
            } else {
                format!(
                    "On {}. Many chips need 70 % of their supply for a high level.",
                    list(&names)
                )
            },
            fix: "Check the input levels in the datasheet, or add a level shifter.".to_string(),
        });
    }
    board.cover("Logic levels between supplies", checked, Vec::new());
}

/// A current monitor senses a supply that is often above its own, and its sense pins are made for it.
fn is_sense_pin(value: &str, pin: &str) -> bool {
    const MONITORS: [&str; 20] = [
        "INA138", "INA139", "INA168", "INA169", "INA18", "INA19", "INA20", "INA21", "INA22",
        "INA23", "INA24", "INA28", "INA29", "INA322", "PAC19", "LTC294", "MAX4080", "MAX4081",
        "MAX4372", "MAX9938",
    ];
    let (value, pin) = (value.to_ascii_uppercase(), pin.to_ascii_uppercase());
    // The INA217 is an amplifier for microphones.
    MONITORS.iter().any(|m| value.starts_with(m))
        && !value.starts_with("INA217")
        && !pin.starts_with("INT")
        && ["IN", "VIN", "SENSE", "VSENSE", "VBUS", "RS"]
            .iter()
            .any(|p| pin.starts_with(p))
}

/// Signals that go above the supply of the chip they enter.
fn over_supply(board: &mut Board) {
    let doc = board.doc;
    if !board.input.plot.is_some_and(|p| !p.is_complex) {
        return;
    }
    let mut checked = 0;
    let mut found = Vec::new();
    for chip in &board.chips {
        // A simulated microcontroller has its pins checked in more detail.
        if chip.class != ComponentClass::Subcircuit {
            continue;
        }
        let Some(supply) = board.single_supply(chip).filter(|v| *v <= 6.0) else {
            continue;
        };
        for pin in chip.pins(doc) {
            if !matches!(pin.kind, PinKind::Input | PinKind::Bidirectional) {
                continue;
            }
            let Some(net) = pin.net.filter(|n| !is_ground(doc, *n)) else {
                continue;
            };
            let Some(level) = board.simulated(net) else {
                continue;
            };
            if is_sense_pin(&doc.components[pin.component.0 as usize].value, &pin.name) {
                continue;
            }
            checked += 1;
            if level.max > supply + 0.5 {
                found.push((
                    chip.reference().to_string(),
                    pin.name.clone(),
                    level.max,
                    supply,
                ));
            }
        }
    }
    for (reference, pin, reached, supply) in found {
        board.report(Draft {
            rule: "pin-voltage",
            severity: RISK,
            basis: Basis::Simulated,
            reference: &reference,
            headline: format!("{pin} reaches {}", volts(reached)),
            why: format!(
                "The chip runs on {}. The usual limit is 0.5 V above that.",
                volts(supply)
            ),
            fix: "Lower the voltage with a divider, or check that this pin tolerates it."
                .to_string(),
        });
    }
    board.cover("Signals within each chip's supply", checked, Vec::new());
}

/// Relay and motor coils switched by a transistor need a path for their current when it opens.
pub(super) fn coils(board: &mut Board) {
    let doc = board.doc;
    let mut checked = 0;
    let mut bare = Vec::new();
    for (i, comp) in doc.components.iter().enumerate() {
        let lib = comp.lib_id.to_ascii_uppercase();
        if !board.fitted[i]
            || !["RELAY", "MOTOR", "SOLENOID"]
                .iter()
                .any(|k| lib.contains(k))
        {
            continue;
        }
        let switched = pins_of(doc, comp).filter_map(|p| p.net).find(|n| {
            !is_ground(doc, *n)
                && board.rail(*n).is_none()
                && board.fitted_pins_on(*n).any(|p| {
                    matches!(
                        board.class[p.component.0 as usize],
                        ComponentClass::Bjt | ComponentClass::Mosfet
                    )
                })
        });
        let Some(net) = switched else { continue };
        checked += 1;
        if !board
            .fitted_pins_on(net)
            .any(|p| board.class[p.component.0 as usize].is_diode())
        {
            bare.push((comp.reference.clone(), net));
        }
    }
    for (reference, net) in bare {
        board.report(Draft {
            rule: "coil-diode",
            severity: RISK,
            basis: Basis::Calculated,
            reference: &reference,
            headline: "No diode across its coil".to_string(),
            why: format!("When the transistor on {} turns off, the coil voltage rises until a part breaks down.", board.describe(net)),
            fix: "Add a diode across the coil, cathode to the supply.".to_string(),
        });
    }
    board.cover("Diodes across switched coils", checked, Vec::new());
}
