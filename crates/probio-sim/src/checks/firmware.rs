//! Whether the programs on the chips ran, and how much of what they use is simulated.

use super::{Basis, Board, PROBLEM};
use crate::CircuitLintFinding;

pub(super) fn check(board: &mut Board) {
    let mut skipped = Vec::new();
    for mcu in board.input.mcus {
        for part in &mcu.not_simulated {
            skipped.push(format!("{}: not simulated: {part}", mcu.reference));
        }
        let Some(fault) = &mcu.fault else {
            continue;
        };
        let place = mcu
            .pc_symbol
            .as_ref()
            .map_or_else(String::new, |s| format!(" (in {s})"));
        board.findings.push(CircuitLintFinding {
            reference: mcu.reference.clone(),
            severity: PROBLEM.to_string(),
            headline: "Its firmware crashes".to_string(),
            explanation: format!("After that it does nothing: {fault}{place}."),
            rule: "firmware-crash".to_string(),
            basis: Basis::Simulated,
            fix: "Look at that place in the program. If it runs on the real chip, the file may be \
                  for another one, or use a part of it that Probio does not simulate."
                .to_string(),
            place: None,
            remedy: Vec::new(),
        });
    }
    board.cover("Firmware", board.input.mcus.len(), skipped);
}
