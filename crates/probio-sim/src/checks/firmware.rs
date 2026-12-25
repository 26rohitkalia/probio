//! Whether the programs on the chips ran, how much of what they use is simulated, and whether the
//! chips they call answer.

use std::collections::{BTreeMap, BTreeSet};

use probio_core::NetId;
use probio_mcu::DeviceState;

use super::{list, Basis, Board, PROBLEM, RISK};
use crate::parts::clean_name;
use crate::CircuitLintFinding;

pub(super) fn check(board: &mut Board) {
    let mut skipped = Vec::new();
    for mcu in &board.input.chips.mcus {
        for part in &mcu.not_simulated {
            skipped.push(format!("{}: not simulated: {part}", mcu.reference));
        }
        for mistake in &mcu.mistakes {
            // Either the program or the board can be the one that is wrong about the crystal.
            let (headline, fix) = if mistake.contains("crystal") {
                (
                    "Its program is for another clock than the board has",
                    "Put the crystal on the board that the program is for, or build the program \
                     for the clock the board has.",
                )
            } else {
                (
                    "Its firmware sets the chip up wrongly",
                    "The real chip behaves the same way. Correct it where the program starts.",
                )
            };
            board.findings.push(CircuitLintFinding {
                reference: mcu.reference.clone(),
                severity: RISK.to_string(),
                headline: headline.to_string(),
                explanation: format!("In this program {mistake}."),
                rule: "firmware-setup".to_string(),
                basis: Basis::Simulated,
                fix: fix.to_string(),
                place: None,
                remedy: Vec::new(),
            });
        }
        let Some(fault) = &mcu.fault else {
            continue;
        };
        let place = mcu
            .pc_symbol
            .as_ref()
            .map_or_else(String::new, |s| format!(" (in {s})"));
        let boots_elsewhere = fault.contains("BOOT0");
        let (headline, explanation, fix) = if boots_elsewhere {
            (
                "Its program does not start",
                format!("After reset {fault}."),
                "Pull BOOT0 to ground with 10k. A jumper or button to the supply is only for \
                 loading a program over the serial port or USB.",
            )
        } else {
            (
                "Its firmware crashes",
                format!("After that it does nothing: {fault}{place}."),
                "Look at that place in the program. If it runs on the real chip, the file may be \
                 for another one, or use a part of it that Probio does not simulate.",
            )
        };
        board.findings.push(CircuitLintFinding {
            reference: mcu.reference.clone(),
            severity: PROBLEM.to_string(),
            headline: headline.to_string(),
            explanation,
            rule: "firmware-crash".to_string(),
            basis: Basis::Simulated,
            fix: fix.to_string(),
            place: None,
            remedy: Vec::new(),
        });
    }
    board.cover("Firmware", board.input.chips.mcus.len(), skipped);
    addresses(board);
}

/// Chips on one I²C bus with the same address, and calls that nobody answers.
fn addresses(board: &mut Board) {
    let mut buses: BTreeMap<NetId, Vec<&DeviceState>> = BTreeMap::new();
    for device in &board.input.chips.devices {
        if device.address.is_none() {
            continue;
        }
        let doc = board.input.doc;
        let data = doc
            .components
            .iter()
            .filter(|c| c.reference == device.reference)
            .flat_map(|c| &c.pins)
            .filter_map(|p| doc.pins.get(p.0 as usize))
            .find(|p| matches!(clean_name(&p.name).as_str(), "SDA" | "SDI"))
            .and_then(|p| p.net);
        if let Some(net) = data {
            buses.entry(net).or_default().push(device);
        }
    }
    let count = buses.values().map(Vec::len).sum();
    for devices in buses.values() {
        let mut taken: BTreeMap<u8, Vec<&str>> = BTreeMap::new();
        for device in devices {
            if let Some(address) = device.address {
                taken.entry(address).or_default().push(&device.reference);
            }
        }
        for (address, chips) in taken.iter().filter(|(_, chips)| chips.len() > 1) {
            board.findings.push(CircuitLintFinding {
                reference: chips[0].to_string(),
                severity: PROBLEM.to_string(),
                headline: format!("{} have the same I²C address", list(chips)),
                explanation: format!(
                    "They all answer at 0x{address:02X}, over each other, and none can be talked to by itself."
                ),
                rule: "i2c-address".to_string(),
                basis: Basis::Simulated,
                fix: "Wire the address pins of one of them differently.".to_string(),
                place: None,
                remedy: Vec::new(),
            });
        }
        // A program that calls so many is looking for what is there.
        let looks_around = devices.iter().any(|d| d.other_addresses.len() >= 8);
        // A memory may have more addresses than its first one, and says so by being called.
        let called: BTreeSet<u8> = devices
            .iter()
            .flat_map(|d| d.other_addresses.iter().copied())
            .collect();
        let silent: Vec<String> = called
            .iter()
            .filter(|a| !taken.contains_key(a))
            .filter(|a| devices.iter().all(|d| d.other_addresses.contains(a)))
            .map(|a| format!("0x{a:02X}"))
            .collect();
        if silent.is_empty() || looks_around {
            continue;
        }
        let there: Vec<String> = taken
            .iter()
            .map(|(a, chips)| format!("{} is at 0x{a:02X}", chips[0]))
            .collect();
        board.findings.push(CircuitLintFinding {
            reference: devices[0].reference.clone(),
            severity: RISK.to_string(),
            headline: format!("Nobody answers at I²C address {}", list(&silent)),
            explanation: format!(
                "The program calls it, but on this bus {}.",
                there.join(" and ")
            ),
            rule: "i2c-address".to_string(),
            basis: Basis::Simulated,
            fix: "Use the address of the chip in the program, or wire its address pins to the one \
                  the program calls."
                .to_string(),
            place: None,
            remedy: Vec::new(),
        });
    }
    board.cover("I²C addresses", count, Vec::new());
}
