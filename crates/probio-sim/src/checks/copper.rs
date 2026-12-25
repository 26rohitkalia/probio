//! What the board's copper costs: voltage lost on the way to each part, and tracks that get warm.
//!
//! The currents are the averages of the simulation, plus what the user says each chip draws.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use probio_core::NetId;
use probio_kicad::layout::{distance, Point};
use probio_kicad::{ComponentClass, PinKind, PlacedPin, SchematicComponent};

use super::{
    amps, list, volts, Basis, Board, BoardFlows, ChipSupply, Draft, NetFlow, PartHeat, PinDrop,
    PROBLEM, RISK,
};
use crate::copper::heat::{Warmth, AIR_C};
use crate::copper::{via_warming_c, warming_c, BoardCopper, NetDrop};
use crate::deck::resolve_ordered_pin_ids;
use crate::instruments::extract_real_component_vi;
use crate::regulators::{
    feedback_design, is_ground, neighbours, pins_of, regulator_input, regulator_output,
    stated_volts, RegulatorShape,
};

/// Less than this through a net is not worth solving.
const LEAST_A: f64 = 1e-3;

/// Ripple is looked at in this many moments at most.
const MOMENTS: usize = 4000;

/// How a current moves around its average, as values whose squares add up to its variance.
fn ripple_of(time: &[f64], ys: &[f64], mean: f64) -> Vec<f64> {
    let n = time.len().min(ys.len());
    if n < 2 || time[n - 1] <= time[0] {
        return Vec::new();
    }
    // An odd stride, so that it does not keep step with a signal sampled in powers of two.
    let stride = n.div_ceil(MOMENTS) | 1;
    let span = time[n - 1] - time[0];
    (0..n)
        .step_by(stride)
        .map(|k| {
            let from = time[k.saturating_sub(stride / 2)];
            let to = time[(k + stride.div_ceil(2)).min(n - 1)];
            (ys[k] - mean) * ((to - from) / span).sqrt()
        })
        .collect()
}

/// Average over time, however uneven the steps are.
pub(crate) fn average(time: &[f64], ys: &[f64]) -> f64 {
    let n = time.len().min(ys.len());
    if n < 2 || time[n - 1] <= time[0] {
        return ys.first().copied().unwrap_or(0.0);
    }
    let area: f64 = (1..n)
        .map(|k| (time[k] - time[k - 1]) * 0.5 * (ys[k] + ys[k - 1]))
        .sum();
    area / (time[n - 1] - time[0])
}

/// Chips whose supply current the simulation doesn't know, one entry for each supply they have.
pub(super) fn chip_supplies(board: &Board) -> Vec<ChipSupply> {
    let mut out: Vec<ChipSupply> = Vec::new();
    for chip in &board.chips {
        if !matches!(
            chip.class,
            ComponentClass::Subcircuit | ComponentClass::Mcu | ComponentClass::DnpMechanical
        ) {
            continue;
        }
        for pin in chip.pins(board.doc).filter(|p| board.is_supply_pin(p)) {
            // A net KiCad numbered can have another number tomorrow, so nothing is kept for it.
            let Some(net) = pin
                .net
                .and_then(|n| board.doc.nets.get(n.0 as usize))
                .filter(|n| !n.is_unnamed())
                .map(|n| n.name.clone())
            else {
                continue;
            };
            if out.iter().any(|s| s.part == chip.part && s.net == net) {
                continue;
            }
            let amps = board
                .input
                .loads
                .iter()
                .find(|l| l.part == chip.part && l.net == net)
                .map(|l| l.amps);
            out.push(ChipSupply {
                part: chip.part.to_string(),
                net,
                amps,
            });
        }
    }
    out
}

/// Currents pushed into the nets by each pin, in amps. What a pin takes is negative.
pub(super) struct Pushes<'b, 'a> {
    board: &'b Board<'a>,
    by_pin: HashMap<u32, f64>,
    /// See [`ripple_of`], for each part that has any.
    ripples: Vec<Vec<f64>>,
    /// Which of them a pin has, and whether it pushes or takes it.
    ripple_at: HashMap<u32, (usize, f64)>,
    /// Average watts each part turns into heat.
    pub heat: BTreeMap<&'a str, f64>,
}

impl<'a> Pushes<'_, 'a> {
    /// Share a current between the pins of a part on one net.
    fn add(&mut self, part: &str, net: NetId, amps: f64) {
        let pins: Vec<u32> = self
            .board
            .fitted_pins_on(net)
            .filter(|p| self.part(p) == part)
            .map(|p| p.id.0)
            .collect();
        self.share(&pins, amps);
    }

    fn share(&mut self, pins: &[u32], amps: f64) {
        #[allow(clippy::cast_precision_loss)]
        let share = amps / pins.len().max(1) as f64;
        for &pin in pins {
            *self.by_pin.entry(pin).or_default() += share;
        }
    }

    pub fn part(&self, pin: &PlacedPin) -> &'a str {
        &self.board.doc.components[pin.component.0 as usize].part
    }

    pub fn at(&self, pin: &PlacedPin) -> f64 {
        self.by_pin.get(&pin.id.0).copied().unwrap_or(0.0)
    }

    /// Split the ripple of some pins into patterns that are independent of each other. What a track
    /// carries in each of them adds up in squares. The first few hold nearly all of it.
    fn ripple(&self, pins: &[u32]) -> Vec<Vec<(u32, f64)>> {
        const MOST: usize = 6;
        let of: Vec<(u32, &[f64], f64)> = pins
            .iter()
            .filter_map(|p| {
                let &(i, sign) = self.ripple_at.get(p)?;
                Some((*p, self.ripples[i].as_slice(), sign))
            })
            .collect();
        let dot = |a: usize, b: usize| {
            let sum: f64 = of[a].1.iter().zip(of[b].1).map(|(x, y)| x * y).sum();
            sum * of[a].2 * of[b].2
        };
        let mut left: Vec<f64> = (0..of.len()).map(|i| dot(i, i)).collect();
        let whole: f64 = left.iter().sum();
        let mut patterns: Vec<Vec<f64>> = Vec::new();
        while patterns.len() < MOST {
            let Some(top) = (0..of.len()).max_by(|&a, &b| left[a].total_cmp(&left[b])) else {
                break;
            };
            if left[top] < LEAST_A * LEAST_A || left.iter().sum::<f64>() < 0.01 * whole {
                break;
            }
            let scale = left[top].sqrt();
            let next: Vec<f64> = (0..of.len())
                .map(|i| {
                    let known: f64 = patterns.iter().map(|l| l[i] * l[top]).sum();
                    (dot(i, top) - known) / scale
                })
                .collect();
            for (l, x) in left.iter_mut().zip(&next) {
                *l = (*l - x * x).max(0.0);
            }
            patterns.push(next);
        }
        patterns
            .into_iter()
            .map(|l| of.iter().map(|(p, _, _)| *p).zip(l).collect())
            .collect()
    }

    /// Effective value of the ripple at a pin.
    fn ripple_rms(&self, pin: u32) -> f64 {
        self.ripple_at.get(&pin).map_or(0.0, |&(i, _)| {
            self.ripples[i].iter().map(|x| x * x).sum::<f64>().sqrt()
        })
    }

    fn total(&self, net: NetId) -> f64 {
        self.board.fitted_pins_on(net).map(|p| self.at(p)).sum()
    }

    fn ground_of(&self, part: &str) -> Option<NetId> {
        let doc = self.board.doc;
        doc.components
            .iter()
            .filter(|c| c.part == part)
            .flat_map(|c| pins_of(doc, c))
            .filter_map(|p| p.net)
            .find(|n| is_ground(doc, *n))
    }

    /// A part takes this from a net and returns it to ground.
    fn draw(&mut self, part: &str, net: NetId, amps: f64) {
        // A chip may also make this supply itself, at another pin.
        let taking: Vec<u32> = self
            .board
            .fitted_pins_on(net)
            .filter(|p| self.part(p) == part && p.kind != PinKind::PowerOut)
            .map(|p| p.id.0)
            .collect();
        self.share(&taking, -amps);
        if let Some(ground) = self.ground_of(part) {
            self.add(part, ground, amps);
        }
    }
}

pub(super) struct Regulator<'a> {
    pub part: &'a str,
    pub input: NetId,
    pub output: NetId,
    pub shape: RegulatorShape,
    /// The coil between it and its output, with the net between the two.
    coil: Option<(&'a str, NetId)>,
}

pub(super) fn regulators<'a>(board: &Board<'a>) -> Vec<Regulator<'a>> {
    let doc = board.doc;
    let mut out = Vec::new();
    for (i, comp) in doc.components.iter().enumerate() {
        if board.class[i] != ComponentClass::Regulator || !board.fitted[i] {
            continue;
        }
        let design = feedback_design(doc, comp, board.input.edits);
        let Some(output) = design
            .as_ref()
            .map(|d| d.output)
            .or_else(|| regulator_output(doc, comp))
        else {
            continue;
        };
        let Some(input) = regulator_input(doc, comp).filter(|n| *n != output) else {
            continue;
        };
        let direct = regulator_output(doc, comp) == Some(output);
        let coil = (!direct)
            .then(|| {
                neighbours(doc, output, ComponentClass::Inductor)
                    .find(|(_, far)| pins_of(doc, comp).any(|p| p.net == Some(*far)))
                    .map(|(l, far)| (l.part.as_str(), far))
            })
            .flatten();
        out.push(Regulator {
            part: &comp.part,
            input,
            output,
            shape: design.map_or(RegulatorShape::Linear, |d| d.shape),
            coil,
        });
    }
    out
}

/// Current could come onto the board here.
pub(super) fn is_entry(comp: &SchematicComponent) -> bool {
    let lib = comp.lib_id.to_ascii_uppercase();
    let letters: String = comp
        .reference
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect();
    ["CONN", "JACK", "USB", "BATTERY", "SCREW_TERMINAL"]
        .iter()
        .any(|w| lib.contains(w))
        || matches!(
            letters.to_ascii_uppercase().as_str(),
            "J" | "P" | "CN" | "CON" | "X" | "BT" | "BAT" | "USB"
        )
}

pub(super) fn currents<'b, 'a>(
    board: &'b Board<'a>,
    regulators: &[Regulator<'a>],
) -> Pushes<'b, 'a> {
    let doc = board.doc;
    let mut pushes = Pushes {
        board,
        by_pin: HashMap::new(),
        ripples: Vec::new(),
        ripple_at: HashMap::new(),
        heat: BTreeMap::new(),
    };
    let Some(plot) = board.input.plot else {
        return pushes;
    };
    for (i, comp) in doc.components.iter().enumerate() {
        let ends = match board.class[i] {
            _ if !board.fitted[i] => continue,
            ComponentClass::Resistor
            | ComponentClass::Capacitor
            | ComponentClass::Inductor
            | ComponentClass::Diode
            | ComponentClass::Zener
            | ComponentClass::Led
            | ComponentClass::Switch
            | ComponentClass::Source => [0, 1],
            ComponentClass::Mosfet | ComponentClass::Bjt | ComponentClass::Jfet => [0, 2],
            _ => continue,
        };
        let ordered = resolve_ordered_pin_ids(doc, comp);
        let (Some(from), Some(to)) = (ordered.get(ends[0]), ordered.get(ends[1])) else {
            continue;
        };
        let (across, through) =
            extract_real_component_vi(doc, comp, plot, board.input.ammeter_branches);
        if !matches!(
            board.class[i],
            ComponentClass::Capacitor | ComponentClass::Inductor | ComponentClass::Source
        ) {
            let power: Vec<f64> = across
                .iter()
                .zip(through.iter())
                .map(|(v, i)| v * i)
                .collect();
            let watts = average(&plot.x, &power).abs();
            if watts.is_finite() {
                *pushes.heat.entry(&comp.part).or_default() += watts;
            }
        }
        let mean = average(&plot.x, &through);
        if !mean.is_finite() {
            continue;
        }
        let ripple = ripple_of(&plot.x, &through, mean);
        if ripple.iter().map(|x| x * x).sum::<f64>() > LEAST_A * LEAST_A {
            pushes
                .ripple_at
                .insert(from.0, (pushes.ripples.len(), -1.0));
            pushes.ripple_at.insert(to.0, (pushes.ripples.len(), 1.0));
            pushes.ripples.push(ripple);
        }
        // What charges a capacitor during the run does not keep flowing.
        if board.class[i] != ComponentClass::Capacitor {
            *pushes.by_pin.entry(from.0).or_default() -= mean;
            *pushes.by_pin.entry(to.0).or_default() += mean;
        }
    }
    for load in board.input.loads {
        let net = doc.nets.iter().find(|n| n.name == load.net);
        if let Some(net) = net.filter(|n| board.raw_level(n.id).is_some_and(|l| l.max > 0.5)) {
            pushes.draw(&load.part, net.id, load.amps);
            let part = doc.components.iter().find(|c| c.part == load.part);
            if let (Some(part), Some(level)) = (part, board.raw_level(net.id)) {
                *pushes.heat.entry(&part.part).or_default() += level.settled * load.amps;
            }
        }
    }
    // A regulator takes in what its output needs, so those at the end of the chain come first.
    let mut waiting: Vec<&Regulator> = regulators.iter().collect();
    while !waiting.is_empty() {
        let ready = waiting
            .iter()
            .position(|r| !waiting.iter().any(|o| o.input == r.output))
            .unwrap_or(0);
        let r = waiting.remove(ready);
        let out = -pushes.total(r.output);
        let level = |n| board.raw_level(n).map_or(0.0, |l| l.settled);
        let (high, low) = (level(r.input), level(r.output));
        if out <= 0.0 || low < 0.5 {
            continue;
        }
        let taken = match r.shape {
            RegulatorShape::Linear => out,
            _ => out * low / (0.9 * high.max(0.5)),
        };
        *pushes.heat.entry(r.part).or_default() += (high * taken - low * out).max(0.0);
        let leaves = if let Some((coil, between)) = r.coil {
            pushes.add(coil, r.output, out);
            pushes.add(coil, between, -out);
            between
        } else {
            r.output
        };
        pushes.add(r.part, leaves, out);
        pushes.add(r.part, r.input, -taken);
        if let Some(ground) = pushes.ground_of(r.part) {
            pushes.add(r.part, ground, taken - out);
        }
    }
    pushes
}

/// A schematic net on the board: its copper, and the pads of each pin.
pub(super) struct OnBoard<'a> {
    pub net: usize,
    pub pads: Vec<(&'a PlacedPin, Vec<usize>)>,
    missing: Vec<&'a str>,
}

pub(super) fn find_on_board<'a>(
    board: &Board<'a>,
    pads: &HashMap<(&str, &str), Vec<usize>>,
    copper: &BoardCopper,
    net: NetId,
) -> Option<OnBoard<'a>> {
    let mut found = Vec::new();
    let mut missing = Vec::new();
    let mut votes: BTreeMap<usize, usize> = BTreeMap::new();
    for pin in board.fitted_pins_on(net) {
        let part = board.doc.components[pin.component.0 as usize].part.as_str();
        if let Some(on) = pads.get(&(part, pin.number.as_str())) {
            for n in on.iter().filter_map(|&p| copper.layout.pads[p].net) {
                *votes.entry(n).or_default() += 1;
            }
            found.push((pin, on.clone()));
        } else {
            missing.push(part);
        }
    }
    let net = votes.into_iter().max_by_key(|(_, n)| *n)?.0;
    for (pin, on) in &mut found {
        on.retain(|&p| copper.layout.pads[p].net == Some(net));
        if on.is_empty() {
            missing.push(&board.doc.components[pin.component.0 as usize].part);
        }
    }
    found.retain(|(_, on)| !on.is_empty());
    missing.sort_unstable();
    missing.dedup();
    Some(OnBoard {
        net,
        pads: found,
        missing,
    })
}

/// Where a net gets its current from.
struct Source<'a> {
    part: &'a str,
    pins: Vec<u32>,
}

/// One net with its currents, solved.
struct Solved<'a> {
    on_board: OnBoard<'a>,
    source: Source<'a>,
    drop: Arc<NetDrop>,
}

impl<'a> Solved<'a> {
    /// Average voltage at the pads of a part, relative to the source. The pins that are the source
    /// only count if asked for.
    fn at(&self, board: &Board<'a>, part: &str, of_source: bool) -> Option<f64> {
        let of: Vec<f64> = self
            .on_board
            .pads
            .iter()
            .filter(|(pin, _)| board.doc.components[pin.component.0 as usize].part == part)
            .filter(|(pin, _)| self.source.pins.contains(&pin.id.0) == of_source)
            .flat_map(|(_, pads)| pads)
            .filter_map(|p| self.drop.pads.iter().find(|(q, _)| q == p)?.1)
            .collect();
        #[allow(clippy::cast_precision_loss)]
        let count = of.len() as f64;
        (count > 0.0).then(|| of.iter().sum::<f64>() / count)
    }
}

fn solve<'a>(
    pushes: &Pushes<'_, 'a>,
    copper: &BoardCopper,
    on_board: OnBoard<'a>,
    source: Source<'a>,
) -> Option<Solved<'a>> {
    let mut entering: Vec<(usize, f64)> = Vec::new();
    let mut feeding: Vec<usize> = Vec::new();
    for (pin, pads) in &on_board.pads {
        #[allow(clippy::cast_precision_loss)]
        let share = pushes.at(pin) / pads.len() as f64;
        if source.pins.contains(&pin.id.0) {
            feeding.extend(pads);
        } else {
            entering.extend(pads.iter().map(|&p| (p, share)));
        }
    }
    let total: f64 = entering.iter().map(|(_, a)| a).sum();
    #[allow(clippy::cast_precision_loss)]
    let share = -total / feeding.len().max(1) as f64;
    entering.extend(feeding.iter().map(|&p| (p, share)));
    let pads_of: HashMap<u32, &Vec<usize>> = on_board
        .pads
        .iter()
        .filter(|(pin, _)| !source.pins.contains(&pin.id.0))
        .map(|(pin, pads)| (pin.id.0, pads))
        .collect();
    let pins: Vec<u32> = pads_of.keys().copied().collect();
    let ripple: Vec<Vec<(usize, f64)>> = pushes
        .ripple(&pins)
        .into_iter()
        .map(|pattern| {
            pattern
                .into_iter()
                .flat_map(|(pin, amps)| {
                    let pads = pads_of[&pin];
                    #[allow(clippy::cast_precision_loss)]
                    let share = amps / pads.len() as f64;
                    pads.iter().map(move |&p| (p, share))
                })
                .collect()
        })
        .collect();
    let drop = copper
        .net(on_board.net)
        .as_ref()
        .as_ref()?
        .solve_with_ripple(&entering, &ripple, *feeding.first()?)?;
    Some(Solved {
        on_board,
        source,
        drop: Arc::new(drop),
    })
}

/// Where current comes from on a net, or why that can't be told.
fn source_of<'a>(
    board: &Board<'a>,
    pushes: &Pushes<'_, 'a>,
    regulators: &[Regulator<'a>],
    net: NetId,
) -> Result<Source<'a>, String> {
    let all_of = |part: &'a str| Source {
        part,
        pins: board
            .fitted_pins_on(net)
            .filter(|p| pushes.part(p) == part)
            .map(|p| p.id.0)
            .collect(),
    };
    let strongest = board
        .fitted_pins_on(net)
        .filter(|p| pushes.at(p) > LEAST_A)
        .max_by(|a, b| pushes.at(a).total_cmp(&pushes.at(b)));
    let rippling = || {
        board
            .fitted_pins_on(net)
            .filter(|p| pushes.ripple_rms(p.id.0) > LEAST_A)
            .max_by(|a, b| {
                pushes
                    .ripple_rms(a.id.0)
                    .total_cmp(&pushes.ripple_rms(b.id.0))
            })
    };
    if let Some(pin) = strongest.filter(|_| pushes.total(net) > -LEAST_A) {
        return Ok(all_of(pushes.part(pin)));
    }
    if let Some(r) = regulators.iter().find(|r| r.output == net) {
        return Ok(all_of(r.coil.map_or(r.part, |(coil, _)| coil)));
    }
    let outputs: Vec<&PlacedPin> = board
        .fitted_pins_on(net)
        .filter(|p| p.kind == PinKind::PowerOut)
        .collect();
    let mut entries: Vec<&str> = outputs.iter().map(|p| pushes.part(p)).collect();
    entries.dedup();
    if let [part] = entries[..] {
        return Ok(Source {
            part,
            pins: outputs.iter().map(|p| p.id.0).collect(),
        });
    }
    if entries.is_empty() {
        entries = board
            .fitted_pins_on(net)
            .filter(|p| is_entry(&board.doc.components[p.component.0 as usize]))
            .map(|p| pushes.part(p))
            .collect();
    }
    entries.sort_unstable();
    entries.dedup();
    let name = board.net_name(net);
    match entries[..] {
        // Nothing but ripple, as between a capacitor and what it couples to.
        [] | [_, _, ..] if pushes.total(net).abs() < LEAST_A && rippling().is_some() => {
            Ok(all_of(rippling().map_or("", |p| pushes.part(p))))
        }
        [one] => Ok(all_of(one)),
        [] => Err(format!("{name}: can't tell where it comes onto the board")),
        _ => Err(format!(
            "{name}: can't tell which of {} feeds it",
            list(&entries)
        )),
    }
}

fn is_supply(board: &Board, regulators: &[Regulator], net: NetId) -> bool {
    board.rail(net).is_some()
        || regulators.iter().any(|r| r.output == net || r.input == net)
        || stated_volts(board.net_name(net)).is_some()
}

pub(super) fn check(board: &mut Board) -> (Vec<PinDrop>, BoardFlows) {
    let input = board.input;
    let Some(copper) = input.copper else {
        return Default::default();
    };
    if !input.plot.is_some_and(|p| !p.is_complex) {
        return Default::default();
    }
    let doc = board.doc;
    let mut pads: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    for (i, pad) in copper.layout.pads.iter().enumerate() {
        pads.entry((&pad.reference, &pad.number))
            .or_default()
            .push(i);
    }
    let regulators = regulators(board);
    let mut skipped = Vec::new();
    let unknown: Vec<String> = chip_supplies(board)
        .into_iter()
        .filter(|s| s.amps.is_none())
        .map(|s| s.part)
        .fold(Vec::new(), |mut all, part| {
            if !all.contains(&part) {
                all.push(part);
            }
            all
        });

    let mut pushes = currents(board, &regulators);
    let mut supplies: Vec<(NetId, Solved)> = Vec::new();
    let mut grounds: BTreeMap<u32, Solved> = BTreeMap::new();
    let nets: Vec<NetId> = doc
        .nets
        .iter()
        .filter(|n| !n.is_ground)
        .map(|n| n.id)
        .filter(|&n| {
            board
                .fitted_pins_on(n)
                .any(|p| pushes.at(p).abs() > LEAST_A || pushes.ripple_rms(p.id.0) > LEAST_A)
        })
        .collect();
    for net in nets {
        let Some(on_board) = find_on_board(board, &pads, copper, net) else {
            continue;
        };
        let name = board.net_name(net);
        let is_supply = is_supply(board, &regulators, net);
        if copper.layout.unfilled.contains(&on_board.net) {
            skipped.push(format!(
                "{name}: its zones have no fill saved. Press B in KiCad's board editor and save"
            ));
            continue;
        }
        let source = match source_of(board, &pushes, &regulators, net) {
            Ok(s) => s,
            Err(why) => {
                if is_supply {
                    skipped.push(why);
                }
                continue;
            }
        };
        // What the simulation takes from the name of the net comes in here, and goes back here.
        let short = -pushes.total(net);
        if short > LEAST_A {
            pushes.share(&source.pins, short);
            if let Some(ground) = pushes.ground_of(source.part) {
                pushes.add(source.part, ground, -short);
            }
        }
        if is_supply && !on_board.missing.is_empty() {
            skipped.push(format!(
                "{}: not on {name} on the board",
                list(&on_board.missing)
            ));
        }
        if let Some(solved) = solve(&pushes, copper, on_board, source) {
            supplies.push((net, solved));
        }
    }
    for net in doc.nets.iter().filter(|n| n.is_ground).map(|n| n.id) {
        let sink = board
            .fitted_pins_on(net)
            .min_by(|a, b| pushes.at(a).total_cmp(&pushes.at(b)))
            .filter(|p| pushes.at(p) < -LEAST_A);
        let (Some(sink), Some(on_board)) = (sink, find_on_board(board, &pads, copper, net)) else {
            continue;
        };
        if copper.layout.unfilled.contains(&on_board.net) {
            skipped.push(format!(
                "{}: its zones have no fill saved. Press B in KiCad's board editor and save",
                board.net_name(net)
            ));
            continue;
        }
        let part = pushes.part(sink);
        let sink = Source {
            part,
            pins: board
                .fitted_pins_on(net)
                .filter(|p| pushes.part(p) == part)
                .map(|p| p.id.0)
                .collect(),
        };
        if let Some(solved) = solve(&pushes, copper, on_board, sink) {
            grounds.insert(net.0, solved);
        }
    }

    let mut drops = Vec::new();
    let mut drafts: Vec<(f64, Draft, Option<Point>)> = Vec::new();
    let mut checked = 0;
    for (net, solved) in &supplies {
        let name = board.net_name(*net);
        let level = board.raw_level(*net).map_or(0.0, |l| l.settled);
        let is_supply = is_supply(board, &regulators, *net);
        let mut seen: Vec<&str> = Vec::new();
        for (pin, _) in &solved.on_board.pads {
            let part = pushes.part(pin);
            if solved.source.pins.contains(&pin.id.0) || seen.contains(&part) {
                continue;
            }
            seen.push(part);
            let taken: f64 = -board
                .fitted_pins_on(*net)
                .filter(|p| pushes.part(p) == part && !solved.source.pins.contains(&p.id.0))
                .map(|p| pushes.at(p))
                .sum::<f64>();
            if !is_supply || taken < LEAST_A || level < 0.5 {
                continue;
            }
            let Some(at) = solved.at(board, part, false) else {
                skipped.push(format!("{part}: not joined to {name} on the board yet"));
                continue;
            };
            checked += 1;
            let rise = pushes
                .ground_of(part)
                .filter(|g| pushes.ground_of(solved.source.part) == Some(*g))
                .and_then(|g| {
                    let ground = grounds.get(&g.0)?;
                    let at = |part| {
                        ground
                            .at(board, part, false)
                            .or_else(|| ground.at(board, part, true))
                    };
                    Some(at(part)? - at(solved.source.part)?)
                })
                .unwrap_or(0.0)
                .max(0.0);
            let lost = (-at).max(0.0) + rise;
            let share = lost / level;
            if share < 0.03 {
                continue;
            }
            let mut why = format!(
                "{} lost between {} and {part}: {} in {name} and {} in ground.",
                volts(lost),
                solved.source.part,
                volts((-at).max(0.0)),
                volts(rise)
            );
            if let Some(narrow) = narrowest(copper, solved) {
                why.push(' ');
                why.push_str(&narrow);
            }
            drafts.push((
                share,
                Draft {
                    rule: "copper-drop",
                    severity: if share > 0.1 { PROBLEM } else { RISK },
                    basis: Basis::Calculated,
                    reference: part,
                    headline: format!("Gets {} of {name}, at {}", volts(level - lost), amps(taken)),
                    why,
                    fix: "Use wider tracks, a zone, or more vias on the way.".to_string(),
                },
                None,
            ));
        }
    }
    for solved in supplies.iter().map(|(_, s)| s).chain(grounds.values()) {
        for (pin, on) in &solved.on_board.pads {
            let at = on
                .iter()
                .find_map(|p| solved.drop.pads.iter().find(|(q, _)| q == p)?.1);
            if let Some(at) = at {
                drops.push(PinDrop {
                    pin: pin.id.0,
                    volts: at,
                    amps: pushes.at(pin),
                });
            }
        }
    }
    let heat = pushes
        .heat
        .iter()
        .filter(|(_, w)| **w > 1e-3)
        .map(|(part, watts)| PartHeat {
            part: (*part).to_string(),
            watts: *watts,
        })
        .collect();
    let nets = supplies
        .iter()
        .map(|(n, s)| (*n, s))
        .chain(grounds.iter().map(|(n, s)| (NetId(*n), s)))
        .map(|(net, s)| NetFlow {
            net: s.on_board.net,
            name: board.net_name(net).to_string(),
            source: s.source.part.to_string(),
            drop: Arc::clone(&s.drop),
        })
        .collect();
    let flows = BoardFlows {
        nets,
        heat,
        unknown: unknown.iter().map(ToString::to_string).collect(),
    };
    // Few boards have a track that could get hot. Only those are worth solving.
    let all = || supplies.iter().map(|(_, s)| s).chain(grounds.values());
    if all().any(|s| could_get_warm(copper, &s.drop)) {
        if let Some(warmth) = flows.warmth(copper, AIR_C) {
            drafts.extend(all().filter_map(|s| warmest(board, copper, s, &warmth)));
        }
    }
    drafts.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, draft, place) in drafts {
        match place {
            Some(at) => board.report_at(draft, at),
            None => board.report(draft),
        }
    }
    if !unknown.is_empty() {
        skipped.push(format!(
            "{}: the current drawn is not known. Select a chip to set it",
            list(&unknown)
        ));
    }
    board.cover("Voltage lost in the board's copper", checked, skipped);
    (drops, flows)
}

/// The kind of track that most of the loss is in, if one stands out.
fn narrowest(copper: &BoardCopper, solved: &Solved) -> Option<String> {
    let mut by_kind: HashMap<(usize, u64), (f64, f64)> = HashMap::new();
    let mut total = 0.0;
    for flow in &solved.drop.tracks {
        let amps = flow.amps.abs();
        let t = &copper.layout.tracks[flow.index];
        let length = distance(t.from, t.to);
        let heat = amps * amps * length / t.width;
        total += heat;
        let kind = by_kind.entry((t.layer, t.width.to_bits())).or_default();
        kind.0 += heat;
        // Side branches that carry next to nothing would only make it look longer.
        if amps > LEAST_A {
            kind.1 += length;
        }
    }
    let ((layer, width), (heat, length)) = by_kind
        .into_iter()
        .max_by(|a, b| a.1 .0.total_cmp(&b.1 .0))?;
    (heat > 0.5 * total && length > 1.0).then(|| {
        format!(
            "Most of the loss in tracks is in {length:.0} mm of {} mm track on {}.",
            f64::from_bits(width),
            copper.layout.layers[layer].name
        )
    })
}

/// Warmer than this above the air is worth a word.
const WARM_C: f64 = 20.0;

/// Something in a net would get warm if it was alone on the board, which is the worst case.
fn could_get_warm(copper: &BoardCopper, drop: &NetDrop) -> bool {
    let layout = &copper.layout;
    drop.tracks.iter().any(|f| {
        let t = &layout.tracks[f.index];
        warming_c(f.rms, t.width, layout.layers[t.layer].thickness_mm) > WARM_C
    }) || drop
        .vias
        .iter()
        .any(|f| via_warming_c(f.rms, layout.vias[f.index].drill) > WARM_C)
}

/// The track or via of a net that gets warmest, if it is worth a word and it is the current in it
/// that warms it, not a part beside it.
fn warmest<'a>(
    board: &Board<'a>,
    copper: &BoardCopper,
    solved: &Solved<'a>,
    warmth: &Warmth,
) -> Option<(f64, Draft<'a>, Option<Point>)> {
    let layout = &copper.layout;
    let long_enough = |width: f64, amps: f64| {
        // A short neck is cooled by the copper at its ends.
        let length: f64 = solved
            .drop
            .tracks
            .iter()
            .map(|f| (&layout.tracks[f.index], f.rms))
            .filter(|(t, a)| t.width <= width && *a > 0.9 * amps)
            .map(|(t, _)| distance(t.from, t.to))
            .sum();
        length > 3.0
    };
    let tracks = solved.drop.tracks.iter().filter_map(|f| {
        let (t, a) = (&layout.tracks[f.index], f.rms);
        let alone = warming_c(a, t.width, layout.layers[t.layer].thickness_mm);
        let warm = warmth.track(f.index)?.min(alone * 1.5);
        (alone > WARM_C && warm > WARM_C && long_enough(t.width, a)).then(|| {
            let what = format!("{} mm track on {}", t.width, layout.layers[t.layer].name);
            (
                warm,
                a,
                what,
                [(t.from[0] + t.to[0]) / 2.0, (t.from[1] + t.to[1]) / 2.0],
            )
        })
    });
    let vias = solved.drop.vias.iter().filter_map(|f| {
        let (v, a) = (&layout.vias[f.index], f.rms);
        let known = warmth.vias.iter().find(|w| w.0 == f.index)?.1;
        let warm = known.min(via_warming_c(a, v.drill) * 1.5);
        (via_warming_c(a, v.drill) > WARM_C && warm > WARM_C)
            .then(|| (warm, a, format!("via with a {} mm hole", v.drill), v.at))
    });
    let (warm, current, what, at) = tracks.chain(vias).max_by(|a, b| a.0.total_cmp(&b.0))?;
    let pin = solved.on_board.pads.first()?.0;
    let name = board.net_name(pin.net?);
    Some((
        warm / 100.0,
        Draft {
            rule: "track-heat",
            severity: if warm > 50.0 { PROBLEM } else { RISK },
            basis: Basis::Calculated,
            reference: solved.source.part,
            headline: format!("Copper of {name} warms by about {:.0} °C", warm.min(999.0)),
            why: format!(
                "{} (RMS) goes through a {what}, at x {:.1}, y {:.1} mm on the board.",
                amps(current),
                at[0],
                at[1]
            ),
            fix: "Make it wider, or share the current between more tracks or vias.".to_string(),
        },
        Some(at),
    ))
}
