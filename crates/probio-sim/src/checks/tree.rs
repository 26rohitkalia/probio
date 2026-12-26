//! Where the power goes: every supply, what makes it, what it gives, and how much more it could.

use std::collections::{HashMap, HashSet};

use probio_core::NetId;
use probio_kicad::part_data::{package_heating, regulator_limit_amps};
use probio_kicad::{ComponentClass, SchematicComponent};
use serde::{Deserialize, Serialize};

use super::copper::{chip_supplies, currents, regulators, Pushes, Regulator};
use super::power::AMBIENT_C;
use super::{amps, Basis, Board, Draft, PROBLEM, RISK};
use crate::deck::RailSource;
use crate::regulators::{far_side, is_ground, RegulatorShape};

/// Chips are rarely allowed to get hotter than this inside.
const HOTTEST_C: f64 = 125.0;
/// Less than this is not worth a line.
const LEAST_A: f64 = 1e-5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupplyFrom {
    /// A source on the schematic or one the user added.
    Source,
    Regulator,
    /// A part that passes it on, such as a fuse, a diode or a ferrite bead.
    Passed,
    /// Only its name says what it is.
    Name,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitedBy {
    /// What the part is made for.
    Rating,
    /// How warm it gets at this input voltage.
    Heat,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Taker {
    pub part: String,
    pub amps: f64,
}

/// One supply. They are listed from the input down: a supply comes after the one it is made from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Supply {
    pub net: String,
    /// False if KiCad numbered the net, so that its name means nothing.
    pub named: bool,
    pub volts: f64,
    /// Average current everything takes from it.
    pub amps: f64,
    /// Index of the supply it is made from.
    pub parent: Option<usize>,
    pub from: SupplyFrom,
    /// The part that makes it or passes it on.
    pub part: Option<String>,
    /// Watts that part turns into heat.
    pub heat: Option<f64>,
    /// The most it can give, and why.
    pub limit: Option<(f64, LimitedBy)>,
    /// Most first. Other supplies made from this one are not in here.
    pub takes: Vec<Taker>,
    /// Chips that take from it, but nobody said how much.
    pub unknown: Vec<String>,
}

impl Supply {
    /// It comes from outside, as far as anyone can tell.
    #[must_use]
    pub fn is_input(&self) -> bool {
        self.parent.is_none()
            && self.volts > 0.5
            && matches!(self.from, SupplyFrom::Source | SupplyFrom::Name)
    }
}

struct Origin<'a> {
    from: SupplyFrom,
    part: Option<&'a str>,
    parent: Option<NetId>,
}

struct Finder<'b, 'a> {
    board: &'b Board<'a>,
    regulators: &'b [Regulator<'a>],
    pushes: &'b Pushes<'b, 'a>,
}

impl<'a> Finder<'_, 'a> {
    /// Average current of each part into a net.
    fn parts(&self, net: NetId) -> Vec<(&'a str, f64)> {
        let mut out: Vec<(&str, f64)> = Vec::new();
        for pin in self.board.fitted_pins_on(net) {
            let (part, amps) = (self.pushes.part(pin), self.pushes.at(pin));
            if let Some(known) = out.iter_mut().find(|(p, _)| *p == part) {
                known.1 += amps;
            } else {
                out.push((part, amps));
            }
        }
        out
    }

    fn component(&self, part: &str) -> Option<&'a SchematicComponent> {
        let doc = self.board.doc;
        doc.components
            .iter()
            .enumerate()
            .find(|(i, c)| c.part == part && self.board.fitted[*i])
            .map(|(_, c)| c)
    }

    fn held_by_source(&self, net: NetId) -> Option<&'a str> {
        self.board
            .fitted_pins_on(net)
            .map(|p| p.component.0 as usize)
            .filter(|&k| self.board.class[k] == ComponentClass::Source)
            .map(|k| self.board.doc.components[k].part.as_str())
            .find(|p| p.starts_with(['V', 'v', 'B']))
    }

    /// The net on the other side of a part that passes a supply on.
    fn passes(&self, part: &str, net: NetId) -> Option<NetId> {
        let doc = self.board.doc;
        let comp = self.component(part)?;
        match self.board.class[comp.id.0 as usize] {
            ComponentClass::Resistor
            | ComponentClass::Inductor
            | ComponentClass::Diode
            | ComponentClass::Switch => far_side(doc, comp, net),
            ComponentClass::Mosfet | ComponentClass::Bjt => {
                let pins = crate::deck::resolve_ordered_pin_ids(doc, comp);
                let at = |k: usize| doc.pins.get(pins.get(k)?.0 as usize)?.net;
                match (at(0)?, at(2)?) {
                    (a, b) if a == net => Some(b),
                    (a, b) if b == net => Some(a),
                    _ => None,
                }
            }
            _ => None,
        }
        .filter(|n| !is_ground(doc, *n))
    }

    fn origin(&self, net: NetId) -> Origin<'a> {
        if let Some(r) = self.regulators.iter().find(|r| r.output == net) {
            return Origin {
                from: SupplyFrom::Regulator,
                part: Some(r.part),
                parent: Some(r.input),
            };
        }
        if let Some(part) = self.held_by_source(net) {
            return Origin {
                from: SupplyFrom::Source,
                part: Some(part),
                parent: None,
            };
        }
        let nowhere = |from| Origin {
            from,
            part: None,
            parent: None,
        };
        let rail = self.board.rail(net);
        match rail.map(|r| r.from) {
            Some(RailSource::Part) => {
                return Origin {
                    from: SupplyFrom::Source,
                    part: rail.and_then(|r| r.part.as_deref()),
                    parent: None,
                }
            }
            Some(RailSource::Added) => return nowhere(SupplyFrom::Source),
            Some(RailSource::Name) => return nowhere(SupplyFrom::Name),
            _ => {}
        }
        self.parts(net)
            .into_iter()
            .filter(|(_, amps)| *amps > LEAST_A)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .and_then(|(part, _)| {
                Some(Origin {
                    from: SupplyFrom::Passed,
                    part: Some(part),
                    parent: Some(self.passes(part, net)?),
                })
            })
            .unwrap_or_else(|| nowhere(SupplyFrom::Unknown))
    }

    fn limit(&self, r: &Regulator<'a>, volts: impl Fn(NetId) -> f64) -> Option<(f64, LimitedBy)> {
        let comp = self.component(r.part)?;
        let rating = regulator_limit_amps(comp).map(|a| (a, LimitedBy::Rating));
        let lost = volts(r.input) - volts(r.output);
        let heat = (r.shape == RegulatorShape::Linear && lost > 0.05)
            .then(|| comp.prop("Footprint").and_then(package_heating))
            .flatten()
            .map(|per_watt| ((HOTTEST_C - AMBIENT_C) / per_watt / lost, LimitedBy::Heat));
        match (rating, heat) {
            (Some(r), Some(h)) => Some(if h.0 < r.0 { h } else { r }),
            (one, other) => one.or(other),
        }
    }
}

/// List the supplies, and report regulators that give more than they are made for.
pub(super) fn check(board: &mut Board) -> Vec<Supply> {
    let supplies = supplies(board);
    let doc = board.doc;
    for s in &supplies {
        // Heat has a finding of its own.
        let (Some(part), Some((most, LimitedBy::Rating))) = (&s.part, s.limit) else {
            continue;
        };
        if s.amps < 0.9 * most {
            continue;
        }
        let Some(comp) = doc.components.iter().find(|c| c.part == *part) else {
            continue;
        };
        board.report(Draft {
            rule: "regulator-current",
            severity: if s.amps > most { PROBLEM } else { RISK },
            basis: Basis::Simulated,
            reference: &comp.reference,
            headline: format!(
                "Loaded to {:.0}% of its current rating",
                100.0 * s.amps / most
            ),
            why: format!(
                "{} takes {} on average. This regulator is rated for {}.",
                s.net,
                amps(s.amps),
                amps(most)
            ),
            fix: "Use a regulator with a higher rating, or reduce the load.".to_string(),
        });
    }
    supplies
}

/// Every positive supply, from the inputs down.
fn supplies(board: &Board) -> Vec<Supply> {
    if !board.input.plot.is_some_and(|p| !p.is_complex) {
        return Vec::new();
    }
    let doc = board.doc;
    let regulators = regulators(board);
    let pushes = currents(board, &regulators);
    let find = Finder {
        board,
        regulators: &regulators,
        pushes: &pushes,
    };
    let volts = |n: NetId| board.raw_level(n).map_or(0.0, |l| l.settled);
    let steady = |n: NetId| {
        board
            .raw_level(n)
            .is_some_and(|l| l.settled > 0.5 && l.max - l.min < 0.2 * l.max)
    };

    let mut todo: Vec<NetId> = doc
        .nets
        .iter()
        .filter(|n| !n.is_ground)
        .map(|n| n.id)
        .filter(|&n| {
            volts(n) > 0.5
                && (board.rail(n).is_some()
                    || regulators.iter().any(|r| r.input == n || r.output == n)
                    || (find.held_by_source(n).is_some() && steady(n)))
        })
        .collect();
    let mut origins: HashMap<NetId, Origin> = HashMap::new();
    let mut order = Vec::new();
    while let Some(net) = todo.pop() {
        if origins.contains_key(&net) || volts(net) <= 0.5 {
            continue;
        }
        let origin = find.origin(net);
        todo.extend(origin.parent);
        origins.insert(net, origin);
        order.push(net);
    }
    order.sort_by_key(|n| n.0);

    let unknown = chip_supplies(board);
    let mut out: Vec<Supply> = Vec::new();
    let mut placed: HashMap<NetId, usize> = HashMap::new();
    let mut open: HashSet<NetId> = order.iter().copied().collect();
    // Inputs first, then what is made from them. A ring of supplies starts anywhere.
    while !open.is_empty() {
        let ready =
            |n: &NetId| open.contains(n) && origins[n].parent.map_or(true, |p| !open.contains(&p));
        let net = *order
            .iter()
            .find(|n| ready(n))
            .or_else(|| order.iter().find(|n| open.contains(n)))
            .unwrap_or(&order[0]);
        open.remove(&net);
        let origin = &origins[&net];
        let children: Vec<&str> = origins
            .values()
            .filter(|o| o.parent == Some(net))
            .filter_map(|o| o.part)
            .collect();
        let parts = find.parts(net);
        let sum = |sign: f64| -> f64 { parts.iter().map(|(_, a)| (a * sign).max(0.0)).sum() };
        let mut takes: Vec<Taker> = parts
            .iter()
            .filter(|(part, amps)| -amps > LEAST_A && !children.contains(part))
            .map(|(part, amps)| Taker {
                part: (*part).to_string(),
                amps: -amps,
            })
            .collect();
        takes.sort_by(|a, b| b.amps.total_cmp(&a.amps));
        let name = board.net_name(net);
        placed.insert(net, out.len());
        out.push(Supply {
            net: name.to_string(),
            named: !doc.nets[net.0 as usize].is_unnamed(),
            volts: volts(net),
            amps: sum(1.0).max(sum(-1.0)),
            parent: origin.parent.and_then(|p| placed.get(&p).copied()),
            from: origin.from,
            part: origin.part.map(str::to_string),
            heat: origin
                .part
                .filter(|_| origin.parent.is_some())
                .and_then(|p| pushes.heat.get(p).copied()),
            limit: regulators
                .iter()
                .find(|r| r.output == net)
                .and_then(|r| find.limit(r, volts)),
            takes,
            unknown: unknown
                .iter()
                .filter(|s| s.net == name && s.amps.is_none())
                .map(|s| s.part.clone())
                .collect(),
        });
    }
    out
}
