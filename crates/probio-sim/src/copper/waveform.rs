//! The waveform of one net at each of its receivers: the driver and the receivers from their IBIS files, what is
//! between them from the board.

use probio_core::value::ESeries;
use probio_core::NetId;
use probio_field::ports::Edge;
use probio_kicad::layout::{distance, BoardLayout};
use probio_kicad::{
    figure, is_fitted, About, Assumptions, ComponentClass, PinKind, SchematicDocument,
};
use serde::{Deserialize, Serialize};

use super::channel::{cell_at, Channel, Lane, Port};
use super::crosstalk::{cells_of, farads_of};
use super::emission::sounds_like_a_clock;
use super::far_end::read_stored;
use super::holes::crossings;
use super::impedance::{choices, partner_name};
use super::pairs::Board;
use super::route::{along, route_to, Root, Route};
use super::swing::{End, Lines};
use super::switching::LoopVerdict;
use super::window::{self, Transition, WindowReport};
use super::BoardCopper;
use crate::ibis::{Buffer, Corner, Drive, Ibis, Lead, Model};
use crate::regulators::{is_ground, neighbours, ohms};
use crate::supply_names::named_supplies;

/// What a driver without a file is taken for.
const USUAL_OHM: f64 = 30.0;
const USUAL_RISE_S: f64 = 1e-9;
const USUAL_SUPPLY_V: f64 = 3.3;
const USUAL_INPUT_F: f64 = 5e-12;
/// Beyond its supplies an input is allowed 0.3 to 0.5 V by most datasheets.
const MAY_PASS_V: f64 = 0.5;
/// A dip on the way through the band between the thresholds counts from this share of the supply.
const DIP: f64 = 0.03;
/// mm in a ns, a little less than in any laminate.
const SLOWEST_MM_NS: f64 = 130.0;
/// Steps for which lines are solved, and that a waveform has at most.
const ANSWER_STEPS: f64 = 1600.0;
const MOST_STEPS: f64 = 12_000.0;
/// Points kept of a waveform.
const KEPT: usize = 400;
/// Receivers that are solved together.
const MOST_PORTS: usize = 12;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WaveQuestion {
    /// The first clock if none is given.
    pub net: Option<String>,
    /// Resistor to try next to the driver.
    pub series_ohm: Option<f64>,
    /// Solve its changes of layers in 3D, with the copper around them as it is.
    #[serde(default)]
    pub in_3d: bool,
    #[serde(skip)]
    pub given: Assumptions,
}

/// Where the behaviour of a pin comes from.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PinModel {
    pub part: String,
    pub pin: String,
    /// None where a typical value stands in.
    pub file: Option<String>,
    pub model: Option<String>,
    /// Models that the file offers for the pin, each with its remark.
    pub choices: Vec<[String; 2]>,
    /// The file leaves a choice that was not made.
    pub is_unchosen: bool,
    /// Why the file or the model is not used.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Receiver {
    pub at: PinModel,
    pub verdict: LoopVerdict,
    /// The worst of what was found, in a few words. Empty if nothing was.
    pub finding: String,
    /// Below the first it reads low, above the second high.
    pub thresholds: [f64; 2],
    pub is_threshold_assumed: bool,
    /// Beyond the supply and below ground, in V.
    pub over_v: f64,
    pub under_v: f64,
    /// How far it comes back after it has passed a threshold, in V.
    pub back_v: f64,
    /// From where the driver passes half of the supply on 50 Ω to where this does, in the slowest corner.
    pub delay_ns: f64,
    pub corner: Corner,
}

#[derive(Debug, Clone, Serialize)]
pub struct Trace {
    pub corner: Corner,
    /// ns and V, at the die of the receiver that is judged worst.
    pub points: Vec<[f64; 2]>,
}

/// What a resistor next to the driver would change.
#[derive(Debug, Clone, Serialize)]
pub struct SeriesFix {
    pub ohm: f64,
    pub text: String,
    pub verdict: LoopVerdict,
    pub over_v: f64,
    pub back_v: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WaveReport {
    pub net: String,
    /// The net behind a resistor in the way.
    pub beyond: Option<String>,
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    pub driver: PinModel,
    pub drive: Drive,
    /// Largest difference between the edges in the file and those of the model, as a share.
    pub file_error: Option<f64>,
    /// Of the driver, when it pulls up and down.
    pub driver_ohm: [Option<f64>; 2],
    pub rise_ns: f64,
    pub supply_v: f64,
    /// Parts on the net that can drive it.
    pub drivers: Vec<String>,
    pub receivers: Vec<Receiver>,
    /// The receiver that the traces belong to.
    pub worst: usize,
    pub traces: Vec<Trace>,
    pub series_ohm: Option<f64>,
    pub fix: Option<SeriesFix>,
    /// Vias on the way, if they were asked for in 3D.
    pub windows: Vec<WindowReport>,
    pub notes: Vec<String>,
}

/// A pin of a chip on the net.
struct Chip {
    pad: usize,
    leg: usize,
    model: PinModel,
    /// With what is between die and pin in each corner.
    found: Option<(Model, [Lead; 3])>,
    kind: PinKind,
    is_connector: bool,
}

impl Chip {
    fn drives(&self) -> Option<bool> {
        self.found.as_ref().map(|f| f.0.drives())
    }

    fn port(&self, corner: Corner, buffer: &Buffer) -> Port {
        Port {
            lead: self
                .found
                .as_ref()
                .map_or(Lead::default(), |f| f.1[corner as usize]),
            farad: buffer.farad,
        }
    }

    fn receiver(&self, corner: Corner, supply: f64, usual_farad: f64) -> Buffer {
        let known = self.found.as_ref();
        known
            .and_then(|f| Buffer::new(&f.0, corner).ok())
            .unwrap_or_else(|| {
                let farad = if self.is_connector { 0.0 } else { usual_farad };
                Buffer::input(supply, farad)
            })
    }
}

/// A resistor to a fixed voltage or a capacitor to ground.
struct Load {
    pad: usize,
    leg: usize,
    ohm: Option<f64>,
    volts: f64,
    farad: f64,
}

pub(super) struct Study<'a> {
    board: &'a Board<'a>,
    doc: &'a SchematicDocument,
    given: &'a Assumptions,
    nets: Vec<(NetId, String, usize)>,
    /// Between both nets.
    series: Option<(String, f64)>,
    chips: Vec<Chip>,
    loads: Vec<Load>,
    driver: usize,
    /// Ohms and rise time of a driver without a file.
    usual: [f64; 2],
    /// Of a receiver without a file.
    usual_farad: f64,
    pub(super) notes: Vec<String>,
}

/// Models of the pins of one part.
fn pin_model(
    board: &Board,
    given: &Assumptions,
    net: &str,
    part: &str,
    pin: &str,
) -> (PinModel, Option<(Model, [Lead; 3])>) {
    let mut out = PinModel {
        part: part.to_string(),
        pin: pin.to_string(),
        ..PinModel::default()
    };
    let Some(stored) = given.text(About::Part(part), figure::IBIS_FILE) else {
        return (out, None);
    };
    let read = read_stored(board.copper, stored).and_then(|(file, text)| {
        Ibis::read(&text)
            .map(|i| (file.clone(), i))
            .map_err(|e| format!("{file}: {e}"))
    });
    let (file, ibis) = match read {
        Ok(found) => found,
        Err(why) => {
            out.problem = Some(why);
            return (out, None);
        }
    };
    out.file = Some(file.clone());
    // A file may hold several packages. The right one has the pins that are on the board.
    let pads: Vec<&str> = board
        .copper
        .layout
        .pads
        .iter()
        .filter(|p| p.reference == part)
        .map(|p| p.number.as_str())
        .collect();
    let has = |c: &crate::ibis::Component, number: &str| c.pins.iter().any(|p| p.number == number);
    let best = ibis
        .components
        .iter()
        .max_by_key(|c| pads.iter().filter(|n| has(c, n)).count());
    let known = best.and_then(|c| Some((c, c.pins.iter().find(|p| p.number == pin)?)));
    let Some((component, found)) = known else {
        out.problem = Some(format!("{file} has no pin {pin}"));
        return (out, None);
    };
    let models = ibis.models_of(found);
    if let Some(all) = ibis.selectors.get(&found.model) {
        out.choices = all.iter().map(|(m, a)| [m.clone(), a.clone()]).collect();
    }
    // What is said of the part counts for all of its pins.
    let wanted = given
        .text(About::Net(net), figure::DRIVER_MODEL)
        .or_else(|| given.text(About::Part(part), figure::DRIVER_MODEL));
    let chosen = models.iter().find(|m| Some(m.name.as_str()) == wanted);
    out.is_unchosen = models.len() > 1 && chosen.is_none();
    let Some(model) = chosen.or(models.first()) else {
        out.problem = Some(format!(
            "{file} has no model for pin {pin} ({})",
            found.model
        ));
        return (out, None);
    };
    out.model = Some(model.name.clone());
    if let Some(why) = &model.refused {
        out.problem = Some(format!("{}: {why}", model.name));
        return (out, None);
    }
    let leads = Corner::ALL.map(|c| component.lead(found, c));
    (out, Some(((*model).clone(), leads)))
}

/// Where a pad meets a leg.
fn root_of(layout: &BoardLayout, way: &Route, pad: usize) -> Option<Root> {
    let mm = way.mm();
    if pad == way.ends[0] {
        return Some(Root::Way(0.0));
    }
    if pad == way.ends[1] {
        return Some(Root::Way(mm));
    }
    let p = &layout.pads[pad];
    let mut done = 0.0;
    for s in &way.steps {
        if p.layers.contains(&s.layer) {
            let (at, off) = along(s.from, s.to, p.at);
            let on_track = off < layout.tracks[s.track].width / 2.0 && (0.0..=1.0).contains(&at);
            if on_track || p.contains(s.from, 0.0) {
                let at: f64 = if on_track { at } else { 0.0 };
                return Some(Root::Way(at.mul_add(s.mm(), done)));
            }
        }
        done += s.mm();
    }
    let mut nearest = way
        .branches
        .iter()
        .enumerate()
        .filter(|(_, b)| p.layers.contains(&b.step.layer))
        .filter(|(_, b)| p.contains(b.step.to, 0.0) || distance(b.step.to, p.at) < 0.05);
    nearest.next().map(|(i, _)| Root::Branch(i))
}

impl<'a> Study<'a> {
    /// `by` drives, or whoever looks most like it.
    pub(super) fn new(
        doc: &'a SchematicDocument,
        board: &'a Board<'a>,
        net: &str,
        given: &'a Assumptions,
        by: Option<&str>,
    ) -> Result<Self, String> {
        let copper = board.copper;
        let place = |id: NetId| board.places.get(&id.0).copied();
        let id = doc
            .nets
            .iter()
            .find(|n| n.name == net)
            .map(|n| n.id)
            .ok_or_else(|| format!("{net} is not on the schematic"))?;
        let at = place(id).ok_or_else(|| format!("{net} is not on the board"))?;
        let mut nets = vec![(id, net.to_string(), at)];
        let mut series = None;
        if let Some((far, part, ohm)) = board.beyond(id) {
            let is_routed = |n: usize| copper.layout.tracks.iter().any(|t| t.net == n);
            if let Some(there) = place(far).filter(|n| is_routed(*n)) {
                nets.push((far, doc.nets[far.0 as usize].name.clone(), there));
                series = Some((part, ohm));
            }
        }
        let mut out = Self {
            board,
            doc,
            given,
            nets,
            series,
            chips: Vec::new(),
            loads: Vec::new(),
            driver: 0,
            usual: [USUAL_OHM, USUAL_RISE_S],
            usual_farad: USUAL_INPUT_F,
            notes: Vec::new(),
        };
        out.collect();
        out.choose(by)?;
        out.leave_out_unreached()?;
        Ok(out)
    }

    /// Everything that is connected to the nets.
    fn collect(&mut self) {
        let layout = &self.board.copper.layout;
        let supplies = named_supplies(self.doc);
        for (leg, (id, name, at)) in self.nets.iter().enumerate() {
            let mut passive: Vec<String> = Vec::new();
            for class in [ComponentClass::Resistor, ComponentClass::Capacitor] {
                for (comp, far) in neighbours(self.doc, *id, class) {
                    passive.push(comp.part.clone());
                    let is_series = self.series.as_ref().is_some_and(|s| s.0 == comp.part);
                    if is_series || !is_fitted(comp) {
                        continue;
                    }
                    let volts = if is_ground(self.doc, far) {
                        Some(0.0)
                    } else {
                        supplies.iter().find(|s| s.0 == far).and_then(|s| s.1)
                    };
                    let is_resistor = class == ComponentClass::Resistor;
                    let ohm = ohms(comp, &std::collections::HashMap::<_, _>::new());
                    let farad = farads_of(comp);
                    let is_known = if is_resistor {
                        ohm.is_some()
                    } else {
                        farad > 0.0
                    };
                    let pad = self.board.pads(*at, &comp.part).first().copied();
                    let (Some(volts), Some(pad), true) = (volts, pad, is_known) else {
                        self.notes.push(format!(
                            "{} on {name} is not included. Its value or the voltage at its other end is not known",
                            comp.part
                        ));
                        continue;
                    };
                    self.loads.push(Load {
                        pad,
                        leg,
                        ohm: ohm.filter(|_| is_resistor),
                        volts,
                        farad: if is_resistor { 0.0 } else { farad },
                    });
                }
            }
            for comp in self.board.parts_on(*id) {
                let class = ComponentClass::classify(comp);
                if passive.contains(&comp.part)
                    || self
                        .chips
                        .iter()
                        .any(|c| c.leg == leg && c.model.part == comp.part)
                {
                    continue;
                }
                let letters: String = comp
                    .part
                    .chars()
                    .take_while(char::is_ascii_alphabetic)
                    .collect();
                if !is_fitted(comp) || matches!(letters.as_str(), "TP" | "H" | "R" | "C" | "FID") {
                    continue;
                }
                let is_simple = matches!(
                    class,
                    ComponentClass::Diode
                        | ComponentClass::Zener
                        | ComponentClass::Led
                        | ComponentClass::Inductor
                );
                if is_simple {
                    self.notes
                        .push(format!("{} on {name} is not included", comp.part));
                    continue;
                }
                for pad in self.board.pads(*at, &comp.part) {
                    let pin = layout.pads[pad].number.clone();
                    let kind = self
                        .doc
                        .pins
                        .iter()
                        .find(|p| p.net == Some(*id) && p.component == comp.id && p.number == pin)
                        .map_or(PinKind::Passive, |p| p.kind);
                    let (model, found) =
                        pin_model(self.board, self.given, &self.nets[0].1, &comp.part, &pin);
                    self.chips.push(Chip {
                        pad,
                        leg,
                        model,
                        found,
                        kind,
                        is_connector: matches!(letters.as_str(), "J" | "P" | "CN" | "CON" | "X"),
                    });
                }
            }
        }
    }

    /// Which of the chips drives.
    fn choose(&mut self, by: Option<&str>) -> Result<(), String> {
        let own = About::Net(&self.nets[0].1);
        let said = by.or_else(|| self.given.text(own, figure::DRIVEN_BY));
        let rank = |c: &Chip| {
            let by_file = match (c.drives(), &c.found) {
                (Some(true), Some((m, _))) if !m.is_input_too => 3,
                (Some(true), _) => 2,
                (Some(false), _) => 0,
                _ => 1,
            };
            let by_pin = match c.kind {
                PinKind::Output => 3,
                PinKind::Bidirectional | PinKind::TriState => 2,
                PinKind::Input => 0,
                _ => 1,
            };
            (
                said.is_some_and(|s| s == c.model.part),
                by_file * 4 + by_pin,
                !c.is_connector,
            )
        };
        self.driver = (0..self.chips.len())
            // The first of equals.
            .max_by(|&a, &b| rank(&self.chips[a]).cmp(&rank(&self.chips[b])).then(b.cmp(&a)))
            .ok_or_else(|| format!("{} connects no two chips", self.nets[0].1))?;
        if self.chips.len() < 2 {
            return Err(format!("{} connects no two chips", self.nets[0].1));
        }
        Ok(())
    }

    /// Pads that the tracks do not lead to, such as those joined by a filled area.
    fn leave_out_unreached(&mut self) -> Result<(), String> {
        let legs = self
            .legs()
            .ok_or_else(|| format!("The tracks of {} do not lead to its driver", self.nets[0].1))?;
        let layout = &self.board.copper.layout;
        let is_reached = |net: usize, pad: usize| {
            let leg = legs.iter().find(|l| l.0 == net);
            leg.is_some_and(|l| root_of(layout, &l.1, pad).is_some())
        };
        let driver = self.chips.swap_remove(self.driver);
        let (kept, lost): (Vec<Chip>, Vec<Chip>) = std::mem::take(&mut self.chips)
            .into_iter()
            .partition(|c| is_reached(c.leg, c.pad));
        self.loads.retain(|l| is_reached(l.leg, l.pad));
        self.notes.extend(lost.iter().map(|c| {
            format!(
                "No track leads to {} pin {}. It is not included",
                c.model.part, c.model.pin
            )
        }));
        self.chips = kept;
        self.chips.insert(0, driver);
        self.driver = 0;
        if self.chips.len() < 2 {
            return Err(format!(
                "No track of {} leads to a receiver",
                self.nets[0].1
            ));
        }
        Ok(())
    }

    /// The legs from the driver on, each with its number among the nets.
    fn legs(&self) -> Option<Vec<(usize, Route)>> {
        let layout = &self.board.copper.layout;
        let driver = &self.chips[self.driver];
        let part = |leg: usize| {
            self.series
                .as_ref()
                .map(|s| self.board.pads(self.nets[leg].2, &s.0))
                .unwrap_or_default()
        };
        let first = driver.leg;
        let mut out = vec![(
            first,
            route_to(layout, self.nets[first].2, &[driver.pad], &part(first))?,
        )];
        if self.nets.len() > 1 {
            let next = 1 - first;
            // The tracks of the other side may start at the pad of the resistor alone.
            let start = part(next);
            let way = route_to(layout, self.nets[next].2, &start, &[])?;
            if start.contains(&way.ends[0]) {
                out.push((next, way));
            } else if start.contains(&way.ends[1]) {
                out.push((next, way.reversed()));
            } else {
                return None;
            }
        }
        // The route takes the furthest pad for its start if the named one can't be reached.
        (out[0].1.ends[0] == driver.pad).then_some(out)
    }

    fn lane(&self, legs: &[(usize, Route)], pitch: f64) -> Option<Lane> {
        let layout = &self.board.copper.layout;
        let mut lane = Lane::NONE;
        for (i, (net, way)) in legs.iter().enumerate() {
            lane.nets.push(self.nets[*net].2);
            if i > 0 {
                let last = lane.cells.len().checked_sub(1)?;
                lane.series.push((last, self.series.as_ref()?.1));
            }
            let start = lane.cells.len();
            lane.branches.push((start, way.branches.clone()));
            lane.cells.extend(cells_of(way, pitch));
            for c in crossings(layout, way) {
                let what = Transition {
                    sides: vec![(c, way)],
                    is_drilled: false,
                };
                let via = self.board.through(&what, (&c, None));
                if let Some(via) = via {
                    lane.vias
                        .push((cell_at(start, c.mm, pitch, lane.cells.len()), via));
                }
            }
        }
        Some(lane)
    }
}

/// What was found at one receiver in one corner.
#[derive(Clone)]
struct Seen {
    verdict: LoopVerdict,
    finding: String,
    over: f64,
    under: f64,
    back: f64,
    delay_ns: f64,
}

/// What a level that is reached does afterwards: where it first passes `to`, how far it comes back from it,
/// and the largest dip between both thresholds before.
fn after(v: &[f64], from: f64, to: f64) -> Option<(f64, f64)> {
    let first = v.iter().position(|v| *v >= to)?;
    let back = v[first..].iter().fold(0.0, |m: f64, v| m.max(to - v));
    let mut top = f64::NEG_INFINITY;
    let mut dip: f64 = 0.0;
    for v in &v[..first] {
        top = top.max(*v);
        if top > from {
            dip = dip.max(top - v);
        }
    }
    Some((back, dip))
}

const fn rank(v: LoopVerdict) -> u8 {
    match v {
        LoopVerdict::Good => 0,
        LoopVerdict::Open => 1,
        LoopVerdict::Risky => 2,
        LoopVerdict::Bad => 3,
    }
}

/// `rising` and `falling` are the parts of the wave that follow an edge.
fn look(
    rising: &[f64],
    falling: &[f64],
    thresholds: [f64; 2],
    supply: f64,
    is_clock: bool,
) -> Seen {
    let [low, high] = thresholds;
    let both = || rising.iter().chain(falling);
    let over = both().fold(0.0, |m: f64, v| m.max(v - supply));
    let under = both().fold(0.0, |m: f64, v| m.max(-v));
    let turned: Vec<f64> = falling.iter().map(|v| -v).collect();
    let (up, down) = (after(rising, low, high), after(&turned, -high, -low));
    let mut seen = Seen {
        verdict: LoopVerdict::Good,
        finding: String::new(),
        over,
        under,
        back: 0.0,
        delay_ns: 0.0,
    };
    let (Some(up), Some(down)) = (up, down) else {
        seen.verdict = LoopVerdict::Bad;
        seen.finding = if up.is_none() {
            format!("does not reach a high level of {high:.2} V")
        } else {
            format!("does not reach a low level of {low:.2} V")
        };
        return seen;
    };
    seen.back = up.0.max(down.0);
    let dip = up.1.max(down.1);
    let into = if is_clock {
        LoopVerdict::Bad
    } else {
        LoopVerdict::Risky
    };
    if seen.back > high - low {
        seen.verdict = LoopVerdict::Bad;
        seen.finding = format!("crosses both thresholds again, by {:.2} V", seen.back);
    } else if seen.back > 0.005 {
        seen.verdict = into;
        seen.finding = format!("returns {:.2} V between the thresholds", seen.back);
    } else if dip > DIP * supply {
        seen.verdict = into;
        seen.back = dip;
        seen.finding = format!("dips by {dip:.2} V between the thresholds");
    } else if over.max(under) > MAY_PASS_V {
        seen.verdict = LoopVerdict::Risky;
        seen.finding = if over > under {
            format!("rises {over:.2} V above its supply")
        } else {
            format!("falls {under:.2} V below ground")
        };
    }
    seen
}

/// A net with its ends, ready to be solved in time.
struct Stage {
    driver: Buffer,
    receivers: Vec<Buffer>,
    channel: Channel,
    ports: usize,
    edge_ns: f64,
    settles_ns: f64,
}

/// Everything that was solved for one value of the resistor at the driver.
struct Solved {
    /// `[receiver]`, each in its worst corner.
    seen: Vec<(Seen, Corner)>,
    /// `[corner][receiver]`
    waves: Vec<Vec<Vec<f64>>>,
    step_ns: [f64; 3],
}

impl Study<'_> {
    fn driver_in(&self, corner: Corner, supply: f64) -> Buffer {
        let c = &self.chips[self.driver];
        let net = About::Net(&self.nets[0].1);
        let known = c.found.as_ref().filter(|f| f.0.drives());
        known
            .and_then(|f| Buffer::new(&f.0, corner).ok())
            .unwrap_or_else(|| {
                let rise = self.given.number(net, figure::RISE_SECONDS);
                Buffer::plain(supply, self.usual[0], rise.unwrap_or(self.usual[1]))
            })
    }

    /// The net between its ends in one corner, with a resistor to try next to the driver.
    fn stage(&self, corner: Corner, supply: f64, trial: Option<f64>) -> Option<Stage> {
        let layout = &self.board.copper.layout;
        let legs = self.legs()?;
        let long: f64 = legs.iter().map(|l| l.1.mm()).sum();
        let flight = legs.iter().map(|l| l.1.mm() + l.1.aside_mm).sum::<f64>() / SLOWEST_MM_NS;
        // Where each is: driver, receivers, loads.
        let place = |net: usize, pad: usize| -> Option<(usize, Root)> {
            let leg = legs.iter().position(|l| l.0 == net)?;
            Some((leg, root_of(layout, &legs[leg].1, pad)?))
        };
        let mut taps = vec![(0, Root::Way(0.0))];
        for i in self.receivers() {
            taps.push(place(self.chips[i].leg, self.chips[i].pad)?);
        }
        for l in &self.loads {
            taps.push(place(l.leg, l.pad)?);
        }
        let driver = self.driver_in(corner, supply);
        let edge_ns = driver.rise() / 0.6 * 1e9;
        let pitch = (edge_ns * 5.0)
            .min(long / 8.0)
            .min(1.0)
            .max(long / 500.0)
            .max(0.05);
        let mut lane = self.lane(&legs, pitch)?;
        lane.taps = taps;
        let mut channel = Channel::new(&self.board.slicer, layout, &[lane, Lane::NONE], pitch)?;
        let receivers: Vec<Buffer> = self
            .receivers()
            .map(|i| self.chips[i].receiver(corner, driver.supply, self.usual_farad))
            .collect();
        let mut ports = vec![self.chips[self.driver].port(corner, &driver)];
        ports[0].lead.ohm += trial.unwrap_or(0.0);
        ports.extend(
            self.receivers()
                .zip(&receivers)
                .map(|(i, b)| self.chips[i].port(corner, b)),
        );
        ports.extend(self.loads.iter().map(|l| Port {
            lead: Lead::default(),
            farad: l.farad,
        }));
        channel.connect(&ports);
        // Until the last echo is gone and every capacitor is charged.
        let nf: f64 = ports.iter().map(|p| (p.farad + p.lead.farad) * 1e9).sum();
        let settles = 12.0f64.mul_add(flight, 400.0 * nf) + 2.0 * edge_ns;
        Some(Stage {
            driver,
            receivers,
            channel,
            ports: ports.len(),
            edge_ns,
            settles_ns: settles,
        })
    }

    fn receivers(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.chips.len()).filter(|&i| i != self.driver)
    }

    /// Voltages at driver, receivers and loads, for edges at these times in seconds.
    fn run(
        &self,
        stage: &Stage,
        step: f64,
        edges: Vec<f64>,
        steps: usize,
    ) -> Option<Vec<Vec<f64>>> {
        let edge = Edge {
            ramp_ns: step,
            until_ns: stage.settles_ns,
        };
        let (dt, rows) = stage.channel.seen_from_ports(&edge)?;
        let lines = Lines::new(step, dt, &rows, stage.ports)?;
        let mut ends = vec![End::Driver(&stage.driver, edges, false)];
        ends.extend(stage.receivers.iter().map(End::Receiver));
        ends.extend(
            self.loads
                .iter()
                .map(|l| End::Resistor(l.ohm.unwrap_or(1e9), l.volts)),
        );
        lines.solve(&ends, steps)
    }

    fn solve(&self, trial: Option<f64>, supply: f64, is_clock: bool) -> Option<Solved> {
        let count_of = self.receivers().count();
        let hertz = self
            .given
            .number(About::Net(&self.nets[0].1), figure::HERTZ);
        let mut waves = Vec::new();
        let mut steps_ns = [0.0; 3];
        let mut seen: Vec<Option<(Seen, Corner)>> = vec![None; count_of];
        for corner in Corner::ALL {
            let stage = self.stage(corner, supply, trial)?;
            let (driver, edge_ns, settles) = (&stage.driver, stage.edge_ns, stage.settles_ns);
            let half = hertz.map_or_else(|| driver.lasts().mul_add(1e9, settles), |h| 0.5e9 / h);
            let count = if hertz.is_some() { 6 } else { 2 };
            #[allow(clippy::cast_precision_loss)]
            let step = (edge_ns / 14.0)
                .max(settles / ANSWER_STEPS)
                .max(half * f64::from(count) / MOST_STEPS)
                .max(0.001);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let per_half = (half / step).round().max(4.0) as usize;
            let edges: Vec<f64> = (0..count).map(|k| f64::from(k) * half * 1e-9).collect();
            #[allow(clippy::cast_sign_loss)]
            let count = count as usize;
            let mut got = self.run(&stage, step, edges, per_half * count)?;
            // The last period, seen from the edge at the driver.
            let middle = |v: &[f64], from: usize| -> f64 {
                let at = v[from..]
                    .iter()
                    .position(|v| *v >= driver.supply / 2.0)
                    .unwrap_or(0);
                #[allow(clippy::cast_precision_loss)]
                let at = at as f64;
                at * step
            };
            let from = per_half * (count - 2);
            let leaves = driver.middle() * 1e9;
            for (k, b) in stage.receivers.iter().enumerate() {
                let v = &got[k + 1];
                let delay = (middle(v, from) - leaves).max(0.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let late = ((delay * 0.8 / step) as usize).min(per_half - 2);
                let end = |n: usize| (n + late).min(v.len());
                let thresholds = b
                    .thresholds
                    .unwrap_or([0.3, 0.7].map(|s| s * driver.supply));
                let mut now = look(
                    &v[from + late..end(from + per_half)],
                    &v[from + per_half + late..end(from + 2 * per_half)],
                    thresholds,
                    driver.supply,
                    is_clock,
                );
                let slowest = seen[k].as_ref().map_or(0.0, |s| s.0.delay_ns);
                now.delay_ns = delay.max(slowest);
                let weight = |s: &Seen| (rank(s.verdict), s.back.max(s.over).max(s.under));
                match &mut seen[k] {
                    Some((old, _))
                        if weight(old)
                            .partial_cmp(&weight(&now))
                            .map_or(true, std::cmp::Ordering::is_ge) =>
                    {
                        old.delay_ns = now.delay_ns;
                    }
                    slot => *slot = Some((now, corner)),
                }
            }
            steps_ns[corner as usize] = step;
            waves.push(
                got.drain(1..=count_of)
                    .map(|v| v[from..].to_vec())
                    .collect(),
            );
        }
        Some(Solved {
            seen: seen.into_iter().collect::<Option<_>>()?,
            waves,
            step_ns: steps_ns,
        })
    }
}

/// A row of bits into a memory.
pub(super) struct Bits<'a> {
    pub pattern: &'a [bool],
    pub ui_ns: f64,
    pub supply: f64,
    /// Ohms and rise time of the driver if no file has it.
    pub usual: [f64; 2],
    /// Capacitance of a pin of the receiver if no file has it.
    pub farad: f64,
    /// Resistor in the receiver, and what it pulls to as a share of the supply.
    pub ends: [f64; 2],
}

/// Voltage at a receiver.
pub(super) struct Wave {
    pub step_ns: f64,
    pub volts: Vec<f64>,
    pub supply: f64,
}

impl Wave {
    /// Between two steps on the line between them.
    pub(super) fn at(&self, ns: f64) -> f64 {
        let x = (ns / self.step_ns).max(0.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let k = (x as usize).min(self.volts.len() - 2);
        #[allow(clippy::cast_precision_loss)]
        let part = (x - k as f64).min(1.0);
        (self.volts[k + 1] - self.volts[k]).mul_add(part, self.volts[k])
    }
}

/// Steps in an edge from end to end, and the least of them in a bit.
const EDGE_STEPS: f64 = 9.0;
const BIT_STEPS: f64 = 12.0;

impl Study<'_> {
    /// What a part on the net sees of a row of bits that follows a low level.
    pub(super) fn bits(&mut self, of: &Bits, at: &str, corner: Corner) -> Option<Wave> {
        self.usual = of.usual;
        self.usual_farad = of.farad;
        let index = self
            .receivers()
            .position(|i| self.chips[i].model.part == at)?;
        let chip = self.receivers().nth(index)?;
        let end = Load {
            pad: self.chips[chip].pad,
            leg: self.chips[chip].leg,
            ohm: Some(of.ends[0]),
            volts: 0.0,
            farad: 0.0,
        };
        self.loads.push(end);
        let found = (|| {
            // The slow and the fast corner have a supply of their own.
            let supply = self.driver_in(corner, of.supply).supply;
            self.loads.last_mut()?.volts = of.ends[1] * supply;
            let stage = self.stage(corner, of.supply, None)?;
            let each = (of.ui_ns / stage.edge_ns * EDGE_STEPS)
                .ceil()
                .max(BIT_STEPS);
            let step = of.ui_ns / each;
            let mut edges = Vec::new();
            let mut last = false;
            for (k, &bit) in of.pattern.iter().enumerate() {
                if bit != last {
                    #[allow(clippy::cast_precision_loss)]
                    edges.push(k as f64 * of.ui_ns * 1e-9);
                }
                last = bit;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let steps = (of.pattern.len() + 4) * each as usize;
            let mut all = self.run(&stage, step, edges, steps)?;
            Some(Wave {
                step_ns: step,
                volts: all.swap_remove(index + 1),
                supply,
            })
        })();
        self.loads.pop();
        found
    }

    /// The models of driver and receiver as far as files have them.
    pub(super) fn models(&self, at: &str) -> [Option<&PinModel>; 2] {
        let to = self.chips.iter().find(|c| c.model.part == at);
        [Some(&self.chips[self.driver].model), to.map(|c| &c.model)]
    }
}

/// Judge the waveform of a net.
///
/// # Errors
/// If the net is not on the board, or connects no two chips.
pub fn judge(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    question: &WaveQuestion,
) -> Result<WaveReport, String> {
    judge_while(doc, copper, question, &mut |_| true)
}

/// Like [`judge`]. `go_on` hears the share that is done, and stops the work by saying no.
///
/// # Errors
/// As for [`judge`], or [`super::STOPPED`].
#[allow(clippy::too_many_lines)]
pub fn judge_while(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    question: &WaveQuestion,
    go_on: &mut dyn FnMut(f64) -> bool,
) -> Result<WaveReport, String> {
    if question
        .series_ohm
        .is_some_and(|r| !(r.is_finite() && (0.0..1e4).contains(&r)))
    {
        return Err("The resistor must be between 0 and 10 kΩ".into());
    }
    let net = question.net.clone().or_else(|| {
        let all = choices(doc, copper);
        all.into_iter().find(|n| n.partner.is_none()).map(|n| n.net)
    });
    let net = net.ok_or("No net with tracks is on the board")?;
    let is_half = partner_name(&net).is_some_and(|p| doc.nets.iter().any(|n| n.name == p));
    if is_half {
        return Err(format!(
            "{net} is half of a pair. Differential Pairs evaluates the waveform of both"
        ));
    }
    let board = Board::new(doc, copper);
    let study = Study::new(doc, &board, &net, &question.given, None)?;
    if study.chips.len() + study.loads.len() > MOST_PORTS {
        return Err(format!(
            "{net} has {} connections. Up to {MOST_PORTS} can be solved",
            study.chips.len() + study.loads.len()
        ));
    }
    let legs = study.legs().filter(|_| question.in_3d).unwrap_or_default();
    let changes: Vec<Transition> = legs
        .iter()
        .flat_map(|(_, way)| {
            crossings(&copper.layout, way)
                .into_iter()
                .map(move |c| (c, way))
        })
        .map(|side| Transition {
            sides: vec![side],
            is_drilled: false,
        })
        .collect();
    if !board.solve_all(&changes, go_on) {
        return Err(super::STOPPED.into());
    }
    let windows: Vec<WindowReport> = changes
        .iter()
        .filter_map(|c| Some(WindowReport::new(&board.window(c)?, 0)))
        .collect();
    let chip = &study.chips[study.driver];
    let about = About::Net(&net);
    let supply = question
        .given
        .number(about, figure::VOLTS)
        .unwrap_or(USUAL_SUPPLY_V);
    let is_clock = sounds_like_a_clock(&net);
    let solved = study
        .solve(question.series_ohm, supply, is_clock)
        .ok_or_else(|| format!("The tracks of {net} do not connect all of its pads"))?;
    let driver = study.driver_in(Corner::Typical, supply);
    let has_file = chip.found.as_ref().is_some_and(|f| f.0.drives());
    let mut report = WaveReport {
        beyond: study.nets.get(1).map(|n| n.1.clone()),
        verdict: LoopVerdict::Good,
        headline: String::new(),
        because: String::new(),
        todo: String::new(),
        driver: chip.model.clone(),
        drive: driver.drive,
        file_error: chip
            .found
            .as_ref()
            .and_then(|f| driver.error(&f.0, Corner::Typical)),
        driver_ohm: driver.ohms(),
        rise_ns: driver.rise() * 1e9,
        supply_v: driver.supply,
        drivers: {
            let mut all: Vec<String> = study
                .chips
                .iter()
                .filter(|c| c.drives() != Some(false))
                .map(|c| c.model.part.clone())
                .collect();
            all.dedup();
            all
        },
        receivers: study
            .chips
            .iter()
            .enumerate()
            .filter(|c| c.0 != study.driver)
            .zip(&solved.seen)
            .map(|((_, c), (s, corner))| {
                let own = c
                    .receiver(Corner::Typical, driver.supply, USUAL_INPUT_F)
                    .thresholds;
                Receiver {
                    at: c.model.clone(),
                    verdict: s.verdict,
                    finding: s.finding.clone(),
                    thresholds: own.unwrap_or([0.3, 0.7].map(|x| x * driver.supply)),
                    is_threshold_assumed: own.is_none(),
                    over_v: s.over,
                    under_v: s.under,
                    back_v: s.back,
                    delay_ns: s.delay_ns,
                    corner: *corner,
                }
            })
            .collect(),
        worst: 0,
        traces: Vec::new(),
        series_ohm: question.series_ohm,
        fix: None,
        notes: study.notes.clone(),
        windows,
        net,
    };
    let weight = |r: &Receiver| (rank(r.verdict), r.back_v.max(r.over_v).max(r.under_v));
    report.worst = (0..report.receivers.len())
        .max_by(|&a, &b| {
            let (a, b) = (weight(&report.receivers[a]), weight(&report.receivers[b]));
            a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(0);
    report.traces = Corner::ALL
        .iter()
        .zip(&solved.waves)
        .map(|(&corner, waves)| {
            let v = &waves[report.worst];
            let every = v.len().div_ceil(KEPT).max(1);
            #[allow(clippy::cast_precision_loss)]
            let points = v
                .iter()
                .enumerate()
                .step_by(every)
                .map(|(i, v)| [i as f64 * solved.step_ns[corner as usize], *v])
                .collect();
            Trace { corner, points }
        })
        .collect();
    let worst = &report.receivers[report.worst];
    let at = format!("{} pin {}", worst.at.part, worst.at.pin);
    let found = worst.verdict;
    // A resistor that ends the line at its driver.
    if rank(found) > 1 && question.series_ohm.is_none() && study.series.is_none() {
        let first = &study.legs().ok_or("The tracks were lost")?[0].1;
        let step = first.steps.first();
        let line = step.and_then(|s| {
            study
                .board
                .slicer
                .ohm(&copper.layout.tracks[s.track], s.from, None)
        });
        let own = driver
            .ohms()
            .into_iter()
            .flatten()
            .fold(f64::INFINITY, f64::min);
        if let Some(line) = line.filter(|z| z - own > 5.0) {
            let ohm = ESeries::E24.snap(line - own);
            if let Some(with) = study.solve(Some(ohm), supply, is_clock) {
                let after = with
                    .seen
                    .iter()
                    .map(|s| &s.0)
                    .max_by_key(|s| rank(s.verdict))
                    .cloned();
                if let Some(s) = after.filter(|s| rank(s.verdict) < rank(found)) {
                    report.fix = Some(SeriesFix {
                        ohm,
                        text: format!("Add {ohm} Ω in series next to {}", chip.model.part),
                        verdict: s.verdict,
                        over_v: s.over,
                        back_v: s.back,
                    });
                }
            }
        }
    }
    let worst = &report.receivers[report.worst];
    (report.headline, report.because) = if worst.finding.is_empty() {
        (
            format!("Clean at {} of {}", if report.receivers.len() > 1 { "all receivers" } else { "the receiver" }, report.net),
            format!(
                "Every edge passes the thresholds once, and no level passes the supplies by more than {MAY_PASS_V} V."
            ),
        )
    } else {
        let why = if is_clock && worst.back_v > 0.0 {
            "On a clock this can count as a second edge.".to_string()
        } else {
            format!(
                "It reads low below {:.2} V and high above {:.2} V, at a supply of {:.2} V.",
                worst.thresholds[0], worst.thresholds[1], report.supply_v
            )
        };
        (format!("{at} {}", worst.finding), why)
    };
    if let Some(fix) = &report.fix {
        report.todo = format!("{}.", fix.text);
    }
    report.verdict = found;
    // Without the behaviour of the driver there is no verdict.
    let open = if has_file && !chip.model.is_unchosen {
        None
    } else if chip.model.is_unchosen {
        Some(format!(
            "Select the model that {} uses on this pin. Its file offers {}.",
            chip.model.part,
            chip.model.choices.len()
        ))
    } else {
        Some(format!("Set the IBIS file of {}.", chip.model.part))
    };
    if let Some(todo) = open {
        report.verdict = LoopVerdict::Open;
        report.headline = if chip.model.is_unchosen {
            format!("The driver setting of {} is not known", chip.model.part)
        } else {
            format!("The driver of {} is not known", report.net)
        };
        report.because = if chip.model.is_unchosen {
            "The first model of the file is shown. Another drive strength or supply changes the result.".to_string()
        } else {
            format!(
                "A driver of {USUAL_OHM} Ω with {:.1} ns is shown in its place.",
                report.rise_ns / 0.6
            )
        };
        report.todo = todo;
        report.fix = None;
    }
    if question.in_3d {
        // The view ends each note with a full stop.
        let note = window::note(report.windows.iter().map(Some));
        report.notes.push(note.trim_end_matches('.').into());
    }
    report.notes.extend(remarks(&study, &report, &driver));
    Ok(report)
}

fn remarks(study: &Study, report: &WaveReport, driver: &Buffer) -> Vec<String> {
    let mut out = Vec::new();
    let left: Vec<&String> = study
        .chips
        .iter()
        .filter_map(|c| c.found.as_ref())
        .flat_map(|f| &f.0.left_out)
        .collect();
    if let Some(first) = left.first() {
        out.push(format!("A model contains {first}, which is not included"));
    }
    match driver.drive {
        Drive::OneEdge => out.push(
            "The file has edges on one load only. One transistor is assumed to close as the other opens".into(),
        ),
        Drive::Ramp if report.driver.file.is_some() => {
            out.push("The file has no recorded edges. A straight edge with its rise time is used".into());
        }
        _ => {}
    }
    if report.receivers.iter().any(|r| r.is_threshold_assumed) {
        out.push(
            "Receivers without thresholds are assumed to switch at 30 and 70 % of the supply"
                .into(),
        );
    }
    if report.receivers.iter().any(|r| r.at.file.is_none()) {
        out.push("Receivers without a file are taken for 5 pF, connectors for an open end".into());
    }
    out.push(
        "Typical, slow and fast corners are solved. Supply and ground of the chips are ideal"
            .into(),
    );
    out
}
