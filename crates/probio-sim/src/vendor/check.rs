//! What a library offers, and whether ngspice takes a part of it.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::Serialize;

use super::{dialect, Kind, Library, LibraryError};
use crate::worker_client::WarmWorkerClient;

/// A part as a library describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PartInfo {
    pub name: String,
    /// `SUBCKT`, or the kind of the model such as `NPN`.
    pub kind: String,
    /// In the order of a call.
    pub pins: Vec<String>,
    /// Pins that follow those and may stay open, such as the supply of a gate.
    pub optional: Vec<String>,
    /// The remarks beside it, which often say what the pins are.
    pub about: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PartCheck {
    pub name: String,
    /// Why it can't be simulated.
    pub problem: Option<String>,
    /// ngspice reads it but finds no operating point for it alone, without a supply. In its circuit
    /// it may well work.
    pub unsettled: bool,
    /// Parameters of its models that do nothing in ngspice.
    pub ignored: Vec<String>,
}

impl Library {
    /// The parts in the order of the file.
    #[must_use]
    pub fn catalogue(&self) -> Vec<PartInfo> {
        let mut seen = BTreeSet::new();
        self.parts()
            .filter(|n| seen.insert(super::key(n)))
            .filter_map(|n| self.info(n))
            .collect()
    }

    #[must_use]
    pub fn info(&self, name: &str) -> Option<PartInfo> {
        if let Some(part) = self.find(Kind::Subcircuit, name) {
            let (pins, optional) = self.pins(name).unwrap_or_default();
            return Some(PartInfo {
                name: part.name.clone(),
                kind: "SUBCKT".to_string(),
                pins,
                optional,
                about: part.lines[0].about.clone(),
            });
        }
        let part = self.find(Kind::Model, name)?;
        let kind = dialect::kind_of(self, name).unwrap_or_default();
        let (_, pins) = terminals(&kind).unwrap_or(('X', &[]));
        Some(PartInfo {
            name: part.name.clone(),
            pins: pins.iter().map(ToString::to_string).collect(),
            kind: kind.to_uppercase(),
            optional: Vec::new(),
            about: part.lines[0].about.clone(),
        })
    }

    /// A circuit of this part alone, with a megohm from each pin to ground. None for a model that
    /// is no part, such as that of a gate.
    ///
    /// # Errors
    /// The first line that has no counterpart in ngspice.
    fn alone_in_circuit(&self, name: &str) -> Result<(Option<String>, Vec<String>), LibraryError> {
        let found = self.part_with(name, &BTreeSet::new())?;
        let model = self.find(Kind::Subcircuit, name).is_none();
        let (first, count) = if model {
            let kind = dialect::kind_of(self, name).unwrap_or_default();
            match terminals(&kind) {
                Some((first, pins)) => (first, pins.len()),
                None => return Ok((None, found.ignored)),
            }
        } else {
            ('X', self.pins(name).map_or(0, |(pins, _)| pins.len()))
        };
        let nodes: Vec<String> = (1..=count).map(|n| format!("p{n}")).collect();
        let bulk = if first == 'M' && self.is_plain_mosfet(name) {
            " p3"
        } else {
            ""
        };
        let mut deck = format!(
            "* one part\n{first}1 {}{bulk} {}\n",
            nodes.join(" "),
            self.called(name, false)
        );
        for node in &nodes {
            let _ = writeln!(deck, "R{node} {node} 0 1e6");
        }
        deck.push_str(&found.text);
        deck.push_str("\n.op\n.end\n");
        Ok((Some(deck), found.ignored))
    }

    fn is_plain_mosfet(&self, name: &str) -> bool {
        dialect::kind_of(self, name).is_some_and(|k| k != "vdmos")
    }

    /// Translate a part and solve it alone, so that a mistake in it shows before it is in use.
    pub fn check(&self, name: &str, worker: Option<&mut WarmWorkerClient>) -> PartCheck {
        let (error, ignored) = match self.alone_in_circuit(name) {
            Err(why) => (Some(why.to_string()), Vec::new()),
            Ok((deck, ignored)) => {
                let failed = deck.zip(worker).and_then(|(deck, worker)| {
                    let error = worker.run_deck(&deck, name).err()?;
                    Some(format!("ngspice: {}", brief(&error.to_string())))
                });
                (failed, ignored)
            }
        };
        let unsettled = error.as_deref().is_some_and(is_unsettled);
        PartCheck {
            name: name.to_string(),
            problem: error.filter(|_| !unsettled),
            unsettled,
            ignored,
        }
    }
}

fn is_unsettled(error: &str) -> bool {
    error.starts_with("ngspice: ")
        && [
            "Timestep too small",
            "singular matrix",
            "No convergence",
            "iteration limit",
        ]
        .iter()
        .any(|e| error.to_ascii_lowercase().contains(&e.to_ascii_lowercase()))
}

/// The reason in a message of ngspice, without the deck after it.
fn brief(message: &str) -> &str {
    let line = message.lines().next().unwrap_or(message);
    line.rsplit("could not solve this circuit: ")
        .next()
        .unwrap_or(line)
}

/// First letter and terminals of an element with this kind of model, as KiCad names them.
fn terminals(kind: &str) -> Option<(char, &'static [&'static str])> {
    Some(match kind {
        "d" => ('D', &["A", "K"]),
        "npn" | "pnp" | "lpnp" => ('Q', &["C", "B", "E"]),
        "nmos" | "pmos" | "vdmos" => ('M', &["D", "G", "S"]),
        "njf" | "pjf" => ('J', &["D", "G", "S"]),
        _ => return None,
    })
}
