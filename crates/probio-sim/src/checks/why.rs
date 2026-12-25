//! Why a net is at the voltage it is: walk back through the solved circuit, one part at a time,
//! until something holds a voltage by itself.
//!
//! Every sentence states figures of the simulation. Where those don't add up to an explanation,
//! the answer says so and stops.

use std::collections::HashSet;

use probio_core::value::format_engineering;
use probio_core::{NetId, Unit};
use probio_kicad::{ComponentClass, PinKind, SchematicComponent};
use serde::{Deserialize, Serialize};

use super::copper::{average, regulators};
use super::power::target;
use super::{amps, list, Board, CheckInput};
use crate::deck::{resolve_ordered_pin_ids, RailSource};
use crate::instruments::extract_real_component_vi;
use crate::regulators::{is_ground, ohms, pin_name, pins_of, RegulatorShape};

/// Longer chains explain nothing any more.
const MOST_STEPS: usize = 12;
/// Leakage, and what the solver adds to every net to find an answer.
const LEAST_A: f64 = 2e-8;

/// Four digits, and nothing for what only the solver's rounding leaves.
fn volts(v: f64) -> String {
    if v.abs() < 1e-6 {
        return "0 V".to_string();
    }
    let digits = 10_f64.powf(3.0 - v.abs().log10().floor());
    super::volts((v * digits).round() / digits)
}

/// One net on the way back, and what sets it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WhyStep {
    pub net: String,
    pub volts: f64,
    pub text: String,
    /// References of the parts it is about.
    pub parts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Why {
    pub steps: Vec<WhyStep>,
    /// The last step is where the voltage comes from. If not, it says why the trail ends.
    pub complete: bool,
    /// The lowest and highest voltage, if the net moves. The steps are then about its average.
    pub moves: Option<(f64, f64)>,
}

/// Where the trail goes after a step.
enum Next {
    Net(NetId),
    /// This is where the voltage comes from.
    End,
    /// Nothing more can be said.
    Lost,
}

struct Told {
    text: String,
    parts: Vec<String>,
    next: Next,
}

fn told(text: String, parts: &[&SchematicComponent], next: Next) -> Told {
    Told {
        text,
        parts: parts.iter().map(|c| c.reference.clone()).collect(),
        next,
    }
}

/// A part that carries current between the net and another one.
struct Path<'a> {
    comp: &'a SchematicComponent,
    class: ComponentClass,
    far: NetId,
    far_volts: f64,
    /// Into the net.
    amps: f64,
    /// Current goes the way it does in normal use: anode to cathode.
    forward: bool,
}

struct Trail<'b, 'a> {
    board: &'b Board<'a>,
}

/// Explain the voltage of a net in the last run.
///
/// # Errors
/// Says what is missing if there is nothing to explain.
pub fn explain_net(input: &CheckInput, net: &str) -> Result<Why, String> {
    let board = Board::new(input);
    let start = input
        .doc
        .nets
        .iter()
        .find(|n| n.name.eq_ignore_ascii_case(net))
        .ok_or_else(|| format!("There is no net called {net}"))?;
    match input.plot {
        None => return Err("Run the simulation first".to_string()),
        Some(p) if p.is_complex => {
            return Err(
                "An AC run has no steady voltages. Run Transient or DC to ask why".to_string(),
            )
        }
        Some(_) => {}
    }
    let trail = Trail { board: &board };
    let (low, high) = trail
        .range(start.id)
        .ok_or_else(|| format!("{} was not simulated", start.name))?;
    let mut why = Why {
        steps: Vec::new(),
        complete: false,
        moves: trail.moving(start.id).then_some((low, high)),
    };
    let mut seen = HashSet::new();
    let mut at = start.id;
    while why.steps.len() < MOST_STEPS {
        seen.insert(at);
        let step = trail.step(at, &seen);
        why.steps.push(WhyStep {
            net: board.net_name(at).to_string(),
            volts: trail.volts(at),
            text: step.text,
            parts: step.parts,
        });
        match step.next {
            Next::Net(n) => at = n,
            Next::End => {
                why.complete = true;
                break;
            }
            Next::Lost => break,
        }
    }
    Ok(why)
}

impl<'a> Trail<'_, 'a> {
    /// The second half of a run: starting up is over, and a repeating signal has a whole period.
    fn window<'v>(&self, ys: &'v [f64]) -> (&'a [f64], &'v [f64]) {
        let Some(plot) = self.board.input.plot else {
            return (&[], &[]);
        };
        let x = plot.x.as_slice();
        let n = x.len().min(ys.len());
        if n < 2 {
            return (&x[..n], &ys[..n]);
        }
        let middle = x[0] + 0.5 * (x[n - 1] - x[0]);
        let from = x[..n].partition_point(|t| *t < middle).min(n - 2);
        (&x[from..n], &ys[from..n])
    }

    fn mean(&self, ys: &[f64]) -> f64 {
        let (x, ys) = self.window(ys);
        average(x, ys)
    }

    fn range(&self, net: NetId) -> Option<(f64, f64)> {
        if is_ground(self.board.doc, net) {
            return Some((0.0, 0.0));
        }
        let ys = self.board.waveform(net)?;
        let (_, ys) = self.window(&ys);
        let (low, high) = ys
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
                (lo.min(v), hi.max(v))
            });
        (low <= high).then_some((low, high))
    }

    fn volts(&self, net: NetId) -> f64 {
        if is_ground(self.board.doc, net) {
            return 0.0;
        }
        self.board.waveform(net).map_or(0.0, |ys| self.mean(&ys))
    }

    fn moving(&self, net: NetId) -> bool {
        self.range(net)
            .is_some_and(|(lo, hi)| hi - lo > 0.05 * hi.abs().max(lo.abs()).max(0.1))
    }

    fn name(&self, net: NetId) -> String {
        match self.board.doc.nets.get(net.0 as usize) {
            Some(n) if n.is_ground => "ground".to_string(),
            Some(n) if n.is_unnamed() => "an unnamed net".to_string(),
            Some(n) => n.name.clone(),
            None => String::new(),
        }
    }

    /// The net with its voltage: `+5V (4.98 V)`.
    fn place(&self, net: NetId) -> String {
        if is_ground(self.board.doc, net) {
            "ground".to_string()
        } else {
            format!("{} ({})", self.name(net), volts(self.volts(net)))
        }
    }

    /// Fitted parts on a net, each once.
    fn parts_on(&self, net: NetId) -> Vec<(&'a SchematicComponent, ComponentClass)> {
        let mut out: Vec<(&SchematicComponent, ComponentClass)> = Vec::new();
        for pin in self.board.fitted_pins_on(net) {
            let k = pin.component.0 as usize;
            let comp = &self.board.doc.components[k];
            if !out.iter().any(|(c, _)| c.id == comp.id) {
                out.push((comp, self.board.class[k]));
            }
        }
        out
    }

    fn paths(&self, net: NetId) -> Vec<Path<'a>> {
        let board = self.board;
        let Some(plot) = board.input.plot else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (comp, class) in self.parts_on(net) {
            let ends = match class {
                ComponentClass::Resistor
                | ComponentClass::Inductor
                | ComponentClass::Diode
                | ComponentClass::Zener
                | ComponentClass::Led
                | ComponentClass::Switch => [0, 1],
                ComponentClass::Mosfet | ComponentClass::Bjt | ComponentClass::Jfet => [0, 2],
                _ => continue,
            };
            let ordered = resolve_ordered_pin_ids(board.doc, comp);
            let net_at = |k: usize| board.doc.pins.get(ordered.get(ends[k])?.0 as usize)?.net;
            let (Some(from), Some(to)) = (net_at(0), net_at(1)) else {
                continue;
            };
            let (far, sign) = if from == net && to != net {
                (to, -1.0)
            } else if to == net && from != net {
                (from, 1.0)
            } else {
                continue;
            };
            let (_, through) =
                extract_real_component_vi(board.doc, comp, plot, board.input.ammeter_branches);
            let through = self.mean(&through);
            out.push(Path {
                comp,
                class,
                far,
                far_volts: self.volts(far),
                amps: sign * through,
                forward: through > 0.0,
            });
        }
        out
    }

    fn step(&self, net: NetId, seen: &HashSet<NetId>) -> Told {
        if is_ground(self.board.doc, net) {
            return told(
                "Ground: every voltage is measured from here.".to_string(),
                &[],
                Next::End,
            );
        }
        self.held(net)
            .or_else(|| self.not_simulated(net, seen))
            .or_else(|| self.regulated(net))
            .or_else(|| self.amplified(net, seen))
            .or_else(|| self.carried(net, seen))
            .unwrap_or_else(|| self.driven(net))
    }

    /// A source, or a voltage that was given.
    fn held(&self, net: NetId) -> Option<Told> {
        let v = self.volts(net);
        for (comp, class) in self.parts_on(net) {
            if class != ComponentClass::Source || !comp.reference.starts_with(['V', 'v', 'B']) {
                continue;
            }
            let far = pins_of(self.board.doc, comp)
                .filter_map(|p| p.net)
                .find(|n| *n != net)?;
            if !is_ground(self.board.doc, far) {
                return Some(told(
                    format!(
                        "{} keeps it {} from {}.",
                        comp.reference,
                        volts(v - self.volts(far)),
                        self.place(far)
                    ),
                    &[comp],
                    Next::Net(far),
                ));
            }
            let text = match self.range(net).filter(|_| self.moving(net)) {
                Some((lo, hi)) => format!(
                    "{} drives it between {} and {}.",
                    comp.reference,
                    volts(lo),
                    volts(hi)
                ),
                None => format!(
                    "{} is a source and holds it at {}.",
                    comp.reference,
                    volts(v)
                ),
            };
            return Some(told(text, &[comp], Next::End));
        }
        let rail = self.board.rail(net)?;
        let text = match rail.from {
            RailSource::Added => format!("The supply you added holds it at {}.", volts(v)),
            RailSource::Name => format!(
                "Nothing on the schematic makes this supply, so it is taken to be what its name says: {}.",
                volts(rail.volts.unwrap_or(v))
            ),
            RailSource::Part => format!(
                "{} brings it onto the board. It is taken to be plugged in, at {}.",
                rail.part.as_deref().unwrap_or("A connector"),
                volts(rail.volts.unwrap_or(v))
            ),
            RailSource::Schematic | RailSource::Unknown => return None,
        };
        Some(told(text, &[], Next::End))
    }

    /// What the simulation says, with a warning that a part of the real circuit is not in it.
    fn not_simulated(&self, net: NetId, seen: &HashSet<NetId>) -> Option<Told> {
        if !self.board.doubtful.contains(&net) {
            return None;
        }
        let missing: Vec<&SchematicComponent> = self
            .parts_on(net)
            .into_iter()
            .map(|(c, _)| c)
            .filter(|c| {
                self.board
                    .input
                    .model_notes
                    .iter()
                    .any(|n| n.left_out && n.component == c.id)
            })
            .collect();
        let warning = if missing.is_empty() {
            "A part that could set this voltage is not simulated, so the real one may differ."
                .to_string()
        } else {
            let names: Vec<&str> = missing.iter().map(|c| c.reference.as_str()).collect();
            format!(
                "{} could set this voltage and {} not simulated, so the real one may differ.",
                list(&names),
                if names.len() == 1 { "is" } else { "are" }
            )
        };
        let mut told = told(warning, &missing, Next::Lost);
        if let Some(simulated) = self
            .regulated(net)
            .or_else(|| self.amplified(net, seen))
            .or_else(|| self.carried(net, seen))
        {
            told.text = format!("{} {}", simulated.text, told.text);
            told.parts.splice(0..0, simulated.parts);
        }
        Some(told)
    }

    fn regulated(&self, net: NetId) -> Option<Told> {
        let board = self.board;
        let r = regulators(board).into_iter().find(|r| r.output == net)?;
        let comp = board
            .doc
            .components
            .iter()
            .find(|c| c.part == r.part && c.pins.len() > 1)?;
        let v = self.volts(net);
        let input = self.place(r.input);
        let Some(aim) = target(board, comp) else {
            return Some(told(
                format!("{} makes it from {input}.", comp.reference),
                &[comp],
                Next::Net(r.input),
            ));
        };
        let part = |name: &str| board.doc.components.iter().find(|c| c.reference == name);
        let mut parts = vec![comp];
        let setting = if let Some(d) = aim.design.as_ref().filter(|d| !d.is_fixed()) {
            parts.extend(part(&d.upper.0));
            parts.extend(part(&d.lower.0));
            let ohm = |r: f64| format_engineering(r, Unit::Ohm);
            format!(
                "Its reference of {} times 1 + {} / {} ({} over {}) is {}.",
                volts(d.reference_volts),
                ohm(d.upper.1),
                ohm(d.lower.1),
                d.upper.0,
                d.lower.0,
                volts(aim.volts)
            )
        } else {
            format!("Its part number says {}.", volts(aim.volts))
        };
        let short = aim.volts - v > 0.03 * aim.volts;
        let steps_up = aim
            .design
            .as_ref()
            .is_some_and(|d| d.shape == RegulatorShape::StepUp);
        let result = if short && !steps_up && self.volts(r.input) < aim.volts + aim.dropout {
            format!(" It only gets {input}, which is too little for that.")
        } else if short {
            format!(" It falls short of that at {}.", volts(v))
        } else {
            String::new()
        };
        Some(told(
            format!(
                "{} makes it from {input}. {setting}{result}",
                comp.reference
            ),
            &parts,
            Next::Net(r.input),
        ))
    }

    fn amplified(&self, net: NetId, seen: &HashSet<NetId>) -> Option<Told> {
        let doc = self.board.doc;
        for (comp, class) in self.parts_on(net) {
            if !matches!(class, ComponentClass::OpAmp | ComponentClass::Comparator) {
                continue;
            }
            let ordered = resolve_ordered_pin_ids(doc, comp);
            let net_at = |k: usize| doc.pins.get(ordered.get(k)?.0 as usize)?.net;
            // In plus, in minus, two supplies, out.
            let (Some(plus), Some(minus), Some(out)) = (net_at(0), net_at(1), net_at(4)) else {
                continue;
            };
            if out != net {
                continue;
            }
            let name = &comp.reference;
            if self.moving(net) || self.moving(plus) || self.moving(minus) {
                return Some(told(
                    format!("{name} drives it, and it moves with the inputs of {name}."),
                    &[comp],
                    Next::Lost,
                ));
            }
            let apart = self.volts(plus) - self.volts(minus);
            if class == ComponentClass::OpAmp && apart.abs() < 0.02 {
                let follow = if is_ground(doc, plus) { minus } else { plus };
                let next = if is_ground(doc, plus) {
                    // An inverting amplifier: the signal comes in through a resistor.
                    self.paths(minus)
                        .into_iter()
                        .find(|p| p.far != net && !is_ground(doc, p.far) && !seen.contains(&p.far))
                        .map_or(Next::End, |p| Next::Net(p.far))
                } else if seen.contains(&follow) {
                    Next::End
                } else {
                    Next::Net(follow)
                };
                return Some(told(
                    format!(
                        "{name} drives it to whatever keeps its two inputs equal, now at {}.",
                        volts(self.volts(plus))
                    ),
                    &[comp],
                    next,
                ));
            }
            return Some(told(
                format!(
                    "{name} drives it as {} as it can go, because its + input is {} {} its − input.",
                    if apart > 0.0 { "high" } else { "low" },
                    volts(apart.abs()),
                    if apart > 0.0 { "above" } else { "below" },
                ),
                &[comp],
                Next::End,
            ));
        }
        None
    }

    /// Follow the current.
    fn carried(&self, net: NetId, seen: &HashSet<NetId>) -> Option<Told> {
        let doc = self.board.doc;
        let v = self.volts(net);
        let paths = self.paths(net);
        let strongest = |into: bool| {
            paths
                .iter()
                .filter(|p| p.amps.abs() > LEAST_A && (p.amps > 0.0) == into)
                .max_by(|a, b| a.amps.abs().total_cmp(&b.amps.abs()))
        };
        let (feed, sink) = (strongest(true), strongest(false));
        if feed.is_none() && sink.is_none() {
            return self.at_rest(net, &paths, seen);
        }
        if let (Some(a), Some(b)) = (feed, sink) {
            if let Some(t) = self.divided(v, &paths, a, b) {
                return Some(t);
            }
        }
        if self.moving(net) {
            if let Some(p) = paths
                .iter()
                .find(|p| !matches!(p.class, ComponentClass::Resistor | ComponentClass::Inductor))
            {
                return Some(told(
                    format!(
                        "{} switches or conducts only part of the time here, so no steady voltage explains the average.",
                        p.comp.reference
                    ),
                    &[p.comp],
                    Next::Lost,
                ));
            }
        }
        // A transistor or a diode that pins the net says more than the resistor feeding it.
        for p in [sink, feed].into_iter().flatten() {
            if let Some(t) = self.pinned(net, v, p, feed, seen) {
                return Some(t);
            }
        }
        // Follow the way that leads to a supply.
        let p = [feed, sink]
            .into_iter()
            .flatten()
            .filter(|p| !seen.contains(&p.far))
            .min_by_key(|p| is_ground(doc, p.far))?;
        let lost = p.far_volts - v;
        let how = match p.class {
            ComponentClass::Inductor if lost.abs() < 1e-3 => {
                format!(
                    "{} joins it to {}. A coil has no steady voltage across it.",
                    p.comp.reference,
                    self.place(p.far)
                )
            }
            ComponentClass::Diode | ComponentClass::Zener | ComponentClass::Led => format!(
                "{} joins it to {} and takes {} to conduct {}.",
                p.comp.reference,
                self.place(p.far),
                volts(lost.abs()),
                amps(p.amps.abs())
            ),
            _ => format!(
                "{} joins it to {}. With {} through it, {} is lost on the way.",
                p.comp.reference,
                self.place(p.far),
                amps(p.amps.abs()),
                volts(lost.abs())
            ),
        };
        Some(told(how, &[p.comp], Next::Net(p.far)))
    }

    /// Nothing flows, so the net has the voltage of whatever it is joined to.
    fn at_rest(&self, net: NetId, paths: &[Path<'a>], seen: &HashSet<NetId>) -> Option<Told> {
        if self.moving(net) {
            return None;
        }
        let v = self.volts(net);
        let p = paths
            .iter()
            .filter(|p| {
                matches!(
                    p.class,
                    ComponentClass::Resistor
                        | ComponentClass::Inductor
                        | ComponentClass::Switch
                        | ComponentClass::Mosfet
                )
            })
            .filter(|p| {
                (p.far_volts - v).abs() < 2e-3_f64.max(1e-3 * v.abs()) && !seen.contains(&p.far)
            })
            .min_by_key(|p| self.steps_to_source(p.far, net))?;
        let off: Vec<&str> = paths
            .iter()
            .filter(|q| {
                matches!(
                    q.class,
                    ComponentClass::Mosfet | ComponentClass::Bjt | ComponentClass::Jfet
                ) && (q.far_volts - v).abs() > 0.2
            })
            .map(|q| q.comp.reference.as_str())
            .collect();
        let off = match off.len() {
            0 => String::new(),
            1 => format!(" {} is off.", off[0]),
            _ => format!(" {} are off.", list(&off)),
        };
        Some(told(
            format!(
                "No current flows here, so {} brings it to the same voltage as {}.{off}",
                p.comp.reference,
                self.place(p.far)
            ),
            &[p.comp],
            Next::Net(p.far),
        ))
    }

    /// How many parts away the nearest net is that something holds, going away from `from`.
    fn steps_to_source(&self, start: NetId, from: NetId) -> usize {
        const FAR: usize = 6;
        let doc = self.board.doc;
        let mut seen = HashSet::from([from, start]);
        let mut here = vec![start];
        for steps in 0..FAR {
            let held = |n: &NetId| {
                is_ground(doc, *n)
                    || self.held(*n).is_some()
                    || self.regulated(*n).is_some()
                    || self.amplified(*n, &HashSet::new()).is_some()
            };
            if here.iter().any(held) {
                return steps;
            }
            here = here
                .iter()
                .flat_map(|n| self.paths(*n))
                .map(|p| p.far)
                .filter(|n| seen.insert(*n))
                .collect();
        }
        FAR
    }

    /// Two resistors that share one current, if their values really give this voltage.
    fn divided(&self, v: f64, paths: &[Path<'a>], a: &Path<'a>, b: &Path<'a>) -> Option<Told> {
        if a.class != ComponentClass::Resistor || b.class != ComponentClass::Resistor {
            return None;
        }
        let other: f64 = paths
            .iter()
            .filter(|p| p.comp.id != a.comp.id && p.comp.id != b.comp.id)
            .map(|p| p.amps.abs())
            .sum();
        if (a.amps + b.amps).abs() + other > 0.02 * a.amps.abs() {
            return None;
        }
        let edits = self.board.input.edits;
        let (ra, rb) = (ohms(a.comp, edits)?, ohms(b.comp, edits)?);
        let expected = (a.far_volts * rb + b.far_volts * ra) / (ra + rb);
        if (expected - v).abs() > 0.02 * (a.far_volts - b.far_volts).abs() {
            return None;
        }
        let ohm = |r: f64| format_engineering(r, Unit::Ohm);
        let doc = self.board.doc;
        let (top, bottom, high, low) = if is_ground(doc, a.far) {
            (b, a, rb, ra)
        } else {
            (a, b, ra, rb)
        };
        let text = if is_ground(doc, bottom.far) {
            format!(
                "{} and {} divide {}: {} / ({} + {}) of it is left.",
                top.comp.reference,
                bottom.comp.reference,
                self.place(top.far),
                ohm(low),
                ohm(high),
                ohm(low)
            )
        } else {
            format!(
                "{} ({}) and {} ({}) divide the difference between {} and {}.",
                top.comp.reference,
                ohm(high),
                bottom.comp.reference,
                ohm(low),
                self.place(top.far),
                self.place(bottom.far)
            )
        };
        Some(told(text, &[top.comp, bottom.comp], Next::Net(top.far)))
    }

    /// A transistor that is on, or a diode that conducts, next to a much weaker feed.
    fn pinned(
        &self,
        net: NetId,
        v: f64,
        p: &Path<'a>,
        feed: Option<&Path<'a>>,
        seen: &HashSet<NetId>,
    ) -> Option<Told> {
        let drop = (p.far_volts - v).abs();
        let name = &p.comp.reference;
        match p.class {
            ComponentClass::Zener | ComponentClass::Diode if !p.forward && p.amps < 0.0 => {
                let feed = feed.filter(|f| !seen.contains(&f.far));
                Some(told(
                    format!(
                        "{name} conducts backwards at {} and holds it there{}.",
                        volts(drop),
                        feed.map_or(String::new(), |f| format!(
                            ", fed through {} from {}",
                            f.comp.reference,
                            self.place(f.far)
                        ))
                    ),
                    &feed.map_or(vec![p.comp], |f| vec![p.comp, f.comp]),
                    feed.map_or(Next::End, |f| Next::Net(f.far)),
                ))
            }
            ComponentClass::Diode | ComponentClass::Led
                if p.amps < 0.0 && is_ground(self.board.doc, p.far) =>
            {
                Some(told(
                    format!(
                        "{name} conducts {} to ground, and that takes {} across it.",
                        amps(p.amps.abs()),
                        volts(drop)
                    ),
                    &[p.comp],
                    Next::End,
                ))
            }
            ComponentClass::Mosfet | ComponentClass::Bjt | ComponentClass::Jfet => {
                // Fully on: most of the voltage in its path is lost elsewhere.
                let elsewhere = feed
                    .filter(|f| f.comp.id != p.comp.id)
                    .map_or(p.far_volts.abs(), |f| (f.far_volts - v).abs());
                if drop > 0.3 * elsewhere {
                    return None;
                }
                // More than this, and it may only be the diode inside a MOSFET.
                if drop > 0.25 {
                    if seen.contains(&p.far) {
                        return None;
                    }
                    return Some(told(
                        format!(
                            "{name} joins it to {} and loses {} on the way.",
                            self.place(p.far),
                            volts(drop)
                        ),
                        &[p.comp],
                        Next::Net(p.far),
                    ));
                }
                let ordered = resolve_ordered_pin_ids(self.board.doc, p.comp);
                let control = ordered
                    .get(1)
                    .and_then(|k| self.board.doc.pins.get(k.0 as usize)?.net)
                    .filter(|c| *c != net);
                let because = control.map_or(String::new(), |c| {
                    format!(
                        " {} is at {}.",
                        if p.class == ComponentClass::Bjt {
                            "Its base"
                        } else {
                            "Its gate"
                        },
                        volts(self.volts(c))
                    )
                });
                let next = if is_ground(self.board.doc, p.far) {
                    control.filter(|c| !seen.contains(c) && !is_ground(self.board.doc, *c))
                } else {
                    Some(p.far).filter(|c| !seen.contains(c))
                };
                Some(told(
                    format!(
                        "{name} is on and brings it within {} of {}.{because}",
                        volts(drop),
                        self.place(p.far)
                    ),
                    &[p.comp],
                    next.map_or(Next::End, Next::Net),
                ))
            }
            _ => None,
        }
    }

    /// No current explains it: a chip drives it, or nothing does.
    fn driven(&self, net: NetId) -> Told {
        let driver = self.board.fitted_pins_on(net).find(|p| {
            matches!(
                p.kind,
                PinKind::Output | PinKind::Bidirectional | PinKind::TriState | PinKind::PowerOut
            ) && !matches!(
                self.board.class[p.component.0 as usize],
                ComponentClass::Resistor | ComponentClass::Capacitor
            )
        });
        if let Some(pin) = driver {
            let comp = &self.board.doc.components[pin.component.0 as usize];
            return told(
                format!(
                    "{} drives it from its pin {}.",
                    comp.reference,
                    match pin_name(pin).as_str() {
                        "" => pin.number.clone(),
                        name => name.to_string(),
                    }
                ),
                &[comp],
                Next::End,
            );
        }
        let text = if self
            .parts_on(net)
            .iter()
            .any(|(_, c)| *c == ComponentClass::Capacitor)
        {
            "Only capacitors lead here, and they pass no steady current. It keeps the voltage it started with."
        } else {
            "Nothing in the simulation sets this voltage."
        };
        told(text.to_string(), &[], Next::Lost)
    }
}
