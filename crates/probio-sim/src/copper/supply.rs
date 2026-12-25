//! What a chip sees when it looks into its supply: the capacitors on the rail as they really are,
//! each at the end of its own way over the board, and all of them coupled to one another.
//!
//! The copper is solved once, as a matrix of inductances between the loops chip – capacitor – chip.
//! Everything after that, such as leaving capacitors out or trying other values, is a small
//! calculation for each frequency.

use std::f64::consts::TAU;
use std::fmt::Write as _;

use probio_core::NetId;
use probio_field::peec::{Field, Port};
use probio_field::Complex64;
use probio_kicad::layout::{distance, BoardLayout, Pad, Point};
use probio_kicad::{is_fitted, ComponentClass, PinKind, SchematicComponent, SchematicDocument};
use serde::Serialize;

use super::trial::{add_vias, fit, flow_map, nearby, nearest, nodes_of, FlowMap};
use super::wiring::{around, capacitance_to_ground, places, Effort, ACCURACY, EDGE_HZ, MARGIN_MM};
use super::BoardCopper;
use crate::capacitors::{CapacitorKind, CapacitorModel};
use crate::regulators::{is_ground, pins_of};
use crate::supply_names::named_supplies;

/// Capacitors whose way over the board is solved. Those further away are estimated.
const MOST_SOLVED: usize = 12;
const NEAR_MM: f64 = 35.0;
/// Way to a capacitor that is not solved, there and back.
const FAR_NH_PER_MM: f64 = 0.5;
/// The way of a capacitor before there is a layout: two short tracks and two vias.
const USUAL_NH: f64 = 1.5;
/// Inside a capacitor, for each millimetre between its pads.
const BODY_NH_PER_MM: f64 = 0.3;
const LEADED_BODY_NH: f64 = 8.0;
/// What feeds the rail is taken for a resistance that rises from this frequency on.
const SOURCE_OHM: f64 = 0.02;
const SOURCE_NH: f64 = 100.0;
/// Below this it is up to the regulator, above to the capacitors.
pub const FROM_HZ: f64 = 1e5;
/// Above this the package of a chip and the capacitance inside it take over.
pub const UP_TO_HZ: f64 = 5e7;
/// Part of its voltage a rail may move by, and how far the current of a chip jumps, if nobody says.
pub const USUAL_SHARE: f64 = 0.05;
pub const USUAL_STEP_A: f64 = 0.25;
const POINTS_PER_DECADE: u32 = 30;
const MOST_ADDED: usize = 4;
const VALUES_TO_ADD: [f64; 5] = [1e-7, 4.7e-7, 1e-6, 4.7e-6, 1e-5];

/// A chip on a rail.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Load {
    pub net: String,
    pub part: String,
    pub volts: Option<f64>,
    pub capacitors: usize,
    /// Pins it takes the supply in with.
    pub pins: usize,
}

/// What is asked of a supply.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Need {
    pub volts: Option<f64>,
    pub target_ohm: f64,
    pub up_to_hz: f64,
}

impl Need {
    /// The most a rail may show to a chip whose current jumps by `amps`, if it may move by `share`.
    #[must_use]
    pub fn target(volts: f64, share: f64, amps: f64) -> f64 {
        volts * share / amps
    }

    /// What a rail of `volts` needs under a chip.
    ///
    /// # Errors
    /// If a figure is out of range.
    pub fn asked(volts: f64, share: f64, amps: f64, up_to_hz: f64) -> Result<Self, String> {
        if !(share > 0.0 && share < 1.0) {
            return Err("The rail may move by more than 0 % and less than 100 %".to_string());
        }
        if !(amps.is_finite() && amps > 0.0) {
            return Err("The jump in current must be above zero".to_string());
        }
        Self {
            volts: Some(volts),
            target_ohm: Self::target(volts, share, amps),
            up_to_hz,
        }
        .checked()
    }

    /// The same if all figures are within range.
    ///
    /// # Errors
    /// If one is not.
    pub fn checked(self) -> Result<Self, String> {
        if !(self.target_ohm.is_finite() && self.target_ohm > 0.0) {
            return Err("The target must be above zero".to_string());
        }
        if self.volts.is_some_and(|v| !(v.is_finite() && v > 0.0)) {
            return Err("The voltage must be above zero".to_string());
        }
        if !(self.up_to_hz >= 1e6 && self.up_to_hz <= 1e9) {
            return Err("The highest frequency must be between 1 MHz and 1 GHz".to_string());
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CapacitorInUse {
    #[serde(flatten)]
    pub model: CapacitorModel,
    /// Its way to the chip and back, with the inside of the capacitor.
    pub nanohenries: f64,
    /// That is an estimate: it is far from the chip, or there is no layout.
    pub estimated: bool,
    pub millimetres: Option<f64>,
    /// Part of the current it takes where the supply is weakest.
    pub share: f64,
    /// The target is met without it.
    pub spare: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SupplyVerdict {
    Good,
    Risky,
    Bad,
    Open,
}

/// Where a supply is furthest above what was asked, or closest to it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Weakest {
    pub hertz: f64,
    pub ohms: f64,
    /// For the target.
    pub times: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SupplyReport {
    pub net: String,
    pub part: String,
    pub volts: Option<f64>,
    pub verdict: SupplyVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    pub target_ohm: f64,
    pub band_hz: [f64; 2],
    pub capacitors: Vec<CapacitorInUse>,
    /// On the schematic, but not joined to the chip by copper yet.
    pub unrouted: Vec<String>,
    /// The part the rail comes from.
    pub source: Option<String>,
    pub hertz: Vec<f64>,
    /// With what is left of the capacitors at the voltage of the rail, whichever case is worse.
    pub ohms: Vec<f64>,
    /// The same with the value printed on each.
    pub ohms_nominal: Vec<f64>,
    pub weakest: Weakest,
    /// The target is met from the lowest frequency judged up to here.
    pub holds_to_hz: Option<f64>,
    pub plane_pf: f64,
    pub grid_mm: Option<f64>,
    /// Where the current goes at the weakest frequency.
    pub map: Option<FlowMap>,
    pub middle: Option<Point>,
}

/// Capacitors to add, already solved in place.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SupplyFix {
    pub text: String,
    pub farads: Vec<f64>,
    pub outline: Vec<Vec<Point>>,
    pub layer: usize,
    pub ohms: Vec<f64>,
    pub weakest: Weakest,
    pub verdict: SupplyVerdict,
    pub map: FlowMap,
}

fn is_chip(comp: &SchematicComponent) -> bool {
    matches!(
        ComponentClass::classify(comp),
        ComponentClass::Subcircuit
            | ComponentClass::Mcu
            | ComponentClass::DnpMechanical
            | ComponentClass::Regulator
    ) && comp.reference.starts_with(['U', 'I'])
}

/// Every chip with a supply pin on a named rail and another on ground, the one with most pins first.
#[must_use]
pub fn loads(doc: &SchematicDocument) -> Vec<Load> {
    let mut out: Vec<Load> = Vec::new();
    for (net, volts) in named_supplies(doc) {
        let Some(name) = doc.nets.get(net.0 as usize).map(|n| n.name.clone()) else {
            continue;
        };
        if is_a_return(&name) {
            continue;
        }
        let count = capacitors_on(doc, net).len();
        for comp in doc.components.iter().filter(|c| is_fitted(c) && is_chip(c)) {
            let takes = |p: &&probio_kicad::PlacedPin| {
                p.net == Some(net) && matches!(p.kind, PinKind::PowerIn | PinKind::Passive)
            };
            let feeds =
                pins_of(doc, comp).any(|p| p.net == Some(net) && p.kind == PinKind::PowerOut);
            let pins = pins_of(doc, comp).filter(takes).count();
            if pins == 0 || feeds || ground_of(doc, &comp.part).is_none() {
                continue;
            }
            match out
                .iter_mut()
                .find(|l| l.net == name && l.part == comp.part)
            {
                Some(l) => l.pins += pins,
                None => out.push(Load {
                    net: name.clone(),
                    part: comp.part.clone(),
                    volts,
                    capacitors: count,
                    pins,
                }),
            }
        }
    }
    out.sort_by(|a, b| {
        let key = |l: &Load| {
            (
                std::cmp::Reverse((l.capacitors.min(1), l.pins)),
                l.part.clone(),
            )
        };
        key(a).cmp(&key(b))
    });
    out
}

/// A ground of its own, such as that behind an isolator, which has a power symbol as well.
fn is_a_return(net: &str) -> bool {
    let name = net.rsplit('/').next().unwrap_or(net).to_ascii_uppercase();
    name.contains("GND") || name.starts_with("VSS") || name == "EARTH"
}

/// The ground most pins of a part are on.
fn ground_of(doc: &SchematicDocument, part: &str) -> Option<NetId> {
    let mut found: Vec<(NetId, usize)> = Vec::new();
    for comp in doc.components.iter().filter(|c| c.part == part) {
        for net in pins_of(doc, comp).filter_map(|p| p.net) {
            if is_ground(doc, net) {
                match found.iter_mut().find(|f| f.0 == net) {
                    Some(f) => f.1 += 1,
                    None => found.push((net, 1)),
                }
            }
        }
    }
    found.into_iter().max_by_key(|f| f.1).map(|f| f.0)
}

/// Capacitors between a rail and a ground, with that ground.
fn capacitors_on(doc: &SchematicDocument, rail: NetId) -> Vec<(&SchematicComponent, NetId)> {
    doc.components
        .iter()
        .filter(|c| is_fitted(c) && ComponentClass::classify(c) == ComponentClass::Capacitor)
        .filter_map(|c| {
            let nets: Vec<NetId> = pins_of(doc, c).filter_map(|p| p.net).collect();
            let back = nets.iter().copied().find(|n| is_ground(doc, *n))?;
            nets.contains(&rail).then_some((c, back))
        })
        .collect()
}

/// The part a rail comes from: what gives power, else a coil or bead it comes through, else a plug.
fn source_of(doc: &SchematicDocument, rail: NetId, load: &str) -> Option<String> {
    let rank = |c: &SchematicComponent| {
        let gives = pins_of(doc, c).any(|p| p.net == Some(rail) && p.kind == PinKind::PowerOut);
        match ComponentClass::classify(c) {
            _ if gives => 0,
            ComponentClass::Regulator => 1,
            ComponentClass::Inductor => 2,
            ComponentClass::Source => 3,
            _ if c.reference.starts_with(['J', 'P']) => 4,
            _ => 9,
        }
    };
    doc.components
        .iter()
        .filter(|c| is_fitted(c) && !c.is_power_symbol() && !c.is_pwr_flag() && c.part != load)
        .filter(|c| pins_of(doc, c).any(|p| p.net == Some(rail)))
        .map(|c| (rank(c), c.part.clone()))
        .filter(|c| c.0 < 9)
        .min()
        .map(|c| c.1)
}

/// The loops of a rail as the chip sees them.
#[derive(Debug, Clone, Default)]
struct Loops {
    nanohenries: Vec<Vec<f64>>,
    /// At [`EDGE_HZ`].
    ohms: Vec<Vec<f64>>,
    plane_pf: f64,
}

impl Loops {
    /// Loops that know nothing of each other.
    fn alone(nanohenries: &[f64]) -> Self {
        let square = |v: &[f64]| -> Vec<Vec<f64>> {
            (0..v.len())
                .map(|a| {
                    (0..v.len())
                        .map(|b| if a == b { v[a] } else { 0.0 })
                        .collect()
                })
                .collect()
        };
        Self {
            nanohenries: square(nanohenries),
            ohms: square(&vec![0.002; nanohenries.len()]),
            plane_pf: 0.0,
        }
    }

    /// Put other loops, which don't couple with these, behind them.
    fn extend(&mut self, nanohenries: &[f64]) {
        let more = Self::alone(nanohenries);
        let (old, new) = (self.nanohenries.len(), nanohenries.len());
        for (mine, theirs) in [
            (&mut self.nanohenries, more.nanohenries),
            (&mut self.ohms, more.ohms),
        ] {
            for row in mine.iter_mut() {
                row.extend(vec![0.0; new]);
            }
            mine.extend(theirs.into_iter().map(|r| [vec![0.0; old], r].concat()));
        }
    }
}

/// What is at the end of a loop.
#[derive(Debug, Clone, Copy)]
struct End {
    farads: f64,
    ohm: f64,
}

/// Impedance at the chip, and the current in every loop for one ampere into it. Loops without an end
/// carry nothing.
fn look(
    loops: &Loops,
    ends: &[Option<End>],
    has_source: bool,
    hertz: f64,
) -> (Complex64, Vec<Complex64>) {
    let w = TAU * hertz;
    let zero = Complex64::new(0.0, 0.0);
    // Skin depth: less resistance lower down, but never less than that of the whole copper.
    let skin = (hertz / EDGE_HZ).sqrt().max(0.2);
    let used: Vec<usize> = (0..ends.len()).filter(|&k| ends[k].is_some()).collect();
    let n = used.len();
    let mut m: Vec<Vec<Complex64>> = used
        .iter()
        .map(|&a| {
            let row = used.iter().map(|&b| {
                Complex64::new(loops.ohms[a][b] * skin, w * loops.nanohenries[a][b] * 1e-9)
            });
            row.chain([Complex64::new(1.0, 0.0)]).collect()
        })
        .collect();
    for (row, &k) in used.iter().enumerate() {
        if let Some(e) = ends[k] {
            m[row][row] += Complex64::new(e.ohm, -1.0 / (w * e.farads));
        }
    }
    // The matrix is symmetric with a positive real part, so it needs no search for a pivot.
    for k in 0..n {
        let pivot = m[k][k];
        for v in &mut m[k][k..] {
            *v /= pivot;
        }
        let row = m[k].clone();
        for (_, other) in m.iter_mut().enumerate().filter(|(i, _)| *i != k) {
            let f = other[k];
            for (v, by) in other[k..].iter_mut().zip(&row[k..]) {
                *v -= f * by;
            }
        }
    }
    let mut siemens: Complex64 = m.iter().map(|r| r[n]).sum();
    siemens += Complex64::new(0.0, w * loops.plane_pf * 1e-12);
    if has_source {
        siemens += Complex64::new(SOURCE_OHM, w * SOURCE_NH * 1e-9).inv();
    }
    let z = if siemens.norm() > 1e-12 {
        siemens.inv()
    } else {
        Complex64::new(1e12, 0.0)
    };
    let mut amps = vec![zero; ends.len()];
    for (row, &k) in used.iter().enumerate() {
        amps[k] = m[row][n] * z;
    }
    (z, amps)
}

fn frequencies(up_to_hz: f64) -> Vec<f64> {
    let step = 10f64.powf(1.0 / f64::from(POINTS_PER_DECADE));
    let mut out = Vec::new();
    let mut f = 1e4;
    while f < up_to_hz * 4.0 {
        out.push(f);
        f *= step;
    }
    // Both ends of what is judged are among them.
    out.extend([FROM_HZ, up_to_hz]);
    out.sort_by(f64::total_cmp);
    out.dedup_by(|a, b| (*a / *b - 1.0).abs() < 1e-3);
    out
}

/// A rail with its capacitors, to ask what the chip sees.
#[derive(Debug)]
struct Rail<'a> {
    loops: &'a Loops,
    models: Vec<CapacitorModel>,
    has_source: bool,
    need: Need,
}

impl Rail<'_> {
    /// Ends with the least, a middle and the most of every capacitor. `used` says which are there.
    fn cases(&self, used: &[bool]) -> [Vec<Option<End>>; 3] {
        [0.0, 0.5, 1.0].map(|at| {
            self.models
                .iter()
                .zip(used)
                .map(|(m, on)| {
                    let farads = m.farads[0].powf(1.0 - at) * m.farads[1].powf(at);
                    on.then_some(End { farads, ohm: m.ohm })
                })
                .collect()
        })
    }

    /// The worst of the cases.
    fn ohms_at(&self, cases: &[Vec<Option<End>>], hertz: f64) -> f64 {
        cases
            .iter()
            .map(|c| look(self.loops, c, self.has_source, hertz).0.norm())
            .fold(0.0, f64::max)
    }

    fn weakest(&self, used: &[bool], hertz: &[f64]) -> Weakest {
        let cases = self.cases(used);
        hertz
            .iter()
            .filter(|f| self.judges(**f))
            .map(|&f| (f, self.ohms_at(&cases, f)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(
                Weakest {
                    hertz: FROM_HZ,
                    ohms: 0.0,
                    times: 0.0,
                },
                |(hertz, ohms)| Weakest {
                    hertz,
                    ohms,
                    times: ohms / self.need.target_ohm,
                },
            )
    }

    fn judges(&self, hertz: f64) -> bool {
        (FROM_HZ * 0.999..=self.need.up_to_hz * 1.001).contains(&hertz)
    }

    /// Leave out one after the other as long as the target is met, first what is missed least.
    fn spare(&self, hertz: &[f64]) -> Vec<bool> {
        // Every third point is enough to choose by. The outcome is checked on all of them.
        let coarse: Vec<f64> = hertz.iter().copied().step_by(3).collect();
        let mut used = vec![true; self.models.len()];
        loop {
            let best = (0..used.len())
                .filter(|&k| used[k])
                .map(|k| {
                    let mut without = used.clone();
                    without[k] = false;
                    (self.weakest(&without, &coarse).times, without)
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            match best {
                Some((times, without))
                    if times <= 0.9 && self.weakest(&without, hertz).times <= 0.9 =>
                {
                    used = without;
                }
                _ => return used.iter().map(|u| !u).collect(),
            }
        }
    }
}

fn verdict_of(w: &Weakest) -> SupplyVerdict {
    if w.times <= 1.0 {
        SupplyVerdict::Good
    } else if w.times <= 2.0 {
        SupplyVerdict::Risky
    } else {
        SupplyVerdict::Bad
    }
}

/// `4.7 µF`, `35 mΩ`.
fn eng(v: f64, unit: &str) -> String {
    let (k, prefix) = match v.abs() {
        a if a >= 1e6 => (1e-6, "M"),
        a if a >= 1e3 => (1e-3, "k"),
        a if a >= 1.0 || a == 0.0 => (1.0, ""),
        a if a >= 1e-3 => (1e3, "m"),
        a if a >= 1e-6 => (1e6, "µ"),
        a if a >= 1e-9 => (1e9, "n"),
        _ => (1e12, "p"),
    };
    let n = v * k;
    let digits = usize::from(n < 9.95 && (n - n.round()).abs() > 0.05);
    format!("{n:.digits$} {prefix}{unit}")
}

/// A capacitor on the board, or one to be put there.
#[derive(Debug, Clone)]
struct Way {
    rail: Vec<usize>,
    back: Vec<usize>,
}

/// The pads of a chip that its supply comes in and goes out by.
#[derive(Debug, Clone)]
struct Seat {
    rail: Vec<usize>,
    back: Vec<usize>,
}

/// What the field says about the ways between a chip and its capacitors. Those that no copper joins
/// come back by number.
struct Solved {
    loops: Loops,
    joined: Vec<usize>,
    fast: probio_field::peec::Fast,
    metal: probio_field::raster::Conductors,
}

impl Solved {
    fn of(
        layout: &BoardLayout,
        seat: &Seat,
        ways: &[Way],
        progress: &mut dyn FnMut(f64) -> bool,
    ) -> Result<Self, String> {
        let pads: Vec<&Pad> = ways
            .iter()
            .flat_map(|w| w.rail.iter().chain(&w.back))
            .chain(&seat.rail)
            .chain(&seat.back)
            .map(|&p| &layout.pads[p])
            .collect();
        let nets = pads.iter().filter_map(|p| p.net).collect();
        let effort = Effort {
            coils: 0,
            cells: 40_000,
            finest_mm: 0.1,
        };
        // Current in planes takes wide bows. What is cut off here counts as not there.
        let span = pads
            .iter()
            .map(|p| distance(p.at, pads[0].at))
            .fold(0.0, f64::max);
        let metal = around(layout, &pads, &nets, MARGIN_MM + 0.5 * span, effort)
            .ok_or("This part of the board is too large to solve")?;
        let field = Field::for_edges(&metal, EDGE_HZ);
        let nodes = |pads: &[usize]| nodes_of(&metal, layout, pads);
        let (rail, back) = (nodes(&seat.rail), nodes(&seat.back));
        let mut joined = Vec::new();
        let mut loops: Vec<Vec<Port>> = Vec::new();
        for (k, w) in ways.iter().enumerate() {
            let legs = [
                Port {
                    plus: rail.clone(),
                    minus: nodes(&w.rail),
                },
                Port {
                    plus: nodes(&w.back),
                    minus: back.clone(),
                },
            ];
            if legs.iter().all(|p| field.joins(p)) {
                joined.push(k);
                loops.push(legs.to_vec());
            }
        }
        if loops.is_empty() {
            return Err("None of its capacitors is joined to it by copper yet".to_string());
        }
        if !progress(0.15) {
            return Err(String::new());
        }
        #[allow(clippy::cast_precision_loss)]
        let share = |done: usize| 0.15 + 0.75 * done as f64 / loops.len() as f64;
        let fast = field
            .fast_loops(&loops, ACCURACY, &mut |done| progress(share(done)))
            .ok_or_else(String::new)?;
        let on = layout.pads[seat.rail[0]]
            .net
            .and_then(|n| u32::try_from(n).ok());
        let grounds: Vec<u32> = seat
            .back
            .iter()
            .filter_map(|&p| u32::try_from(layout.pads[p].net?).ok())
            .collect();
        let plane_pf = on.map_or(0.0, |n| capacitance_to_ground(layout, &metal, n, &grounds));
        Ok(Self {
            loops: Loops {
                nanohenries: fast.nanohenries.clone(),
                ohms: fast.ohms.clone(),
                plane_pf,
            },
            joined,
            fast,
            metal,
        })
    }

    fn map(&self, amps: &[f64]) -> FlowMap {
        flow_map(&self.metal, &self.fast, amps)
    }
}

/// Inductance inside a capacitor.
fn body_nh(layout: &BoardLayout, w: &Way) -> f64 {
    match nearest(layout, &w.rail, &w.back) {
        Some((_, p, _)) if layout.pads[p].hole > 0.0 => LEADED_BODY_NH,
        Some((mm, _, _)) => BODY_NH_PER_MM * mm,
        None => 0.5,
    }
}

/// Everything about one rail at one chip that doesn't depend on what is asked of it.
#[derive(Debug)]
pub struct SupplyCopper {
    load: Load,
    models: Vec<CapacitorModel>,
    /// In the order of `models`.
    loops: Loops,
    estimated: Vec<bool>,
    millimetres: Vec<Option<f64>>,
    unrouted: Vec<String>,
    source: Option<String>,
    solved: Option<Solved>,
    seat: Option<Seat>,
    ways: Vec<Way>,
    /// Why there is no board in it.
    why_not: Option<String>,
    middle: Option<Point>,
}

impl std::fmt::Debug for Solved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Solved({} loops)", self.joined.len())
    }
}

impl SupplyCopper {
    /// Solve the copper between a chip and the capacitors of one of its rails. None if `progress`
    /// says to stop.
    pub fn new(
        doc: &SchematicDocument,
        copper: Option<&BoardCopper>,
        load: &Load,
        volts: Option<f64>,
        progress: &mut dyn FnMut(f64) -> bool,
    ) -> Option<Self> {
        let rail = doc.nets.iter().find(|n| n.name == load.net)?.id;
        let ground = ground_of(doc, &load.part)?;
        let mut found: Vec<(Option<f64>, CapacitorModel, Option<Way>)> = Vec::new();
        let mut unrouted = Vec::new();
        let on_board = copper.map(|c| (&c.layout, places(doc, &c.layout)));
        let pads = |net: NetId, part: &str| {
            let (_, places) = on_board.as_ref()?;
            let t = places.get(&net.0)?.iter().find(|t| t.part == part)?;
            Some(t.pads.clone())
        };
        let seat = pads(rail, &load.part)
            .zip(pads(ground, &load.part))
            .map(|(rail, back)| Seat { rail, back });
        for (c, back) in capacitors_on(doc, rail) {
            let Some(model) = CapacitorModel::new(c, volts) else {
                continue;
            };
            let way = (back == ground)
                .then(|| pads(rail, &c.part).zip(pads(back, &c.part)))
                .flatten()
                .map(|(rail, back)| Way { rail, back });
            let mm = seat
                .as_ref()
                .zip(way.as_ref())
                .zip(copper)
                .and_then(|((s, w), c)| Some(nearest(&c.layout, &w.rail, &s.rail)?.0));
            if seat.is_some() && way.is_none() {
                unrouted.push(c.part.clone());
                continue;
            }
            found.push((mm, model, way));
        }
        found.sort_by(|a, b| {
            let key = |x: &(Option<f64>, CapacitorModel, Option<Way>)| x.0.unwrap_or(0.0);
            key(a)
                .total_cmp(&key(b))
                .then_with(|| a.1.part.cmp(&b.1.part))
        });

        let mut why_not = match (&on_board, &seat) {
            (None, _) => Some("There is no board yet".to_string()),
            (_, None) => Some(format!("{} is not on the board yet", load.part)),
            _ => None,
        };
        let mut solved = None;
        let mut ways = Vec::new();
        let near = found
            .iter()
            .take(MOST_SOLVED)
            .take_while(|f| f.0.is_some_and(|mm| mm < NEAR_MM))
            .count();
        let mut order: Vec<usize> = Vec::new();
        if let (Some(seat), Some((layout, _)), true) = (&seat, &on_board, near > 0) {
            ways = found[..near].iter().filter_map(|f| f.2.clone()).collect();
            match Solved::of(layout, seat, &ways, progress) {
                Ok(s) => {
                    for (k, f) in found[..near].iter().enumerate() {
                        if !s.joined.contains(&k) {
                            unrouted.push(f.1.part.clone());
                        }
                    }
                    order.clone_from(&s.joined);
                    ways = s.joined.iter().map(|&k| ways[k].clone()).collect();
                    solved = Some(s);
                }
                Err(why) if why.is_empty() => return None,
                Err(why) => {
                    unrouted.extend(found[..near].iter().map(|f| f.1.part.clone()));
                    why_not = Some(why);
                }
            }
        }
        let mut loops = solved
            .as_ref()
            .map_or_else(Loops::default, |s| s.loops.clone());
        if let Some((layout, _)) = &on_board {
            for (k, w) in ways.iter().enumerate().take(loops.nanohenries.len()) {
                loops.nanohenries[k][k] += body_nh(layout, w);
            }
        }
        let exact = order.len();
        let rest: Vec<usize> = if seat.is_some() {
            (near..found.len()).collect()
        } else {
            (0..found.len()).collect()
        };
        let guess: Vec<f64> = rest
            .iter()
            .map(|&k| USUAL_NH + found[k].0.map_or(0.0, |mm| mm * FAR_NH_PER_MM))
            .collect();
        loops.extend(&guess);
        order.extend(rest);
        let middle = seat.as_ref().zip(copper).map(|(s, c)| {
            #[allow(clippy::cast_precision_loss)]
            let mean = |k: usize| {
                s.rail.iter().map(|&p| c.layout.pads[p].at[k]).sum::<f64>() / s.rail.len() as f64
            };
            [mean(0), mean(1)]
        });
        Some(Self {
            middle,
            load: load.clone(),
            models: order.iter().map(|&k| found[k].1.clone()).collect(),
            loops,
            estimated: (0..order.len()).map(|k| k >= exact).collect(),
            millimetres: order.iter().map(|&k| found[k].0).collect(),
            unrouted,
            source: source_of(doc, rail, &load.part),
            solved,
            seat,
            ways,
            why_not,
        })
    }

    fn rail(&self, need: Need) -> Rail<'_> {
        Rail {
            loops: &self.loops,
            models: self.models.clone(),
            has_source: self.source.is_some(),
            need,
        }
    }

    /// Hold it against what is asked.
    #[must_use]
    pub fn judge(&self, need: Need) -> SupplyReport {
        let rail = self.rail(need);
        let hertz = frequencies(need.up_to_hz);
        let all = vec![true; self.models.len()];
        let cases = rail.cases(&all);
        let ohms: Vec<f64> = hertz.iter().map(|&f| rail.ohms_at(&cases, f)).collect();
        let printed: Vec<Option<End>> = self
            .models
            .iter()
            .map(|m| {
                Some(End {
                    farads: m.nominal_f,
                    ohm: m.ohm,
                })
            })
            .collect();
        let see = |f: f64| look(&self.loops, &printed, rail.has_source, f).0.norm();
        let weakest = rail.weakest(&all, &hertz);
        let verdict = verdict_of(&weakest);
        let spare = if verdict == SupplyVerdict::Good {
            rail.spare(&hertz)
        } else {
            vec![false; self.models.len()]
        };
        // The case that is worst there says where the current goes.
        let (z, amps) = cases
            .iter()
            .map(|c| look(&self.loops, c, rail.has_source, weakest.hertz))
            .max_by(|a, b| a.0.norm().total_cmp(&b.0.norm()))
            .unwrap_or_default();
        let total: f64 = amps.iter().map(|a| a.norm()).sum::<f64>().max(1e-30);
        let holds_to_hz = hertz
            .iter()
            .zip(&ohms)
            .filter(|(f, _)| rail.judges(**f))
            .take_while(|(_, z)| **z <= need.target_ohm)
            .last()
            .map(|(f, _)| *f)
            .filter(|_| !self.models.is_empty());
        let capacitors: Vec<CapacitorInUse> = self
            .models
            .iter()
            .enumerate()
            .map(|(k, model)| CapacitorInUse {
                model: model.clone(),
                nanohenries: self.loops.nanohenries[k][k],
                estimated: self.estimated[k],
                millimetres: self.millimetres[k],
                share: amps[k].norm() / total,
                spare: spare[k],
            })
            .collect();
        let map = self.solved.as_ref().map(|s| {
            let into: Vec<f64> = (0..s.joined.len()).map(|k| amps[k].re).collect();
            s.map(&into)
        });
        let mut out = SupplyReport {
            net: self.load.net.clone(),
            part: self.load.part.clone(),
            volts: need.volts,
            verdict: if self.models.is_empty() && self.unrouted.is_empty() {
                SupplyVerdict::Bad
            } else if self.models.is_empty() {
                SupplyVerdict::Open
            } else {
                verdict
            },
            headline: String::new(),
            because: String::new(),
            todo: String::new(),
            target_ohm: need.target_ohm,
            band_hz: [FROM_HZ, need.up_to_hz],
            capacitors,
            unrouted: self.unrouted.clone(),
            source: self.source.clone(),
            ohms_nominal: hertz.iter().map(|&f| see(f)).collect(),
            hertz,
            ohms,
            weakest,
            holds_to_hz,
            plane_pf: self.loops.plane_pf,
            grid_mm: self.solved.as_ref().map(|s| s.metal.grid.pitch),
            map,
            middle: self.middle,
        };
        out.describe(z, &amps, self.why_not.as_deref());
        out
    }

    /// The fewest capacitors to add next to the chip that meet the target, or the best that up to
    /// four can do. Each is put where it fits and solved with the rest. None if stopped.
    pub fn improve(
        &self,
        copper: &BoardCopper,
        need: Need,
        progress: &mut dyn FnMut(f64) -> bool,
    ) -> Option<Vec<SupplyFix>> {
        let layout = &copper.layout;
        let now = self
            .rail(need)
            .weakest(&vec![true; self.models.len()], &frequencies(need.up_to_hz));
        let Some(seat) = self.seat.as_ref().filter(|_| now.times > 1.0) else {
            return Some(Vec::new());
        };
        let Some((changed, ways, outlines, layer)) = add_beside(layout, seat) else {
            return Some(Vec::new());
        };
        let mut all = self.ways.clone();
        all.extend(ways.iter().cloned());
        let solved = match Solved::of(&changed, seat, &all, progress) {
            Ok(s) => s,
            Err(why) if why.is_empty() => return None,
            Err(_) => return Some(Vec::new()),
        };
        let old = self.ways.len();
        let mut loops = solved.loops.clone();
        for (row, &k) in solved.joined.iter().enumerate() {
            loops.nanohenries[row][row] += body_nh(&changed, &all[k]);
        }
        // Those too far away to be solved stay as they were.
        let far = self.ways.len()..self.models.len();
        let guess: Vec<f64> = far.clone().map(|k| self.loops.nanohenries[k][k]).collect();
        loops.extend(&guess);
        let known = solved
            .joined
            .iter()
            .map(|&k| self.models.get(k).filter(|_| k < old));
        let models: Vec<CapacitorModel> = known
            .map(|m| {
                m.cloned()
                    .unwrap_or_else(|| CapacitorModel::to_add(1e-7, need.volts))
            })
            .chain(far.map(|k| self.models[k].clone()))
            .collect();
        let places: Vec<(usize, usize)> = solved
            .joined
            .iter()
            .enumerate()
            .filter(|(_, k)| **k >= old)
            .map(|(row, k)| (row, k - old))
            .collect();
        let mut rail = Rail {
            loops: &loops,
            models,
            has_source: self.source.is_some(),
            need,
        };
        let hertz = frequencies(need.up_to_hz);
        let coarse: Vec<f64> = hertz.iter().copied().step_by(3).collect();
        let mut used: Vec<bool> = (0..rail.models.len())
            .map(|row| places.iter().all(|p| p.0 != row))
            .collect();
        let mut best: Option<SupplyFix> = None;
        let mut added: Vec<(usize, f64)> = Vec::new();
        for _ in 0..places.len() {
            // One more, wherever and of whatever value helps most.
            let mut found: Option<(f64, usize, f64)> = None;
            let free: Vec<usize> = places.iter().map(|p| p.0).filter(|&r| !used[r]).collect();
            for row in free {
                used[row] = true;
                for farads in VALUES_TO_ADD {
                    rail.models[row] = CapacitorModel::to_add(farads, need.volts);
                    let times = rail.weakest(&used, &coarse).times;
                    // A larger one has to be worth it.
                    if found.as_ref().map_or(true, |f| times < 0.97 * f.0) {
                        found = Some((times, row, farads));
                    }
                }
                used[row] = false;
            }
            let Some((_, row, farads)) = found else { break };
            used[row] = true;
            rail.models[row] = CapacitorModel::to_add(farads, need.volts);
            added.push((row, farads));
            let weakest = rail.weakest(&used, &hertz);
            let last = best.as_ref().map_or(now.times, |b| b.weakest.times);
            if weakest.times > 0.95 * last {
                break;
            }
            let cases = rail.cases(&used);
            let (_, amps) = look(&loops, &cases[1], rail.has_source, weakest.hertz);
            let into: Vec<f64> = (0..solved.joined.len()).map(|k| amps[k].re).collect();
            let outline = added
                .iter()
                .filter_map(|a| places.iter().find(|p| p.0 == a.0))
                .flat_map(|p| outlines[p.1].clone())
                .collect();
            best = Some(SupplyFix {
                text: format!("Add {} next to {}", in_words(&added), self.load.part),
                farads: added.iter().map(|a| a.1).collect(),
                outline,
                layer,
                ohms: hertz.iter().map(|&f| rail.ohms_at(&cases, f)).collect(),
                weakest,
                verdict: verdict_of(&weakest),
                map: solved.map(&into),
            });
            if weakest.times <= 1.0 {
                break;
            }
        }
        Some(best.into_iter().collect())
    }
}

/// `2 × 1 µF and 100 nF`.
fn in_words(added: &[(usize, f64)]) -> String {
    let mut kinds: Vec<(f64, usize)> = Vec::new();
    for &(_, f) in added {
        match kinds.iter_mut().find(|k| (k.0 / f - 1.0).abs() < 1e-6) {
            Some(k) => k.1 += 1,
            None => kinds.push((f, 1)),
        }
    }
    kinds.sort_by(|a, b| b.0.total_cmp(&a.0));
    let words: Vec<String> = kinds
        .iter()
        .map(|&(f, n)| {
            if n > 1 {
                format!("{n} × {}", eng(f, "F"))
            } else {
                eng(f, "F")
            }
        })
        .collect();
    words.join(" and ")
}

/// Room for capacitors next to a chip, with tracks and vias: the board with them, where their pads
/// are, their outlines, and the layer they are on.
#[allow(clippy::type_complexity)]
fn add_beside(
    layout: &BoardLayout,
    seat: &Seat,
) -> Option<(BoardLayout, Vec<Way>, Vec<Vec<Vec<Point>>>, usize)> {
    let mut pairs: Vec<[&Pad; 2]> = seat
        .rail
        .iter()
        .flat_map(|&a| {
            seat.back
                .iter()
                .map(move |&b| [&layout.pads[a], &layout.pads[b]])
        })
        .collect();
    pairs.sort_by(|a, b| distance(a[0].at, a[1].at).total_cmp(&distance(b[0].at, b[1].at)));
    // One way out for each supply pin.
    let mut seen: Vec<Point> = Vec::new();
    pairs.retain(|p| {
        let new = !seen.contains(&p[0].at);
        seen.push(p[0].at);
        new
    });
    pairs.truncate(2 * MOST_ADDED);
    let first = pairs.first()?;
    let side = *first[0].layers.first()?;
    let (rail, back) = (first[0].net?, first[1].net?);
    let mut changed = layout.clone();
    let reach = 14.0
        + pairs
            .iter()
            .map(|p| distance(p[0].at, first[0].at))
            .fold(0.0, f64::max);
    let mut local = nearby(&changed, first[0].at, reach);
    let new = [(-0.8, rail), (0.8, back)]
        .map(|(x, net)| Pad::rectangle("+C", net, [x, 0.0], side, [0.4, 0.45]));
    let (mut ways, mut outlines) = (Vec::new(), Vec::new());
    let mut turn = 0;
    for _ in 0..MOST_ADDED {
        // Each at another pin, as long as there are any with room.
        let found = (0..pairs.len()).find_map(|k| {
            let at = (turn + k) % pairs.len();
            let spot = fit(
                &mut local,
                [&new[0], &new[1]],
                pairs[at],
                "+C",
                &layout.fills,
            )?;
            Some((at, spot))
        });
        let Some((at, (_, pads, tracks))) = found else {
            break;
        };
        turn = at + 1;
        changed.tracks.extend(tracks.clone());
        local.tracks.extend(tracks);
        let k = changed.pads.len();
        outlines.push(pads.iter().flat_map(Pad::shape).collect());
        changed.pads.extend(pads.clone());
        local.pads.extend(pads.clone());
        for p in &pads {
            add_vias(&mut changed, &mut local, p);
        }
        ways.push(Way {
            rail: vec![k],
            back: vec![k + 1],
        });
    }
    (!ways.is_empty()).then_some((changed, ways, outlines, side))
}

impl SupplyReport {
    fn describe(&mut self, z: Complex64, amps: &[Complex64], why_not: Option<&str>) {
        let (net, part) = (&self.net, &self.part);
        let w = self.weakest;
        if self.capacitors.is_empty() {
            self.headline = if self.unrouted.is_empty() {
                format!("No capacitor on {net}")
            } else {
                "Not routed yet".to_string()
            };
            self.because = why_not.map_or_else(
                || format!("Nothing holds {net} up when {part} suddenly takes current."),
                |w| format!("{w}."),
            );
            self.todo = format!("Put 100 nF right at {part}.");
            return;
        }
        let at = format!("{} at {}", eng(w.ohms, "Ω"), eng(w.hertz, "Hz"));
        self.headline = match self.verdict {
            SupplyVerdict::Good => "Stays below the target",
            _ => "Above the target",
        }
        .to_string();
        let target = eng(self.target_ohm, "Ω");
        self.because = if self.verdict == SupplyVerdict::Good {
            format!("{part} sees at most {at}. The target is {target}.")
        } else {
            format!(
                "{part} sees {at}, {:.1} times the target of {target}.",
                w.times
            )
        };
        if let Some(why) = why_not {
            let _ = write!(
                self.because,
                " {why}, so {USUAL_NH} nH were assumed for the way to each capacitor."
            );
        }
        if self.verdict == SupplyVerdict::Good {
            let spare: Vec<&str> = self
                .capacitors
                .iter()
                .filter(|c| c.spare)
                .map(|c| c.model.part.as_str())
                .collect();
            if !spare.is_empty() {
                self.todo = format!(
                    "{part} would do without {}. Look at the other chips on {net} before leaving any out.",
                    spare.join(", ")
                );
            }
            return;
        }
        // Capacitors ring against each other where one is still a coil and another a capacitor.
        let mut strong: Vec<usize> = (0..amps.len()).collect();
        strong.sort_by(|&a, &b| amps[b].norm().total_cmp(&amps[a].norm()));
        let ring = strong
            .iter()
            .skip(1)
            .find(|&&b| {
                let a = amps[strong[0]];
                amps[b].norm() > 0.5 * a.norm() && (a * amps[b].conj()).re < 0.0
            })
            .map(|&b| [strong[0], b]);
        let source_takes = if self.source.is_some() {
            (z / Complex64::new(SOURCE_OHM, TAU * w.hertz * SOURCE_NH * 1e-9)).norm()
        } else {
            0.0
        };
        // An assumption is no ground for the harshest verdict.
        if source_takes > 0.3 && self.verdict == SupplyVerdict::Bad {
            self.verdict = SupplyVerdict::Risky;
        }
        let name = |k: usize| self.capacitors[k].model.part.clone();
        let left: f64 = self.capacitors.iter().map(|c| c.model.farads[0]).sum();
        let printed: f64 = self.capacitors.iter().map(|c| c.model.nominal_f).sum();
        let cause = if let Some([a, b]) = ring {
            format!("{} and {} ring against each other there.", name(a), name(b))
        } else if source_takes > 0.3 {
            let from = self.source.as_deref().unwrap_or("its source");
            format!(
                "The capacitors keep only {} in all there, too little to take over from {from}. That rests on the {SOURCE_NH} nH assumed for {from}.",
                eng(left, "F")
            )
        } else if z.im > 0.0 {
            format!(
                "The way from the capacitors to {part} is too long there: {:.1} nH for all of them together.",
                z.im / (TAU * w.hertz) * 1e9
            )
        } else if left < 0.8 * printed {
            format!(
                "Too little capacitance there: at this voltage as little as {} may be left of {}.",
                eng(left, "F"),
                eng(printed, "F")
            )
        } else {
            format!(
                "Too little capacitance there: {} in all.",
                eng(printed, "F")
            )
        };
        let _ = write!(self.because, " {cause}");
        self.todo = if ring.is_some() || (z.im > 0.0 && source_takes <= 0.3) {
            format!("Put capacitors closer to {part}, or more of them side by side.")
        } else {
            format!("Add capacitance to {net}, in a larger case or for a higher voltage.")
        };
    }
}

/// Capacitors that lose much of their value at the voltage they are at.
#[must_use]
pub fn weakened(report: &SupplyReport) -> Vec<&CapacitorInUse> {
    report
        .capacitors
        .iter()
        .filter(|c| c.model.kind == CapacitorKind::ClassTwo)
        .filter(|c| c.model.farads[1] < 0.8 * c.model.nominal_f)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(farads: f64, ohm: f64) -> End {
        End { farads, ohm }
    }

    #[test]
    fn one_capacitor_is_a_series_circuit() {
        let loops = Loops {
            ohms: vec![vec![0.0]],
            ..Loops::alone(&[2.0])
        };
        for f in [1e4, 1e6, 3.559e6, 1e8] {
            let w = TAU * f;
            let known = Complex64::new(0.01, w * 2e-9 - 1.0 / (w * 1e-6));
            let (z, amps) = look(&loops, &[Some(c(1e-6, 0.01))], false, f);
            assert!((z - known).norm() < 1e-9 * known.norm(), "{f}: {z} {known}");
            assert!((amps[0].re - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn coupled_loops_are_a_transformer() {
        // Two alike with mutual inductance: (L + M) / 2 together.
        let mut loops = Loops::alone(&[2.0, 2.0]);
        loops.nanohenries[0][1] = 1.0;
        loops.nanohenries[1][0] = 1.0;
        let end = Some(c(1.0, 0.0));
        let (z, amps) = look(&loops, &[end, end], false, 1e8);
        let nh = z.im / (TAU * 1e8) * 1e9;
        assert!((nh - 1.5).abs() < 1e-6, "{nh}");
        assert!((amps[0] - amps[1]).norm() < 1e-12);
        // With one left out the other is alone.
        let (z, _) = look(&loops, &[end, None], false, 1e8);
        assert!((z.im / (TAU * 1e8) * 1e9 - 2.0).abs() < 1e-6);
    }

    #[test]
    fn figures_are_written_short() {
        assert_eq!(eng(4.7e-6, "F"), "4.7 µF");
        assert_eq!(eng(1e-7, "F"), "100 nF");
        assert_eq!(eng(0.0351, "Ω"), "35 mΩ");
        assert_eq!(eng(5e7, "Hz"), "50 MHz");
    }
}
