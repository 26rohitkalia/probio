//! The copper of a board as part of the circuit on it.
//!
//! In a schematic a net is one point. On a board each part sits at its own place on the net, and
//! between those places there is resistance and inductance, coupled to that of every other net.
//! Every part gets its own node on every net, joined to the others by what the copper is worth.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::hash::RandomState;

use probio_core::signal::sanitize_node_name;
use probio_core::NetId;
use probio_field::capacitance::{self, Laminate};
use probio_field::peec::{Field, Port};
use probio_field::raster::{Barrel, Conductors, Grid, Layer, Outline, Shape};
use probio_kicad::layout::{BoardLayout, Pad, Point};
use probio_kicad::{ComponentClass, ElectricalNet, PinKind, SchematicComponent, SchematicDocument};

use serde::Serialize;

use super::{BoardCopper, PLATING_MM, RHO_MM};
use crate::capacitors::{as_built, AsBuilt};
use crate::parts;

/// How far answers may be from settled. The energy is good to a tenth of it.
pub(super) const ACCURACY: f64 = 0.03;

/// The frequency edges of a switching circuit are at, for what depends on it.
pub const EDGE_HZ: f64 = 5e7;
/// Laminate of a board that doesn't say.
pub const USUAL_PERMITTIVITY: f64 = 4.4;
/// Copper this far around the parts that switch is still counted, in millimetres.
pub(super) const MARGIN_MM: f64 = 4.0;
/// Zones smaller than this are left out unless their net is asked for, in square millimetres.
const SMALL_ZONE_MM2: f64 = 6.0;
/// Capacitances below this are not worth an element, in picofarads.
const LEAST_PF: f64 = 0.05;

/// How much work to put in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Effort {
    /// Places on nets that get an inductance. The others only have resistance.
    pub coils: usize,
    /// Pieces of copper on all layers together.
    pub cells: usize,
    /// Finest grid, in millimetres.
    pub finest_mm: f64,
}

impl Default for Effort {
    fn default() -> Self {
        Self {
            coils: 24,
            cells: 60_000,
            finest_mm: 0.1,
        }
    }
}

/// Where a part is on a net.
#[derive(Debug, Clone, PartialEq)]
pub struct Terminal {
    pub part: String,
    /// Its node in the simulation.
    pub node: String,
    /// Into the pads of the board.
    pub pads: Vec<usize>,
}

/// One net of the schematic, as its copper joins the parts on it.
#[derive(Debug, Clone, PartialEq)]
pub struct NetWires {
    pub net: NetId,
    pub name: String,
    /// The first one keeps the node of the net. What the others see is counted from there.
    pub terminals: Vec<Terminal>,
    /// Resistance to direct current, for the terminals after the first.
    pub ohms: Vec<Vec<f64>>,
}

/// An inductance between a terminal and the first one of its net.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coil {
    /// Into [`Wiring::nets`].
    pub net: usize,
    /// Into its terminals, from 1.
    pub terminal: usize,
}

/// Everything the copper adds to a circuit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wiring {
    pub nets: Vec<NetWires>,
    pub coils: Vec<Coil>,
    /// Between all of them, whichever net they are on.
    pub nanohenries: Vec<Vec<f64>>,
    /// Resistance of each by itself at [`EDGE_HZ`], where current crowds together.
    pub edge_ohms: Vec<f64>,
    /// Pairs of nets, or a net and ground, with picofarads.
    pub picofarads: Vec<(usize, Option<usize>, f64)>,
    /// Parts that no copper joins to their net yet, by net. They are simulated as if it did.
    pub unrouted: Vec<(String, Vec<String>)>,
    /// Ceramics at supplies, with the capacitance they are simulated with.
    pub capacitors: Vec<AsBuilt>,
    pub grid_mm: f64,
    pub cells: usize,
    /// The board says what it is made of.
    pub has_stackup: bool,
}

/// The node of a part on a net, where the copper is part of the circuit.
#[must_use]
pub fn node_at(net: &ElectricalNet, part: &str) -> String {
    // KiCad allows `VIN` and `vin`, ngspice takes them for the same.
    let (name, part) = (sanitize_node_name(&net.name), sanitize_node_name(part));
    format!("pcb_{name}_{}_at_{part}", net.id.0).to_ascii_lowercase()
}

/// What the copper between the parts is worth, to read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WiringReport {
    pub nets: Vec<NetReport>,
    /// Parts that no copper joins to their net, as `NET: R1, C2`.
    pub not_routed: Vec<String>,
    /// Ceramics at supplies, with the capacitance they are simulated with.
    pub capacitors: Vec<AsBuilt>,
    pub grid_mm: f64,
    /// False if the board doesn't say what it is made of, so that 1 oz copper at equal distances in
    /// FR-4 was assumed.
    pub stackup_from_board: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NetReport {
    pub net: String,
    /// The part all others are measured from.
    pub from: String,
    pub places: Vec<PlaceReport>,
    /// To ground and other copper that is still. Not worked out for every net.
    pub picofarads: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlaceReport {
    pub part: String,
    pub milliohms: f64,
    /// None if other places mattered more, and resistance is all it has.
    pub nanohenries: Option<f64>,
}

/// How much inductance at a part matters, from the most.
fn rank(comp: &SchematicComponent) -> u32 {
    match ComponentClass::classify(comp) {
        ComponentClass::Mosfet | ComponentClass::Bjt | ComponentClass::Diode => 5,
        ComponentClass::Regulator => 4,
        ComponentClass::Capacitor => 3,
        ComponentClass::Subcircuit | ComponentClass::Mcu | ComponentClass::Zener => 2,
        ComponentClass::Resistor => 1,
        _ => 0,
    }
}

fn is_connector(comp: &SchematicComponent) -> bool {
    comp.lib_id.starts_with("Connector")
        || matches!(
            comp.part
                .trim_end_matches(|c: char| c.is_ascii_digit() || c == '?'),
            "J" | "P" | "CN" | "CON" | "X" | "USB" | "TB" | "BT"
        )
}

/// Parts of the schematic on each net, with their pads, that are on the board.
pub(super) fn places(
    doc: &SchematicDocument,
    layout: &BoardLayout,
) -> BTreeMap<u32, Vec<Terminal>> {
    let mut pads: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    for (i, p) in layout.pads.iter().enumerate() {
        let key = (p.reference.as_str(), p.number.as_str());
        pads.entry(key).or_default().push(i);
    }
    let mut out: BTreeMap<u32, Vec<Terminal>> = BTreeMap::new();
    for comp in doc.components.iter().filter(|c| !c.dnp) {
        for pin in comp.pins.iter().filter_map(|p| doc.pins.get(p.0 as usize)) {
            let (Some(net), Some(found)) = (
                pin.net,
                pads.get(&(comp.part.as_str(), pin.number.as_str())),
            ) else {
                continue;
            };
            let on = out.entry(net.0).or_default();
            let at = on
                .iter()
                .position(|t| t.part == comp.part)
                .unwrap_or_else(|| {
                    on.push(Terminal {
                        part: comp.part.clone(),
                        node: String::new(),
                        pads: Vec::new(),
                    });
                    on.len() - 1
                });
            for &p in found {
                if !on[at].pads.contains(&p) {
                    on[at].pads.push(p);
                }
            }
        }
    }
    out
}

/// The part whose place stands for the net: where its power comes from.
fn first_of(doc: &SchematicDocument, net: NetId, terminals: &[Terminal]) -> usize {
    let outside = parts::fed_from_outside(doc);
    let score = |t: &Terminal| {
        let comps = || doc.components.iter().filter(|c| c.part == t.part);
        let feeds = comps().any(|c| outside.iter().any(|(_, _, r)| *r == c.reference));
        let gives = comps()
            .flat_map(|c| &c.pins)
            .filter_map(|p| doc.pins.get(p.0 as usize))
            .any(|p| p.net == Some(net) && p.kind == PinKind::PowerOut);
        let plug = comps().any(is_connector);
        (feeds, plug, gives, t.pads.len())
    };
    // The first of the best, so that the answer doesn't depend on the order of a table.
    let best = terminals.iter().map(score).max();
    terminals
        .iter()
        .position(|t| Some(score(t)) == best)
        .unwrap_or(0)
}

impl Wiring {
    /// Work out the copper between the parts of a schematic. `progress` is told how far it is, from
    /// 0 to 1, and stops the work by returning false.
    pub fn of(
        doc: &SchematicDocument,
        copper: &BoardCopper,
        effort: Effort,
        progress: &mut dyn FnMut(f64) -> bool,
    ) -> Option<Self> {
        let layout = &copper.layout;
        let mut out = Self {
            has_stackup: layout.has_stackup,
            capacitors: as_built::<RandomState>(doc, &HashMap::default()),
            ..Self::default()
        };
        let places = places(doc, layout);
        let count = places.len().max(1);
        for (n, (net, mut terminals)) in places.into_iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            if !progress(0.3 * n as f64 / count as f64) {
                return None;
            }
            let Some(info) = doc.nets.get(net as usize) else {
                continue;
            };
            if terminals.len() < 2 {
                continue;
            }
            let first = first_of(doc, info.id, &terminals);
            terminals.swap(0, first);
            terminals[1..].sort_by(|a, b| a.part.cmp(&b.part));
            let (joined, ohms, alone) = resistances(copper, &terminals);
            if !alone.is_empty() {
                out.unrouted.push((info.name.clone(), alone));
            }
            let mut terminals: Vec<Terminal> =
                joined.into_iter().map(|t| terminals[t].clone()).collect();
            if terminals.len() < 2 {
                continue;
            }
            for t in &mut terminals {
                t.node = node_at(info, &t.part);
            }
            out.nets.push(NetWires {
                net: info.id,
                name: info.name.clone(),
                terminals,
                ohms,
            });
        }
        out.find_coils(doc, layout, effort, progress)?;
        Some(out)
    }

    /// Choose the places where inductance matters most and solve the field around them.
    fn find_coils(
        &mut self,
        doc: &SchematicDocument,
        layout: &BoardLayout,
        effort: Effort,
        progress: &mut dyn FnMut(f64) -> bool,
    ) -> Option<()> {
        let mut ranks: HashMap<&str, u32> = HashMap::new();
        for comp in &doc.components {
            let r = ranks.entry(&comp.part).or_default();
            *r = (*r).max(rank(comp));
        }
        let rank_of = |t: &Terminal| ranks.get(t.part.as_str()).copied().unwrap_or(0);
        // A net matters as much as the busiest part on it, and a part on it no more than that.
        let mut wanted: Vec<(u32, u32, Coil)> = Vec::new();
        for (net, wires) in self.nets.iter().enumerate() {
            let most = wires.terminals.iter().map(rank_of).max().unwrap_or(0);
            for (terminal, t) in wires.terminals.iter().enumerate().skip(1) {
                wanted.push((most, rank_of(t), Coil { net, terminal }));
            }
        }
        wanted.sort_by_key(|w| (std::cmp::Reverse((w.0, w.1)), w.2.net, w.2.terminal));
        wanted.truncate(effort.coils);
        let mut coils: Vec<Coil> = wanted.into_iter().map(|w| w.2).collect();
        coils.sort_by_key(|c| (c.net, c.terminal));
        if coils.is_empty() {
            return Some(());
        }

        let ends = |c: &Coil| {
            let t = &self.nets[c.net].terminals;
            [&t[c.terminal], &t[0]]
        };
        let pads: Vec<&Pad> = coils
            .iter()
            .flat_map(ends)
            .flat_map(|t| &t.pads)
            .map(|&p| &layout.pads[p])
            .collect();
        let nets: HashSet<usize> = pads.iter().filter_map(|p| p.net).collect();
        let metal = around(layout, &pads, &nets, MARGIN_MM, effort)?;
        self.grid_mm = metal.grid.pitch;
        self.cells = metal.nodes.len();
        if !progress(0.35) {
            return None;
        }
        let field = Field::for_edges(&metal, EDGE_HZ);
        let nodes = |t: &Terminal| -> Vec<u32> {
            let mut all: Vec<u32> = Vec::new();
            for pad in t.pads.iter().map(|&p| &layout.pads[p]) {
                let (Some(net), Some(&layer)) = (pad.net, pad.layers.first()) else {
                    continue;
                };
                let net = u32::try_from(net).unwrap_or(u32::MAX);
                all.extend(
                    metal.nodes_near(net, layer, pad.at, pad.reach(), |p| pad.contains(p, 0.0)),
                );
            }
            all.sort_unstable();
            all.dedup();
            all
        };
        let mut ports = Vec::new();
        coils.retain(|c| {
            let [plus, minus] = ends(c).map(nodes);
            let port = Port { plus, minus };
            // Too close together for the grid, or joined outside of what is looked at.
            let is_good = field.joins(&port) && port.plus.iter().all(|n| !port.minus.contains(n));
            if is_good {
                ports.push(port);
            }
            is_good
        });
        if ports.is_empty() {
            return Some(());
        }
        #[allow(clippy::cast_precision_loss)]
        let share = |done: usize| 0.35 + 0.55 * done as f64 / ports.len() as f64;
        let fast = field.fast(&ports, ACCURACY, &mut |done| progress(share(done)))?;
        self.nanohenries = fast.nanohenries;
        self.edge_ohms = (0..coils.len()).map(|k| fast.ohms[k][k]).collect();
        self.coils = coils;
        self.find_capacitances(doc, layout, &metal);
        progress(1.0).then_some(())
    }

    fn find_capacitances(
        &mut self,
        doc: &SchematicDocument,
        layout: &BoardLayout,
        metal: &Conductors,
    ) {
        let is_ground = |n: usize| {
            let net = doc.nets.get(self.nets[n].net.0 as usize);
            net.is_some_and(|n| n.is_ground)
        };
        let on_board = |n: usize| {
            let pad = *self.nets[n].terminals[0].pads.first()?;
            u32::try_from(layout.pads[pad].net?).ok()
        };
        let mut asked: Vec<(usize, u32)> = Vec::new();
        for c in &self.coils {
            if !is_ground(c.net) && asked.iter().all(|a| a.0 != c.net) {
                asked.extend(on_board(c.net).map(|b| (c.net, b)));
            }
        }
        let Some(laminate) = laminate_of(layout) else {
            return;
        };
        let nets: Vec<u32> = asked.iter().map(|a| a.1).collect();
        let found = capacitance::solve(metal, laminate, &nets, ACCURACY);
        if !found.is_settled() {
            return;
        }
        for (row, &(net, board)) in found.picofarads.iter().zip(&asked) {
            // Copper that isn't followed here is taken to be as still as ground.
            let mut still = 0.0;
            for (pf, other) in row.iter().zip(&found.others) {
                match asked.iter().find(|a| a.1 == *other) {
                    _ if *other == board => still += pf,
                    Some(&(second, _)) => {
                        still += pf;
                        if second > net && -pf > LEAST_PF {
                            self.picofarads.push((net, Some(second), -pf));
                        }
                    }
                    None => {}
                }
            }
            if still > LEAST_PF {
                self.picofarads.push((net, None, still));
            }
        }
    }

    #[must_use]
    pub fn report(&self) -> WiringReport {
        let nets = self.nets.iter().enumerate().map(|(n, wires)| NetReport {
            net: wires.name.clone(),
            from: wires.terminals[0].part.clone(),
            places: wires.terminals[1..]
                .iter()
                .enumerate()
                .map(|(t, terminal)| {
                    let coil = Coil {
                        net: n,
                        terminal: t + 1,
                    };
                    let at = self.coils.iter().position(|c| *c == coil);
                    PlaceReport {
                        part: terminal.part.clone(),
                        milliohms: wires.ohms[t][t] * 1e3,
                        nanohenries: at.map(|k| self.nanohenries[k][k]),
                    }
                })
                .collect(),
            picofarads: self
                .picofarads
                .iter()
                .find(|c| c.0 == n && c.1.is_none())
                .map(|c| c.2),
        });
        WiringReport {
            nets: nets.collect(),
            capacitors: self.capacitors.clone(),
            not_routed: self
                .unrouted
                .iter()
                .map(|(net, parts)| format!("{net}: {}", parts.join(", ")))
                .collect(),
            grid_mm: self.grid_mm,
            stackup_from_board: self.has_stackup,
        }
    }

    /// The nodes of a part, by the name of its net, where they are not that of the net.
    #[must_use]
    pub fn nodes_of(&self, part: &str) -> Vec<(&str, &str)> {
        self.nets
            .iter()
            .flat_map(|w| {
                let own = w.terminals.iter().skip(1).filter(|t| t.part == part);
                own.map(|t| (w.name.as_str(), t.node.as_str()))
            })
            .collect()
    }

    /// Inductance of the way from one part to another and back, through any nets: the ends of a
    /// current of one ampere, as coils with a sign.
    #[must_use]
    pub fn around(&self, coils: &[(usize, f64)]) -> f64 {
        let of = |a: &(usize, f64), b: &(usize, f64)| a.1 * b.1 * self.nanohenries[a.0][b.0];
        coils
            .iter()
            .flat_map(|a| coils.iter().map(move |b| of(a, b)))
            .sum()
    }

    /// The elements that make the copper part of a circuit. `node_of` gives the node of a net.
    #[must_use]
    pub fn elements(&self, node_of: &HashMap<String, String>) -> String {
        let mut out = String::new();
        let node = |net: usize| node_of.get(&self.nets[net].name).map(String::as_str);
        for (n, wires) in self.nets.iter().enumerate() {
            let Some(first) = node(n) else { continue };
            let _ = writeln!(out, "* copper of {}", wires.name.replace(['\n', '\r'], " "));
            // The far side of each inductance, where the resistances meet.
            let inner: Vec<String> = wires
                .terminals
                .iter()
                .enumerate()
                .skip(1)
                .map(|(t, terminal)| {
                    let coil = Coil {
                        net: n,
                        terminal: t,
                    };
                    match self.coils.iter().position(|c| *c == coil) {
                        Some(k) => {
                            let far = format!("pcb_{k}_far");
                            let nh = self.nanohenries[k][k];
                            let _ = writeln!(out, "L_PCB_{k} {} {far} {nh:.5e}n", terminal.node);
                            // Current crowds together at edges, which damps them more.
                            let more = self.edge_ohms[k] - wires.ohms[t - 1][t - 1];
                            let reactance = std::f64::consts::TAU * EDGE_HZ * nh * 1e-9;
                            if more > 0.0 {
                                let beside = reactance * reactance / more;
                                let _ =
                                    writeln!(out, "R_PCB_{k} {} {far} {beside:.5e}", terminal.node);
                            }
                            far
                        }
                        None => terminal.node.clone(),
                    }
                })
                .collect();
            for (a, b, ohms) in mesh(&wires.ohms) {
                let to = b.map_or(first, |b| inner[b].as_str());
                let other = b.map_or(0, |b| b + 1);
                let _ = writeln!(
                    out,
                    "R_PCB_{n}_{}_{other} {} {to} {ohms:.5e}",
                    a + 1,
                    inner[a]
                );
            }
        }
        for a in 0..self.coils.len() {
            for b in 0..a {
                let own = (self.nanohenries[a][a] * self.nanohenries[b][b]).sqrt();
                let k = self.nanohenries[a][b] / own;
                if k.abs() > 1e-4 {
                    let k = k.clamp(-0.99999, 0.99999);
                    let _ = writeln!(out, "K_PCB_{a}_{b} L_PCB_{a} L_PCB_{b} {k:.6}");
                }
            }
        }
        for (i, &(a, b, pf)) in self.picofarads.iter().enumerate() {
            let other = b.map_or(Some("0"), node);
            if let (Some(a), Some(b)) = (node(a), other) {
                let _ = writeln!(out, "C_PCB_{i} {a} {b} {pf:.4}p");
            }
        }
        out
    }
}

/// Of the laminate as a whole, the way it counts between outer layers.
#[must_use]
pub fn permittivity(layout: &BoardLayout) -> f64 {
    let mut whole = (0.0, 0.0);
    for pair in layout.layers.windows(2) {
        let gap = pair[1].depth_mm - pair[0].depth_mm;
        let er = pair[0].below.map_or(USUAL_PERMITTIVITY, |d| d.permittivity);
        whole = (whole.0 + gap, whole.1 + gap / er);
    }
    if whole.1 > 0.0 {
        whole.0 / whole.1
    } else {
        USUAL_PERMITTIVITY
    }
}

/// Direct current resistance between places on a net: which of them are joined to the first, the
/// matrix of the others, and the parts that aren't.
fn resistances(
    copper: &BoardCopper,
    terminals: &[Terminal],
) -> (Vec<usize>, Vec<Vec<f64>>, Vec<String>) {
    let mut joined = vec![0];
    let mut ohms: Vec<Vec<f64>> = Vec::new();
    let mut alone = Vec::new();
    let home = &terminals[0].pads;
    let net = home.first().and_then(|&p| copper.layout.pads[p].net);
    let found = net.map(|n| copper.net(n));
    let Some(found) = found.as_deref().and_then(Option::as_ref) else {
        return (
            joined,
            ohms,
            terminals[1..].iter().map(|t| t.part.clone()).collect(),
        );
    };
    #[allow(clippy::cast_precision_loss)]
    let split = |pads: &[usize], amps: f64| -> Vec<(usize, f64)> {
        pads.iter()
            .map(|&p| (p, amps / pads.len() as f64))
            .collect()
    };
    // Pads of the first place that nothing joins to it yet can't take any current.
    let start = found.solve(&[], home[0]);
    let reached: HashSet<usize> = start
        .iter()
        .flat_map(|d| &d.pads)
        .filter(|(_, v)| v.is_some())
        .map(|(p, _)| *p)
        .collect();
    let live = |t: &Terminal| -> Vec<usize> {
        t.pads
            .iter()
            .copied()
            .filter(|p| reached.contains(p))
            .collect()
    };
    let home = live(&terminals[0]);
    let mut lives = Vec::new();
    let mut rises: Vec<HashMap<usize, f64>> = Vec::new();
    for (k, t) in terminals.iter().enumerate().skip(1) {
        let pads = live(t);
        if pads.is_empty() || home.is_empty() {
            alone.push(t.part.clone());
            continue;
        }
        let mut push = split(&pads, 1.0);
        push.extend(split(&home, -1.0));
        let Some(drop) = found.solve(&push, home[0]) else {
            alone.push(t.part.clone());
            continue;
        };
        rises.push(
            drop.pads
                .iter()
                .filter_map(|&(p, v)| Some((p, v?)))
                .collect(),
        );
        lives.push(pads);
        joined.push(k);
    }
    let mean = |volts: &HashMap<usize, f64>, pads: &[usize]| -> f64 {
        split(pads, 1.0)
            .iter()
            .map(|(p, share)| volts.get(p).copied().unwrap_or(0.0) * share)
            .sum()
    };
    for (i, pads) in lives.iter().enumerate() {
        let row = rises
            .iter()
            .enumerate()
            // Two parts whose pads touch still have a solder joint between them.
            .map(|(j, v)| mean(v, pads) - mean(v, &home) + if i == j { 2e-5 } else { 0.0 })
            .collect();
        ohms.push(row);
    }
    // The same both ways, whatever was rounded.
    for i in 0..ohms.len() {
        for j in 0..i {
            let both = (ohms[i][j] + ohms[j][i]) / 2.0;
            ohms[i][j] = both;
            ohms[j][i] = both;
        }
    }
    (joined, ohms, alone)
}

/// Resistors between places, and from places to the first one, that act as a matrix of resistances.
fn mesh(ohms: &[Vec<f64>]) -> Vec<(usize, Option<usize>, f64)> {
    let n = ohms.len();
    let mut m: Vec<Vec<f64>> = ohms.to_vec();
    let mut g = vec![vec![0.0; n]; n];
    for (i, row) in g.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for k in 0..n {
        let pivot = m[k][k].max(1e-9);
        for j in 0..n {
            m[k][j] /= pivot;
            g[k][j] /= pivot;
        }
        let (row_m, row_g) = (m[k].clone(), g[k].clone());
        for i in (0..n).filter(|&i| i != k) {
            let f = m[i][k];
            for j in 0..n {
                m[i][j] -= f * row_m[j];
                g[i][j] -= f * row_g[j];
            }
        }
    }
    let mut out = Vec::new();
    for a in 0..n {
        let own = g[a][a];
        for (b, row) in g.iter().enumerate().take(a) {
            // Weaker than a ten-thousandth of what a place has in all, it carries nothing.
            if -g[a][b] > 1e-4 * own.min(row[b]) {
                out.push((a, Some(b), -1.0 / g[a][b]));
            }
        }
        let rest: f64 = g[a].iter().sum();
        // Every place keeps a way to the first one.
        if rest > 1e-4 * own || n == 1 {
            out.push((a, None, 1.0 / rest.max(1e-12)));
        }
    }
    out
}

/// Area of an outline.
fn area(points: &[Point]) -> f64 {
    let next = points.iter().cycle().skip(1);
    let twice: f64 = points
        .iter()
        .zip(next)
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum();
    twice.abs() / 2.0
}

fn laminate_of(layout: &BoardLayout) -> Option<Laminate> {
    let (top, bottom) = (layout.layers.first()?, layout.layers.last()?);
    Some(Laminate {
        top: top.depth_mm + top.thickness_mm / 2.0,
        bottom: (bottom.depth_mm - bottom.thickness_mm / 2.0).max(top.depth_mm + 0.05),
        permittivity: permittivity(layout),
    })
}

/// Picofarads between one net and some others, as far as the grid goes.
pub(super) fn capacitance_to_ground(
    layout: &BoardLayout,
    metal: &Conductors,
    net: u32,
    grounds: &[u32],
) -> f64 {
    let Some(laminate) = laminate_of(layout) else {
        return 0.0;
    };
    let found = capacitance::solve(metal, laminate, &[net], ACCURACY);
    if !found.is_settled() {
        return 0.0;
    }
    let row = found.picofarads.first().into_iter().flatten();
    row.zip(&found.others)
        .filter(|(_, other)| grounds.contains(other))
        .map(|(pf, _)| -pf)
        .sum()
}

/// All copper that matters up to `margin` around some pads, on a grid.
pub(super) fn around(
    layout: &BoardLayout,
    pads: &[&Pad],
    nets: &HashSet<usize>,
    margin: f64,
    effort: Effort,
) -> Option<Conductors> {
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    let mut grow = |p: Point, r: f64| {
        for k in 0..2 {
            low[k] = low[k].min(p[k] - r);
            high[k] = high[k].max(p[k] + r);
        }
    };
    for pad in pads {
        grow(pad.at, pad.reach() + margin);
    }
    if !(low[0] < high[0] && low[1] < high[1]) {
        return None;
    }
    // The nets asked for are followed to where they go, short of the rest of a large board.
    let inside = |p: Point| (0..2).all(|k| p[k] >= low[k] && p[k] <= high[k]);
    let tracks: Vec<_> = layout
        .tracks
        .iter()
        .filter(|t| nets.contains(&t.net) && (inside(t.from) || inside(t.to)))
        .collect();
    let id = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let mut shapes: Vec<Shape> = Vec::new();
    for pad in &layout.pads {
        let Some(net) = pad.net.filter(|n| nets.contains(n) && inside(pad.at)) else {
            continue;
        };
        for &layer in &pad.layers {
            shapes.extend(pad.shape().into_iter().map(|o| Shape {
                net: id(net),
                layer,
                outline: Outline::Polygon(o),
            }));
        }
    }
    shapes.extend(tracks.iter().map(|t| Shape {
        net: id(t.net),
        layer: t.layer,
        outline: Outline::Line {
            from: t.from,
            to: t.to,
            width: t.width,
        },
    }));
    shapes.extend(
        layout
            .fills
            .iter()
            .filter(|f| nets.contains(&f.net) || area(&f.outline) > SMALL_ZONE_MM2)
            .map(|f| Shape {
                net: id(f.net),
                layer: f.layer,
                outline: Outline::Polygon(f.outline.clone()),
            }),
    );
    let known: HashSet<u32> = shapes.iter().map(|s| s.net).collect();
    let last = layout.layers.len().checked_sub(1)?;
    let mut barrels: Vec<Barrel> = layout
        .vias
        .iter()
        .filter(|v| inside(v.at) && known.contains(&id(v.net)))
        .map(|v| Barrel {
            net: id(v.net),
            at: v.at,
            radius: v.drill / 2.0 + PLATING_MM,
            wall: PLATING_MM,
            layers: (v.layers.0, v.layers.1.min(last)),
        })
        .collect();
    barrels.extend(layout.pads.iter().filter_map(|p| {
        let net = p.net.filter(|n| nets.contains(n))?;
        (p.hole > 0.0 && p.layers.len() > 1 && inside(p.at)).then(|| Barrel {
            net: id(net),
            at: p.at,
            // The lead of the part fills it with solder.
            radius: p.hole / 2.0 + PLATING_MM,
            wall: p.hole / 2.0 + PLATING_MM,
            layers: (0, last),
        })
    }));
    let layers: Vec<Layer> = layout
        .layers
        .iter()
        .map(|l| Layer {
            depth: l.depth_mm,
            thickness: l.thickness_mm,
            ohm_mm: RHO_MM,
        })
        .collect();
    let narrow = tracks.iter().map(|t| t.width).fold(f64::INFINITY, f64::min);
    let mut pitch = (narrow / 2.0).clamp(effort.finest_mm, 0.25);
    // Copper covers a part of each layer that is only known once it is drawn.
    for _ in 0..4 {
        let most = 4 * effort.cells / layers.len();
        let grid = Grid::over(low, high, pitch, most);
        let metal = Conductors::new(grid, layers.clone(), &shapes, &barrels);
        if metal.nodes.len() <= effort.cells {
            return Some(metal);
        }
        #[allow(clippy::cast_precision_loss)]
        let over = metal.nodes.len() as f64 / effort.cells as f64;
        pitch = grid.pitch * over.sqrt() * 1.02;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mesh_acts_like_its_matrix() {
        // Two places 1 Ω and 3 Ω from the first, sharing half an ohm.
        let found = mesh(&[vec![1.0, 0.5], vec![0.5, 3.0]]);
        // With place 1 open, seen from place 0: the direct way beside the one through place 1.
        let at = |a, b| found.iter().find(|r| r.0 == a && r.1 == b).map(|r| r.2);
        let (direct, second, between) = (
            at(0, None).unwrap(),
            at(1, None).unwrap(),
            at(1, Some(0)).unwrap(),
        );
        let seen = 1.0 / (1.0 / direct + 1.0 / (second + between));
        assert!((seen - 1.0).abs() < 1e-9, "{seen}");
        assert!((seen * second / (second + between) - 0.5).abs() < 1e-9);
    }
}
