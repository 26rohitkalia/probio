//! What the edges of one net leave on another that runs beside it.
//!
//! Both are followed from pad to pad, their cross-section solved where they run together, and an
//! edge sent down one of them in time, with what drives, holds and loads each.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use probio_core::signal::PlotData;
use probio_core::value::parse_kicad_component_value;
use probio_core::{NetId, Unit};
use probio_kicad::layout::{distance, BoardLayout, Point};
use probio_kicad::{
    figure, About, Assumptions, ComponentClass, PinKind, PlacedPin, SchematicComponent,
    SchematicDocument,
};
use serde::{Deserialize, Serialize};

use super::coupled::{Cell, CoupledLines, Ends, Mate};
use super::emission::{nets_on_board, read_wave, supplies};
use super::impedance::{partner_name, Shape, Slicer, USUAL_EDGE_S};
use super::route::{route, Route};
use super::switching::LoopVerdict;
use super::trial::FlowMap;
use super::BoardCopper;
use crate::checks::effects::Proposal;
use crate::regulators::ohms;

/// Inside the output of a chip, and what an input adds.
const DRIVER_OHM: f64 = 25.0;
const INPUT_PF: f64 = 5.0;
/// Nothing at all holds it.
const LOOSE_OHM: f64 = 1e7;
/// Shortest fall of an I²C bus at 3.3 V that its standard allows: 20 ns · Vdd / 5.5 V [38].
const BUS_EDGE_S: f64 = 12e-9;
const USUAL_SWING_V: f64 = 3.3;
/// What a logic input has to spare between the worst output and what it still takes as low.
pub const USUAL_LIMIT_V: f64 = 0.4;
/// Tracks further apart than this don't disturb each other by anything that matters.
const REACH_MM: f64 = 3.0;
/// Neighbours of a net that are solved, and nets on the board that are likely the worst.
const NEIGHBOURS: usize = 5;
const NETS: usize = 20;
/// Of them, if it is another net that was asked about.
const NETS_BESIDE: usize = 4;
/// Without a plane there is no cross-section to solve. Two tracks then share about this much.
pub(super) const LOOSE: Cell = Cell { c: 0.04, l: 0.9 };
const LOOSE_SHARE: f64 = 0.4;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrosstalkQuestion {
    /// The net that is disturbed. Most critical on the board if none is named.
    pub net: Option<String>,
    /// Of the nets beside it that no run shows.
    pub edge_s: Option<f64>,
    pub swing_v: Option<f64>,
    /// How much it may take.
    pub limit_v: Option<f64>,
    #[serde(default)]
    pub tried: Vec<Change>,
    /// What the project says about its nets and the board. What is asked here comes first.
    #[serde(skip)]
    pub given: Assumptions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// Keep the two this far apart, in mm.
    Apart,
    /// Slow the edges of the neighbour to this, in seconds.
    Slow,
    /// A capacitor at the end of the disturbed net, in farads.
    Capacitor,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub kind: ChangeKind,
    /// The neighbour, or the disturbed net for a capacitor.
    pub net: String,
    pub value: f64,
}

impl Change {
    fn proposal(&self, quiet: &str, held_ohm: f64) -> Proposal {
        let net = self.net.clone();
        match self.kind {
            ChangeKind::Apart => Proposal::Open {
                what: format!("Where {net} goes instead"),
            },
            ChangeKind::Slow => Proposal::Edge {
                net,
                seconds: self.value,
            },
            ChangeKind::Capacitor => Proposal::Load {
                net: quiet.to_string(),
                farads: self.value,
                ohm: (held_ohm < 1e7).then_some(held_ohm),
            },
        }
    }

    fn text(&self, quiet: &str) -> String {
        let v = self.value;
        match self.kind {
            ChangeKind::Apart => format!("Keep {} {v:.2} mm away from {quiet}", self.net),
            ChangeKind::Slow => format!(
                "Slow the edges of {} to {:.0} ns, with a resistor at its driver",
                self.net,
                v * 1e9
            ),
            ChangeKind::Capacitor => {
                let size = if v < 0.9995e-9 {
                    format!("{:.0} pF", v * 1e12)
                } else {
                    format!("{:.0} nF", v * 1e9)
                };
                format!("Put {size} to ground at the end of {}", self.net)
            }
        }
    }
}

/// A net beside the disturbed one, and what it does to it.
#[derive(Debug, Clone, Serialize)]
pub struct Neighbour {
    pub net: String,
    /// Furthest the disturbed net is moved at its end, by an edge upwards.
    pub volts: f64,
    pub swing_v: f64,
    pub edge_s: f64,
    /// Which of the two nothing says.
    pub assumed: Vec<&'static str>,
    /// Its symbol doesn't say that it drives anything.
    pub is_unclear: bool,
    /// How far they run together, and their closest gap.
    pub beside_mm: f64,
    pub gap_mm: f64,
    pub layer: usize,
    pub layer_name: String,
    pub at: Point,
}

#[derive(Debug, Clone, Serialize)]
pub struct CrosstalkFix {
    pub text: String,
    pub proposal: Proposal,
    pub change: Change,
    pub volts: f64,
    pub verdict: LoopVerdict,
}

/// Another net of the board with the neighbour that disturbs it most.
#[derive(Debug, Clone, Serialize)]
pub struct Other {
    pub net: String,
    pub by: String,
    pub volts: f64,
    pub verdict: LoopVerdict,
}

#[derive(Debug, Clone, Serialize)]
pub struct CrosstalkReport {
    pub net: String,
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    /// If all its neighbours switch at once.
    pub volts: f64,
    pub limit_v: f64,
    /// What holds the net at its level, in ohms, and in words.
    pub held_ohm: f64,
    pub held_by: String,
    pub neighbours: Vec<Neighbour>,
    pub fixes: Vec<CrosstalkFix>,
    pub tried: Vec<String>,
    pub others: Vec<Other>,
    /// Of the worst neighbour: time in s, the neighbour at its end, the disturbed net at its end.
    pub wave: Vec<[f64; 3]>,
    pub map: Option<FlowMap>,
    pub notes: Vec<String>,
}

/// Less than this in a run is noise on a level.
const STILL_V: f64 = 0.2;

/// A net of the board with its way and what is on it.
struct Line {
    name: String,
    on_board: usize,
    /// None if a zone joins it, or a single pad is all it has.
    way: Option<Route>,
    /// A chip may drive it from either end.
    is_two_way: bool,
    ends: Ends,
    /// Of what makes its fastest edges. A bus rests on its resistor, and a chip pulls it down.
    drive_ohm: f64,
    held_by: String,
    /// Swing and edge if something says them. A swing of 0 is a level that stays.
    swing_v: Option<f64>,
    edge_s: Option<f64>,
    /// A chip drives it, so it may have edges.
    is_driven: bool,
    /// Only because nothing says that it doesn't.
    is_unclear: bool,
}

/// What two lines do to each other, before anything is tried.
#[derive(Clone)]
struct Meeting {
    lines: CoupledLines,
    beside_mm: f64,
    gap_mm: f64,
    layer: usize,
    /// Of the disturbing net, at the same place.
    other_layer: usize,
    at: Point,
    /// Places on the disturbed net with the share of its field that they take.
    places: Vec<(usize, Point, f64, f64)>,
    has_loose: bool,
}

fn whole_ohms(ohm: f64) -> String {
    if ohm >= 999_500.0 {
        format!("{:.1} MΩ", ohm / 1e6)
    } else if ohm >= 1e3 {
        format!("{:.1} kΩ", ohm / 1e3).replace(".0 ", " ")
    } else {
        format!("{ohm:.0} Ω")
    }
}

/// Every net with tracks that is no supply.
fn lines_of(
    doc: &SchematicDocument,
    layout: &BoardLayout,
    plot: Option<&PlotData>,
) -> (Vec<Line>, Vec<usize>) {
    let on_board = nets_on_board(doc, layout);
    let quiet_ids = supplies(doc);
    let quiet: Vec<usize> = quiet_ids
        .iter()
        .filter_map(|id| on_board.get(id).copied())
        .collect();
    let plot = plot.filter(|p| !p.is_complex && p.x_unit == Unit::Second);
    let has_tracks: BTreeSet<usize> = layout.tracks.iter().map(|t| t.net).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for net in &doc.nets {
        let Some(&at) = on_board.get(&net.id.0) else {
            continue;
        };
        if quiet.contains(&at) || !has_tracks.contains(&at) || !seen.insert(at) {
            continue;
        }
        out.push(line(doc, layout, plot, &net.name, net.id, at, &quiet_ids));
    }
    (out, quiet)
}

fn line(
    doc: &SchematicDocument,
    layout: &BoardLayout,
    plot: Option<&PlotData>,
    name: &str,
    id: NetId,
    on_board: usize,
    quiet: &BTreeSet<u32>,
) -> Line {
    let mut drivers: Vec<&str> = Vec::new();
    let mut inputs = 0.0;
    let mut is_open = true;
    // Parts whose symbol says nothing about its outputs, and whether a resistor leads to a supply.
    let mut unclear: Vec<&str> = Vec::new();
    let mut is_pulled = false;
    let (mut siemens, mut resistors): (f64, Vec<&SchematicComponent>) = (0.0, Vec::new());
    let mut farads = 0.0;
    for comp in doc.components.iter().filter(|c| !c.dnp) {
        let pins: Vec<_> = comp
            .pins
            .iter()
            .filter_map(|p| doc.pins.get(p.0 as usize))
            .collect();
        let far = || {
            pins.iter()
                .filter_map(|p| p.net)
                .find(|n| *n != id)
                .is_some_and(|n| quiet.contains(&n.0))
        };
        for pin in pins.iter().filter(|p| p.net == Some(id)) {
            match ComponentClass::classify(comp) {
                ComponentClass::Resistor => {
                    if let Some(r) = ohms(comp, &HashMap::<_, _>::new()) {
                        siemens += 1.0 / r;
                        resistors.push(comp);
                        is_pulled |= far();
                    }
                }
                ComponentClass::Capacitor => {
                    if far() {
                        farads += farads_of(comp);
                    }
                }
                _ => match pin.kind {
                    PinKind::Output | PinKind::Bidirectional | PinKind::TriState => {
                        drivers.push(&comp.part);
                        is_open = false;
                        inputs += 1.0;
                    }
                    PinKind::OpenCollector | PinKind::OpenEmitter => {
                        drivers.push(&comp.part);
                        inputs += 1.0;
                    }
                    PinKind::Input => inputs += 1.0,
                    PinKind::Passive | PinKind::Unspecified | PinKind::Free
                        if (comp.part.starts_with('U') || comp.part.starts_with("IC"))
                            && says_nothing(&pins) =>
                    {
                        unclear.push(&comp.part);
                        inputs += 1.0;
                    }
                    _ => {}
                },
            }
        }
    }
    // Any of its pins may be an output, but hardly one that a resistor ties to a supply.
    let is_unclear = drivers.is_empty() && !unclear.is_empty() && !is_pulled;
    if is_unclear {
        drivers = unclear;
        is_open = false;
    }
    drivers.sort_unstable();
    drivers.dedup();
    let upper = name.to_ascii_uppercase();
    // Buses that only pull down rest on their resistor.
    let is_bus = is_open || upper.contains("SDA") || upper.contains("SCL");
    let pulled = siemens > 0.0 && (drivers.is_empty() || is_bus);
    let (source_ohm, held_by, first): (f64, String, Vec<&str>) = if pulled {
        let names: Vec<&str> = resistors.iter().map(|r| r.reference.as_str()).collect();
        (
            1.0 / siemens,
            if names.len() > 3 {
                format!("{} resistors", names.len())
            } else {
                names.join(" and ")
            },
            resistors.iter().map(|r| r.part.as_str()).collect(),
        )
    } else if drivers.is_empty() {
        (LOOSE_OHM, "no known driver".into(), Vec::new())
    } else {
        (DRIVER_OHM, drivers.join(" or "), drivers.clone())
    };
    let first: Vec<usize> = (0..layout.pads.len())
        .filter(|&p| {
            let pad = &layout.pads[p];
            pad.net == Some(on_board) && first.contains(&pad.reference.as_str())
        })
        .collect();
    let way = route(layout, on_board, &first);
    // A chip without a model is left out of the run, and what it drives lies still there.
    let is_simulated = |part: &&str| {
        let class = doc.components.iter().find(|c| c.part == **part);
        matches!(
            class.map(ComponentClass::classify),
            Some(ComponentClass::OpAmp | ComponentClass::Comparator | ComponentClass::Regulator)
        )
    };
    let is_still_for_sure = drivers.iter().all(is_simulated);
    let is_two_way = way
        .as_ref()
        .is_some_and(|w| first.is_empty() || first.contains(&w.ends[1]));
    let wave = plot.and_then(|p| {
        let y = p.find_trace(name)?.values.as_real();
        let (low, high) = y.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |m, &v| {
            (m.0.min(v), m.1.max(v))
        });
        let edge = read_wave(&p.x, &y).and_then(|w| w.2);
        (high >= low).then_some((high - low, edge))
    });
    let wave = wave.filter(|w| w.0 > STILL_V || is_still_for_sure);
    Line {
        name: name.to_string(),
        on_board,
        way,
        is_two_way,
        ends: Ends {
            source_ohm,
            load_pf: INPUT_PF * f64::max(inputs - 1.0, 1.0) + farads * 1e12,
            load_ohm: f64::INFINITY,
        },
        drive_ohm: if drivers.is_empty() {
            source_ohm
        } else {
            DRIVER_OHM
        },
        held_by,
        swing_v: wave.map(|w| w.0),
        edge_s: wave.and_then(|w| w.1),
        is_driven: !drivers.is_empty(),
        is_unclear,
    }
}

/// Its chips pull it down slowly, as its standard asks. Those of I3C don't.
fn is_i2c(net: &str) -> bool {
    let name = net.to_ascii_uppercase();
    (name.contains("SDA") || name.contains("SCL")) && !name.contains("I3C")
}

/// A chip with pins but no input or output among them.
fn says_nothing(pins: &[&PlacedPin]) -> bool {
    !pins.iter().any(|p| {
        !matches!(
            p.kind,
            PinKind::Passive
                | PinKind::Unspecified
                | PinKind::Free
                | PinKind::PowerIn
                | PinKind::PowerOut
                | PinKind::NoConnect
        )
    })
}

pub(super) fn farads_of(comp: &SchematicComponent) -> f64 {
    parse_kicad_component_value(comp.short_value.as_ref().unwrap_or(&comp.value), false)
        .map_or(0.0, |v| v.value)
        .clamp(0.0, 1.0)
}

/// How much tracks of two nets run beside each other, by layer and distance to the next copper.
fn closeness(layout: &BoardLayout, height: &[f64]) -> BTreeMap<(usize, usize), f64> {
    let mut by_layer: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, t) in layout.tracks.iter().enumerate() {
        by_layer.entry(t.layer).or_default().push(i);
    }
    let mut out = BTreeMap::new();
    // Those of each layer, and those of each two neighbours. Between them is no plane.
    let next: Vec<Vec<usize>> = by_layer
        .iter()
        .filter_map(|(layer, on)| Some([on.as_slice(), by_layer.get(&(layer + 1))?].concat()))
        .collect();
    let alike = by_layer.into_values().map(|on| (on, true));
    for (mut on, is_same) in alike.chain(next.into_iter().map(|on| (on, false))) {
        let low = |i: usize| layout.tracks[i].from[0].min(layout.tracks[i].to[0]);
        let high = |i: usize| layout.tracks[i].from[0].max(layout.tracks[i].to[0]);
        on.sort_by(|&a, &b| low(a).total_cmp(&low(b)));
        for (k, &i) in on.iter().enumerate() {
            let a = &layout.tracks[i];
            let long = distance(a.from, a.to);
            if long < 1e-6 {
                continue;
            }
            let way = [(a.to[0] - a.from[0]) / long, (a.to[1] - a.from[1]) / long];
            let room = REACH_MM + a.width;
            for &j in on[k + 1..].iter().take_while(|&&j| low(j) < high(i) + room) {
                let b = &layout.tracks[j];
                if a.net == b.net || (a.layer == b.layer) != is_same {
                    continue;
                }
                let local = |p: Point| {
                    let d = [p[0] - a.from[0], p[1] - a.from[1]];
                    [d[0] * way[0] + d[1] * way[1], d[1] * way[0] - d[0] * way[1]]
                };
                let (p, q) = (local(b.from), local(b.to));
                let run = (p[0] - q[0]).abs();
                if run < 0.9 * distance(b.from, b.to) {
                    continue;
                }
                let both = p[0].max(q[0]).min(long) - p[0].min(q[0]).max(0.0);
                let apart = ((p[1] + q[1]) / 2.0).abs();
                if both > 0.0 && apart < REACH_MM + (a.width + b.width) / 2.0 {
                    let up = layout.layers[a.layer].depth_mm - layout.layers[b.layer].depth_mm;
                    let share = 1.0 / (1.0 + (apart.hypot(up) / height[a.layer]).powi(2));
                    *out.entry((a.net.min(b.net), a.net.max(b.net)))
                        .or_insert(0.0) += both * share;
                }
            }
        }
    }
    out
}

/// Name of the layer, or of both if the two nets are on different ones.
fn layers_of(layout: &BoardLayout, m: &Meeting) -> String {
    let name = |l: usize| layout.layers[l].name.as_str();
    if m.layer == m.other_layer {
        name(m.layer).to_string()
    } else {
        format!("{} and {}", name(m.layer), name(m.other_layer))
    }
}

/// About how much of an edge beside it a line follows, to tell which are worth solving. `near` is from
/// [`closeness`]. Neighbours and ground divide the edge, and what holds the line undoes it in time.
fn likely_share(quiet: &Line, near: f64, edge_s: f64) -> f64 {
    /// pF of a mm of track, and the least that a wave on it sees, in ohms.
    const TRACK: (f64, f64) = (0.12, 30.0);
    let long = quiet
        .way
        .as_ref()
        .map_or(near, Route::mm)
        .max(near)
        .max(1.0);
    let farads = (TRACK.0 * long + quiet.ends.load_pf) * 1e-12;
    let settles = quiet.ends.source_ohm.max(TRACK.1) * farads;
    TRACK.0 * 1e-12 * near / farads * settles / (settles + edge_s)
}

struct Study<'a> {
    layout: &'a BoardLayout,
    slicer: Slicer<'a>,
    lines: &'a [Line],
    question: &'a CrosstalkQuestion,
}

/// Which way the two are driven, and what that gives.
struct Found {
    meeting: Meeting,
    volts: f64,
    wave: Vec<[f64; 3]>,
}

impl<'a> Study<'a> {
    /// Swing and edge of a neighbour, and which of them are assumed. None if it has no edges.
    fn signal(&self, line: &Line, tried: &[Change]) -> Option<(f64, f64, Vec<&'static str>)> {
        let said = |figure: &str| self.question.given.number(About::Net(&line.name), figure);
        let on_board = |figure: &str| self.question.given.number(About::Board, figure);
        let swing = said(figure::VOLTS).or(line.swing_v);
        if swing.is_some_and(|v| v < 0.05) || (swing.is_none() && !line.is_driven) {
            return None;
        }
        let mut assumed = Vec::new();
        let usual = super::pairs::usual_signal(&line.name);
        let volts = swing
            .or(self.question.swing_v)
            .or_else(|| on_board(figure::NEIGHBOUR_VOLTS))
            .unwrap_or_else(|| {
                assumed.push("swing");
                usual.map_or(USUAL_SWING_V, |u| u.0)
            });
        let edge = said(figure::RISE_SECONDS)
            .or(line.edge_s)
            .or(self.question.edge_s)
            .or_else(|| on_board(figure::NEIGHBOUR_RISE_SECONDS))
            .unwrap_or_else(|| {
                assumed.push("edge");
                match usual {
                    Some(u) => u.1,
                    None if is_i2c(&line.name) => BUS_EDGE_S,
                    None => USUAL_EDGE_S,
                }
            });
        let slowed = tried
            .iter()
            .filter(|c| c.kind == ChangeKind::Slow && c.net == line.name)
            .map(|c| c.value)
            .fold(edge, f64::max);
        Some((volts, slowed, assumed))
    }

    /// Lay the cells of both ways, and join those that run side by side.
    fn meet(
        &self,
        quiet: &Line,
        loud: &Line,
        turned: [bool; 2],
        edge_s: f64,
        tried: &[Change],
    ) -> Option<Meeting> {
        let turn = |w: &Route, is_turned: bool| {
            if is_turned {
                w.clone().reversed()
            } else {
                w.clone()
            }
        };
        let (q, l) = (
            turn(quiet.way.as_ref()?, turned[0]),
            turn(loud.way.as_ref()?, turned[1]),
        );
        let shortest = q.mm().min(l.mm());
        let pitch = (edge_s * 1e9 * 5.0)
            .min(shortest / 8.0)
            .min(1.0)
            .max(q.mm().max(l.mm()) / 600.0)
            .max(0.1);
        let apart = |net: &str| {
            tried
                .iter()
                .filter(|c| c.kind == ChangeKind::Apart && c.net == net)
                .map(|c| c.value)
                .fold(0.0, f64::max)
        };
        let at_least = apart(&loud.name);
        let (on_q, on_l) = (cells_of(&q, pitch), cells_of(&l, pitch));
        let joined = join(
            &self.slicer,
            self.layout,
            [&on_q, &on_l],
            &[loud.on_board],
            pitch,
            at_least,
        )?;
        let mut found = Meeting {
            lines: CoupledLines {
                pitch,
                loud: joined.loud,
                quiet: joined.quiet,
                mates: joined.mates,
                loud_ends: Ends {
                    source_ohm: loud.drive_ohm,
                    ..loud.ends
                },
                quiet_ends: quiet.ends,
                loud_series: Vec::new(),
                quiet_series: Vec::new(),
            },
            beside_mm: 0.0,
            gap_mm: f64::INFINITY,
            layer: 0,
            other_layer: 0,
            at: [0.0; 2],
            places: Vec::new(),
            has_loose: joined.has_loose,
        };
        for b in &joined.beside {
            let (track, at) = on_q[b.cell];
            let t = &self.layout.tracks[track];
            found.beside_mm += pitch;
            if b.gap < found.gap_mm {
                (found.gap_mm, found.layer, found.at) = (b.gap, t.layer, at);
                found.other_layer = b.layer;
            }
            found
                .places
                .push((t.layer, at, (t.width / 2.0).max(0.3), b.share));
        }
        if found.beside_mm <= 0.0 {
            return None;
        }
        found.lines.quiet_ends.load_pf += tried
            .iter()
            .filter(|c| c.kind == ChangeKind::Capacitor && c.net == quiet.name)
            .map(|c| c.value * 1e12)
            .sum::<f64>();
        Some(found)
    }

    /// Quiet lines, each with its loud ones, on two threads. The other one needs a slicer of its own.
    /// `go_on` hears the share that is done. None if it said to stop.
    fn solve_all(
        &self,
        nets: &[(usize, Vec<usize>)],
        slicer: impl FnOnce() -> Slicer<'a> + Send,
        go_on: &mut dyn FnMut(f64) -> bool,
    ) -> Option<BTreeMap<(usize, usize), Option<Found>>> {
        // Asked before the other thread starts, which could take every net before this one gets any.
        if !go_on(0.0) {
            return None;
        }
        let next = AtomicUsize::new(0);
        let is_stopped = AtomicBool::new(false);
        let work = |study: &Study, go_on: &mut dyn FnMut(f64) -> bool| -> Vec<_> {
            let mut out = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some((q, beside)) = nets.get(i) else {
                    break;
                };
                for &l in beside {
                    #[allow(clippy::cast_precision_loss)]
                    if is_stopped.load(Ordering::Relaxed) || !go_on(i as f64 / nets.len() as f64) {
                        is_stopped.store(true, Ordering::Relaxed);
                        return out;
                    }
                    out.push(((*q, l), study.solve(*q, l, &study.question.tried)));
                }
            }
            out
        };
        let (layout, lines, question) = (self.layout, self.lines, self.question);
        std::thread::scope(|s| {
            let other = s.spawn(|| {
                let study = Study {
                    layout,
                    slicer: slicer(),
                    lines,
                    question,
                };
                work(&study, &mut |_| true)
            });
            let mut all = work(self, go_on);
            all.extend(
                other
                    .join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e)),
            );
            (!is_stopped.load(Ordering::Relaxed)).then(|| all.into_iter().collect())
        })
    }

    /// The worst that one line does to another, whichever end drives where that isn't clear.
    fn solve(&self, quiet: usize, loud: usize, tried: &[Change]) -> Option<Found> {
        let (q, l) = (&self.lines[quiet], &self.lines[loud]);
        let (volts, edge, _) = self.signal(l, tried)?;
        let ways = |line: &Line| {
            if line.is_two_way {
                vec![false, true]
            } else {
                vec![false]
            }
        };
        let mut worst: Option<Found> = None;
        for a in ways(q) {
            for b in ways(l) {
                let meeting = self.meet(q, l, [a, b], edge, tried)?;
                let d = meeting.lines.edge(edge * 1e9);
                let moved = d.end * volts;
                if worst.as_ref().map_or(true, |w| moved.abs() > w.volts.abs()) {
                    worst = Some(Found {
                        meeting,
                        volts: moved,
                        wave: d
                            .wave
                            .iter()
                            .map(|w| [w[0] * 1e-9, w[1] * volts, w[2] * volts])
                            .collect(),
                    });
                }
            }
        }
        worst
    }
}

/// Where another line runs along the quiet one.
pub(super) struct Beside {
    /// Of the quiet line.
    cell: usize,
    /// Copper to copper, in mm.
    gap: f64,
    /// Share of its field that the other takes.
    share: f64,
    /// Of the other one.
    layer: usize,
}

/// Two ways with their cross-sections, joined where they run side by side.
#[derive(Default)]
pub(super) struct Joined {
    pub quiet: Vec<Cell>,
    pub loud: Vec<Cell>,
    pub mates: Vec<Option<Mate>>,
    /// The cross-section that a cell of the quiet line shares with its mate, itself first.
    pub kinds: Vec<Option<Shape>>,
    pub beside: Vec<Beside>,
    /// Somewhere nothing returns the current, and the lines are a guess.
    pub has_loose: bool,
}

/// `ways` are track and place of each cell, of the quiet line first. `others` are the nets of the loud one.
pub(super) fn join(
    slicer: &Slicer,
    layout: &BoardLayout,
    ways: [&[(usize, Point)]; 2],
    others: &[usize],
    pitch: f64,
    at_least: f64,
) -> Option<Joined> {
    let mut has_loose = false;
    let [mut quiet, mut loud] = ways.map(|cells| -> Vec<Cell> {
        cells
            .iter()
            .map(|&(track, at)| {
                let t = &layout.tracks[track];
                slicer.beside(t, at, None, 0.0).1.map_or_else(
                    || {
                        has_loose = true;
                        LOOSE
                    },
                    |l| Cell {
                        c: l.c[0][0],
                        l: l.l[0][0],
                    },
                )
            })
            .collect()
    });
    let [on_q, on_l] = ways;
    if quiet.len() < 2 || loud.len() < 2 {
        return None;
    }
    let mut taken = vec![false; loud.len()];
    let mut mates = vec![None; quiet.len()];
    let mut kinds = vec![None; quiet.len()];
    let mut beside = Vec::new();
    for (j, &(track, at)) in on_q.iter().enumerate() {
        let t = &layout.tracks[track];
        let near = |&net: &usize| slicer.near(t, at, net).map(|n| (n, net));
        let Some((found, other)) = others.iter().find_map(near) else {
            continue;
        };
        // The cell of the other line that is right across.
        let nearest = (0..on_l.len())
            .filter(|&i| !taken[i] && layout.tracks[on_l[i].0].layer == found.layer)
            .map(|i| (i, distance(on_l[i].1, at)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((i, far)) = nearest else { continue };
        let gap = found.apart;
        let middle = gap + (t.width + layout.tracks[on_l[i].0].width) / 2.0;
        if far > 1.05 * middle + 1.1 * pitch {
            continue;
        }
        let gap = gap.max(at_least);
        let (shape, both) = slicer.beside(t, at, Some(other), at_least);
        let share = if let Some(both) = both {
            kinds[j] = Some(shape);
            quiet[j] = Cell {
                c: both.c[0][0],
                l: both.l[0][0],
            };
            loud[i] = Cell {
                c: both.c[1][1],
                l: both.l[1][1],
            };
            mates[j] = Some(Mate {
                index: i,
                c: -both.c[0][1],
                l: both.l[0][1],
            });
            both.l[0][1] / both.l[0][0]
        } else {
            has_loose = true;
            let share = LOOSE_SHARE / (1.0 + gap);
            (quiet[j], loud[i]) = (LOOSE, LOOSE);
            mates[j] = Some(Mate {
                index: i,
                c: share * LOOSE.c,
                l: share * LOOSE.l,
            });
            share
        };
        taken[i] = true;
        beside.push(Beside {
            cell: j,
            gap,
            share,
            layer: found.layer,
        });
    }
    Some(Joined {
        quiet,
        loud,
        mates,
        kinds,
        beside,
        has_loose,
    })
}

/// Track and middle of each cell along a way.
pub(super) fn cells_of(way: &Route, pitch: f64) -> Vec<(usize, Point)> {
    let mut out = Vec::new();
    let mut next = pitch / 2.0;
    let mut done = 0.0;
    for s in &way.steps {
        let long = s.mm();
        while next <= done + long {
            let k = (next - done) / long.max(1e-9);
            out.push((
                s.track,
                [0, 1].map(|a| s.from[a] + k * (s.to[a] - s.from[a])),
            ));
            next += pitch;
        }
        done += long;
    }
    out
}

fn verdict_of(volts: f64, limit: f64) -> LoopVerdict {
    if volts > limit {
        LoopVerdict::Bad
    } else if volts > limit / 2.0 {
        LoopVerdict::Risky
    } else {
        LoopVerdict::Good
    }
}

/// Never worse than risky if nothing even says that the neighbour drives its net.
fn verdict_by(volts: f64, limit: f64, is_unclear: bool) -> LoopVerdict {
    match verdict_of(volts, limit) {
        LoopVerdict::Bad if is_unclear => LoopVerdict::Risky,
        v => v,
    }
}

fn say_volts(v: f64) -> String {
    let v = v.abs();
    if v >= 0.995 {
        format!("{v:.1} V")
    } else if v >= 0.0095 {
        format!("{:.0} mV", v * 1e3)
    } else {
        format!("{:.1} mV", v * 1e3)
    }
}

/// Judge what the neighbours of a net do to it, or find the net that suffers most.
///
/// # Errors
/// If there is no such net with tracks, or a figure makes no sense.
pub fn judge(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    plot: Option<&PlotData>,
    question: &CrosstalkQuestion,
) -> Result<CrosstalkReport, String> {
    judge_while(doc, copper, plot, question, &mut |_| true)
}

/// Like [`judge`]. `go_on` hears the share that is done, and stops the work by saying no.
///
/// # Errors
/// As for [`judge`], or [`super::STOPPED`].
#[allow(clippy::too_many_lines)]
pub fn judge_while(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    plot: Option<&PlotData>,
    question: &CrosstalkQuestion,
    go_on: &mut dyn FnMut(f64) -> bool,
) -> Result<CrosstalkReport, String> {
    let given = [question.edge_s, question.swing_v, question.limit_v];
    let tried = question.tried.iter().map(|c| Some(c.value));
    if given
        .into_iter()
        .chain(tried)
        .flatten()
        .any(|v| !(v.is_finite() && v > 0.0))
    {
        return Err("Rise time, swing and limit must be above zero".into());
    }
    let layout = &copper.layout;
    let (lines, quiet) = lines_of(doc, layout, plot);
    if lines.is_empty() {
        return Err("The board has no tracks".into());
    }
    let slicer = || {
        let mut slicer = Slicer::new(layout, &quiet, copper.clearance_mm);
        // Half a percent is plenty here, and takes a quarter of the time.
        slicer.fineness = 0.5;
        slicer
    };
    let study = Study {
        layout,
        slicer: slicer(),
        lines: &lines,
        question,
    };
    // What a net may take, by what is said about it.
    let limit_said = |net: &str| {
        let said = question
            .given
            .number(About::Net(net), figure::MAY_MOVE_VOLTS);
        question.limit_v.or(said)
    };
    let limit_of = |net: &str| limit_said(net).unwrap_or(USUAL_LIMIT_V);

    // Which pairs are worth solving.
    let height: Vec<f64> = (0..layout.layers.len())
        .map(|k| {
            let to = |o: usize| (layout.layers[o].depth_mm - layout.layers[k].depth_mm).abs();
            let next = [
                k.checked_sub(1),
                Some(k + 1).filter(|&o| o < layout.layers.len()),
            ];
            next.into_iter()
                .flatten()
                .map(to)
                .fold(1.6, f64::min)
                .max(0.05)
        })
        .collect();
    let index: BTreeMap<usize, usize> = study
        .lines
        .iter()
        .enumerate()
        .map(|(i, l)| (l.on_board, i))
        .collect();
    let mut pairs: Vec<(usize, usize, f64)> = Vec::new();
    for ((a, b), near) in closeness(layout, &height) {
        let (Some(&a), Some(&b)) = (index.get(&a), index.get(&b)) else {
            continue;
        };
        // The halves of a pair are meant to couple.
        if partner_name(&study.lines[a].name).as_ref() == Some(&study.lines[b].name) {
            continue;
        }
        for (q, l) in [(a, b), (b, a)] {
            let Some((volts, edge, _)) = study.signal(&study.lines[l], &question.tried) else {
                continue;
            };
            pairs.push((q, l, volts * likely_share(&study.lines[q], near, edge)));
        }
    }
    pairs.sort_by(|a, b| b.2.total_cmp(&a.2));

    let asked = match &question.net {
        Some(name) => Some(
            study
                .lines
                .iter()
                .position(|l| l.name == *name)
                .ok_or_else(|| format!("{name} has no tracks on the board"))?,
        ),
        None => None,
    };
    // A net is judged by all its neighbours at once, so that is what picks the nets to solve.
    let mut likely: BTreeMap<usize, (f64, Vec<usize>)> = BTreeMap::new();
    for &(q, l, moved) in &pairs {
        let (sum, beside) = likely.entry(q).or_default();
        if beside.len() < NEIGHBOURS {
            *sum += moved / limit_of(&study.lines[q].name);
            beside.push(l);
        }
    }
    let mut likely: Vec<(usize, (f64, Vec<usize>))> = likely.into_iter().collect();
    likely.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0));
    let worth: Vec<(usize, Vec<usize>)> = likely
        .into_iter()
        .take(if asked.is_some() { NETS_BESIDE } else { NETS })
        .map(|(q, (_, beside))| (q, beside))
        .collect();
    let mut solved = study
        .solve_all(&worth, slicer, go_on)
        .ok_or(super::STOPPED)?;
    // Each net with its worst neighbour, and what all of them give at once, as it is judged by.
    let mut others: Vec<(usize, usize, f64)> = Vec::new();
    let mut most = 0.0;
    for (&(q, l), found) in &solved {
        let Some(f) = found else { continue };
        let volts = f.volts.abs();
        // They are in the order of the nets.
        if let Some(o) = others.last_mut().filter(|o| o.0 == q) {
            o.2 += volts;
            if volts > most {
                (o.1, most) = (l, volts);
            }
        } else {
            others.push((q, l, volts));
            most = volts;
        }
    }
    // The worst is the one furthest over what it may take.
    let share = |o: &(usize, usize, f64)| o.2 / limit_of(&study.lines[o.0].name);
    others.sort_by(|a, b| share(b).total_cmp(&share(a)));
    let net = asked.or(others.first().map(|o| o.0)).unwrap_or(0);
    let beside: Vec<usize> = pairs.iter().filter(|p| p.0 == net).map(|p| p.1).collect();
    for &l in beside.iter().take(NEIGHBOURS) {
        solved
            .entry((net, l))
            .or_insert_with(|| study.solve(net, l, &question.tried));
    }
    let mut found: Vec<(usize, Found)> = beside
        .iter()
        .filter_map(|&l| Some((l, solved.remove(&(net, l))??)))
        .collect();
    found.sort_by(|a, b| b.1.volts.abs().total_cmp(&a.1.volts.abs()));

    let line = &study.lines[net];
    let limit = limit_of(&line.name);
    let sum = |found: &[(usize, Found)]| {
        found
            .iter()
            .map(|f| f.1.volts.abs())
            .fold(0.0, |a, b| a + b)
    };
    let volts = sum(&found);
    let verdict = if line.way.is_none() && !beside.is_empty() {
        LoopVerdict::Open
    } else {
        verdict_by(
            volts,
            limit,
            found.first().is_some_and(|f| study.lines[f.0].is_unclear),
        )
    };
    let fixes = if matches!(verdict, LoopVerdict::Bad | LoopVerdict::Risky) {
        fixes(&study, net, &found, limit)
    } else {
        Vec::new()
    };
    let name = &line.name;
    let worst = found.first().map(|f| (&study.lines[f.0], &f.1));
    let headline = match (verdict, worst) {
        (_, None) if asked.is_none() => "No significant coupling".to_string(),
        (LoopVerdict::Open, _) => format!("{name} can’t be followed"),
        (_, None) => format!("No coupling into {name}"),
        (LoopVerdict::Good, Some(_)) => format!("{name} is within the limit"),
        (_, Some((l, _))) => format!("{} couples into {name}", l.name),
    };
    let held = if line.ends.source_ohm >= LOOSE_OHM {
        "No known driver holds it".to_string()
    } else {
        format!(
            "{} {} it with {}",
            line.held_by,
            if line.held_by.contains(" and ") || line.held_by.ends_with(" resistors") {
                "hold"
            } else {
                "holds"
            },
            whole_ohms(line.ends.source_ohm)
        )
    };
    let because = match worst {
        None if verdict == LoopVerdict::Open => {
            "Its tracks do not join two pads. It is routed by a zone or incomplete.".into()
        }
        None if asked.is_none() => "No net with edges runs close along another.".into(),
        None => "No net with edges runs close beside it.".into(),
        Some((l, f)) => {
            let all = if found.len() > 1 {
                format!(
                    " All {} neighbours together: {}.",
                    found.len(),
                    say_volts(volts)
                )
            } else {
                String::new()
            };
            let across = if f.meeting.other_layer == f.meeting.layer {
                String::new()
            } else {
                format!(
                    " through the laminate between {}",
                    layers_of(layout, &f.meeting)
                )
            };
            format!(
                "An edge of {} couples {} into its receiving end. The limit is {}. They run {:.0} mm together, {:.2} mm apart{across}.{all} {held}.",
                l.name,
                say_volts(f.volts),
                say_volts(limit),
                f.meeting.beside_mm,
                f.meeting.gap_mm
            )
        }
    };
    let todo = fixes
        .iter()
        .find(|f| f.verdict == LoopVerdict::Good)
        .or(fixes.first())
        .map_or_else(String::new, |f| format!("{}.", f.text));
    let has_loose = found.iter().any(|f| f.1.meeting.has_loose);
    let neighbours: Vec<Neighbour> = found
        .iter()
        .filter_map(|(l, f)| {
            let line = &study.lines[*l];
            let (swing_v, edge_s, assumed) = study.signal(line, &question.tried)?;
            Some(Neighbour {
                net: line.name.clone(),
                volts: f.volts,
                swing_v,
                edge_s,
                assumed,
                is_unclear: line.is_unclear,
                beside_mm: f.meeting.beside_mm,
                gap_mm: f.meeting.gap_mm,
                layer: f.meeting.layer,
                layer_name: layers_of(layout, &f.meeting),
                at: f.meeting.at,
            })
        })
        .collect();
    let mut notes = Vec::new();
    if has_loose {
        notes.push("Part of the route has no plane beneath it. The coupling there is a coarse, high estimate.".to_string());
    }
    if !layout.has_stackup && layout.layers.len() > 2 {
        notes.push("The board file has no stackup of its own, so equal layer spacing is assumed. Enter it in KiCad (Board Setup, Physical Stackup).".into());
    }
    if !layout.unfilled.is_empty() {
        notes.push("Some zones are not filled. Fill them in KiCad (B) and save. Unfilled zones are not included.".into());
    }
    if neighbours.iter().any(|n| !n.assumed.is_empty()) {
        notes.push(format!(
            "Neighbours without simulation data are assumed to swing {USUAL_SWING_V} V with a rise time of 1 ns. I²C and pairs identified by name use the typical values of their interface."
        ));
    }
    if neighbours.iter().any(|n| n.is_unclear) || line.is_unclear {
        notes.push("Some symbols do not mark their output pins. All of their pins are treated as outputs, so a listed neighbour may never switch.".into());
    }
    if limit_said(name).is_none() {
        notes.push("The default limit of 400 mV is the noise margin of a logic input. Enter a lower limit for an analog input.".into());
    }
    notes.push("Tracks beside each other count, and those along each other on two layers with no plane between, over the longest way of each net. Branches do not, nor tracks that cross, nor two layers without any plane.".into());
    let places: Vec<(usize, Point, f64, f64)> = found
        .iter()
        .flat_map(|f| f.1.meeting.places.iter().copied())
        .collect();
    let map = (!places.is_empty()).then(|| FlowMap::of_places(layout, &places));
    let wave = found.into_iter().next().map_or_else(Vec::new, |f| f.1.wave);
    Ok(CrosstalkReport {
        net: name.clone(),
        verdict,
        headline,
        because,
        todo,
        volts,
        limit_v: limit,
        held_ohm: line.ends.source_ohm,
        held_by: line.held_by.clone(),
        neighbours,
        fixes,
        tried: question.tried.iter().map(|c| c.text(name)).collect(),
        others: others
            .into_iter()
            .map(|(q, l, v)| Other {
                net: study.lines[q].name.clone(),
                by: study.lines[l].name.clone(),
                volts: v,
                verdict: verdict_by(v, limit_of(&study.lines[q].name), study.lines[l].is_unclear),
            })
            .collect(),
        wave,
        map,
        notes,
    })
}

/// Changes about the worst neighbour with what each would leave, the best first.
fn fixes(study: &Study, net: usize, found: &[(usize, Found)], limit: f64) -> Vec<CrosstalkFix> {
    let Some((loud, worst)) = found.first() else {
        return Vec::new();
    };
    let (line, loud_line) = (&study.lines[net], &study.lines[*loud]);
    let rest: f64 = found.iter().skip(1).map(|f| f.1.volts.abs()).sum();
    let Some((_, edge, _)) = study.signal(loud_line, &study.question.tried) else {
        return Vec::new();
    };
    let gap = worst.meeting.gap_mm;
    let try_out = |change: Change| -> Option<CrosstalkFix> {
        let mut tried = study.question.tried.clone();
        tried.push(change.clone());
        let volts = study.solve(net, *loud, &tried)?.volts.abs() + rest;
        Some(CrosstalkFix {
            text: change.text(&line.name),
            proposal: change.proposal(&line.name, line.drive_ohm),
            change,
            volts,
            verdict: verdict_of(volts, limit),
        })
    };
    let best_of = |kind: ChangeKind, net: &str, values: &[f64]| -> Option<CrosstalkFix> {
        let mut last = None;
        for &value in values {
            let fix = try_out(Change {
                kind,
                net: net.to_string(),
                value,
            })?;
            let is_enough = fix.verdict == LoopVerdict::Good;
            last = Some(fix);
            if is_enough {
                break;
            }
        }
        last
    };
    let round = |mm: f64| (mm * 20.0).ceil() / 20.0;
    let apart: Vec<f64> = [2.0, 4.0, 8.0]
        .iter()
        .map(|k| round(gap * k).clamp(0.3, REACH_MM))
        .filter(|v| *v > gap * 1.2)
        .collect();
    let slow: Vec<f64> = [2e-9, 5e-9, 10e-9]
        .into_iter()
        .filter(|v| *v > edge * 1.5)
        .collect();
    let mut out: Vec<CrosstalkFix> = [
        best_of(ChangeKind::Apart, &loud_line.name, &apart),
        best_of(ChangeKind::Slow, &loud_line.name, &slow),
        (line.ends.source_ohm > 500.0 && line.ends.source_ohm < LOOSE_OHM)
            .then(|| best_of(ChangeKind::Capacitor, &line.name, &[100e-12, 1e-9]))
            .flatten(),
    ]
    .into_iter()
    .flatten()
    .filter(|f| f.volts < 0.9 * (worst.volts.abs() + rest))
    .collect();
    out.sort_by(|a, b| a.volts.total_cmp(&b.volts));
    out
}
