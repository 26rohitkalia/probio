//! The most a board and its cables can radiate, and the track to blame.
//!
//! A signal's current returns through the plane beneath it. Because no plane is endless, a little
//! voltage is left between one end of the board and the other, and drives the cables like an
//! antenna. How much follows from the signal, how high its track is above the plane, how near it is
//! to the edge, and what its return current has to go around (imbalance difference model). The
//! antenna is a closed form for the worst place, height and turn of a cable of 1 m, 3 m away. Both
//! are upper bounds for what they describe. They are not a test, and what is left out is listed in
//! `docs/BOARD_PHYSICS.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::{PI, SQRT_2};
use std::fmt::Write as _;

use probio_core::signal::PlotData;
use probio_core::Unit;
use probio_kicad::layout::{distance, BoardLayout, Point};
use probio_kicad::{
    figure, is_fitted, About, Assumptions, ComponentClass, SchematicComponent, SchematicDocument,
};
use serde::{Deserialize, Serialize};

use super::planes::{extent, whole as count, Plane, Planes, LOST_MM};
use super::switching::{rail_volts, stages, LoopVerdict};
use super::trial::FlowMap;
use super::wiring::places;
use super::BoardCopper;
use crate::checks::effects::Proposal;

const LIGHT: f64 = 299_792_458.0;
/// Per millimetre.
const MU0_MM: f64 = 4e-10 * PI;
/// Length of a cable, or how much of it hangs down, and the distance to the receiver, in metres.
const CABLE_M: f64 = 1.0;
const AWAY_M: f64 = 3.0;
/// Resistance of a cable against a large board, at its first resonance.
const ANTENNA_OHM: f64 = 37.0;
/// What a clamp-on or board-mount ferrite adds around 100 MHz.
const FERRITE_OHM: f64 = 150.0;
/// The receiver listens to this much at once.
const BANDWIDTH_HZ: f64 = 120e3;
/// Where the limits start and end.
const RANGE_HZ: [f64; 2] = [30e6, 1e9];
/// Tracks are looked at every so far.
const STEP_MM: f64 = 1.0;
/// Between two planes, what is left if they don't carry quite the same.
const BETWEEN_PLANES: f64 = 0.1;
/// A slot in a plane, by how deep the current has to go around it. A line between the edges of two
/// wide sheets 1 mm apart has 0.37 nH/mm.
const SLOT_H_PER_MM: f64 = 0.5e-9;
/// A capacitor that carries a return current from one plane to another.
const HOP_H: f64 = 1.5e-9;
/// What a driver has inside.
const DRIVER_OHM: f64 = 25.0;
const INPUT_F: f64 = 5e-12;
const GATE_F: f64 = 1e-9;
/// Where nothing says how fast: a fast logic output, a switching chip, a transistor of its own.
const USUAL_EDGE_S: [f64; 3] = [1e-9, 2e-9, 5e-9];
const USUAL_SWITCHING_HZ: f64 = 1e6;
const USUAL_LOGIC_V: f64 = 3.3;
/// This far under the limit is good. Over it, an upper bound alone proves nothing: it is bad if the
/// layout adds this much to what the same signal gives on a sound track.
const SPARE_DB: f64 = 6.0;
const FAULT_DB: f64 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standard {
    /// CISPR 32 and EN 55032, for homes and for industry.
    #[default]
    CisprB,
    CisprA,
    /// FCC part 15.
    FccB,
    FccA,
}

impl Standard {
    /// In dBµV/m at 3 m. Limits given for 10 m are 10.5 dB higher there, or 10 by CISPR.
    #[must_use]
    pub fn limit(self, hertz: f64) -> f64 {
        let fcc = |steps: [f64; 4]| {
            steps[usize::from(hertz > 88e6)
                + usize::from(hertz > 216e6)
                + usize::from(hertz > 960e6)]
        };
        let cispr = if hertz <= 230e6 { 40.0 } else { 47.0 };
        match self {
            Self::CisprB => cispr,
            Self::CisprA => cispr + 10.0,
            Self::FccB => fcc([40.0, 43.5, 46.0, 54.0]),
            Self::FccA => fcc([49.5, 54.0, 56.9, 60.0]),
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::CisprB => "CISPR 32 class B",
            Self::CisprA => "CISPR 32 class A",
            Self::FccB => "FCC class B",
            Self::FccA => "FCC class A",
        }
    }
}

/// Where the figures of a signal come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Simulated,
    Converter,
    Crystal,
    Given,
}

/// A repeating signal on a net.
#[derive(Debug, Clone, Serialize)]
pub struct Signal {
    pub net: String,
    pub volts: f64,
    pub hertz: f64,
    pub edge_s: f64,
    pub origin: Origin,
    /// Which of its figures nothing says.
    pub assumed: Vec<&'static str>,
    /// Of its loads.
    #[serde(skip)]
    farad: f64,
    #[serde(skip)]
    net_id: u32,
}

impl Signal {
    /// The most any harmonic at this frequency can have, in volts RMS, whatever its duty cycle.
    #[must_use]
    pub fn volts_at(&self, hertz: f64) -> f64 {
        let n = (hertz / self.hertz).max(1.0);
        let slow = (1.0 / (PI * hertz * self.edge_s)).min(1.0);
        // Harmonics closer together than the receiver can tell add up.
        let together = (BANDWIDTH_HZ / self.hertz).max(1.0);
        SQRT_2 * self.volts / (PI * n) * slow * together
    }

    /// What it drives through its track at a frequency, in amperes for each volt.
    fn siemens(&self, hertz: f64) -> f64 {
        (2.0 * PI * hertz * self.farad).min(1.0 / DRIVER_OHM)
    }

    /// Frequencies at which it has something, close enough together to miss no peak.
    fn harmonics(&self) -> Vec<f64> {
        let first = (RANGE_HZ[0] / self.hertz).ceil().max(1.0);
        let last = (RANGE_HZ[1] / self.hertz).floor();
        if first > last {
            return Vec::new();
        }
        let mut all: Vec<f64> = Vec::new();
        let mut n = first;
        while n <= last {
            all.push(n * self.hertz);
            n = (n * 1.012).ceil().max(n + 1.0);
        }
        all
    }
}

/// What the user says about a net. What is left out is assumed or simulated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GivenSignal {
    pub hertz: Option<f64>,
    pub volts: Option<f64>,
    pub edge_s: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmissionQuestion {
    /// CISPR 32 class B if none is named.
    pub standard: Option<Standard>,
    /// Connectors with a cable. None for all that look like it.
    pub cables: Option<Vec<String>>,
    #[serde(default)]
    pub signals: BTreeMap<String, GivenSignal>,
    /// Changes that are being tried.
    #[serde(default)]
    pub tried: Vec<Change>,
}

impl EmissionQuestion {
    /// Fill in what the project says and the question doesn't.
    #[must_use]
    pub fn with(mut self, given: &Assumptions, doc: &SchematicDocument) -> Self {
        let standard = given.text(About::Board, figure::EMISSION_LIMIT);
        let named = |t: &str| serde_json::from_value(serde_json::Value::from(t)).ok();
        self.standard = self.standard.or_else(|| standard.and_then(named));
        let cables: Vec<(&str, bool)> = given
            .0
            .iter()
            .filter_map(|a| Some(a.part.as_deref()?).zip(given.flag(a.about(), figure::CABLE)))
            .collect();
        if self.cables.is_none() && !cables.is_empty() {
            let on = cables.iter().filter(|c| c.1).map(|c| c.0.to_string());
            self.cables = Some(on.collect());
        }
        for net in given.0.iter().filter_map(|a| a.net.as_deref()) {
            // One that was renamed since says nothing about this board.
            if !doc.nets.iter().any(|n| n.name == net) {
                continue;
            }
            let number = |name: &str| given.number(About::Net(net), name);
            let said = [
                number(figure::HERTZ),
                number(figure::VOLTS),
                number(figure::RISE_SECONDS),
            ];
            if said.iter().any(Option::is_some) {
                let g = self.signals.entry(net.to_string()).or_default();
                g.hertz = g.hertz.or(said[0]);
                g.volts = g.volts.or(said[1]);
                g.edge_s = g.edge_s.or(said[2]);
            }
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// Its edges, slower.
    Edge,
    /// A way for the return current over gaps and between planes.
    Bridge,
    /// Moved away from the edge of the board.
    Inward,
    /// A plane right below all of it.
    Plane,
    /// On a layer between two planes.
    Buried,
    /// Ferrites on all cables.
    Ferrite,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub kind: ChangeKind,
    /// Empty for the cables.
    #[serde(default)]
    pub net: String,
    /// Of a slower edge.
    #[serde(default)]
    pub edge_s: Option<f64>,
}

impl Change {
    fn proposal(&self) -> Option<Proposal> {
        let net = self.net.clone();
        match (self.kind, self.edge_s) {
            (ChangeKind::Edge, Some(seconds)) => Some(Proposal::Edge { net, seconds }),
            (ChangeKind::Ferrite, _) => None,
            (ChangeKind::Plane, _) => Some(Proposal::Open {
                what: format!("What the plane below {net} displaces"),
            }),
            (ChangeKind::Bridge, _) => Some(Proposal::Open {
                what: format!("What the return path of {net} displaces"),
            }),
            _ => Some(Proposal::Open {
                what: format!("Where {net} goes instead"),
            }),
        }
    }
}

/// One place on the track of a net.
#[derive(Debug, Clone)]
struct Sample {
    at: Point,
    layer: usize,
    mm: f64,
    width: f64,
    /// To the copper its current returns in.
    height: f64,
    reference: Option<Plane>,
    is_buried: bool,
    /// Width of the board across the track, and how far the track is from its middle.
    across: [f64; 2],
    /// The same between the two nearest edges.
    corner: [f64; 2],
}

impl Sample {
    fn to_edge(&self) -> f64 {
        self.across[0] / 2.0 - self.across[1]
    }

    /// Inductance that the return current sees, in henry per mm (Leone).
    fn back(&self) -> f64 {
        let part = |[w, s]: [f64; 2]| {
            let t = self.height.min(w / 2.0);
            let near = 1.0 - 4.0 * (1.0 - 2.0 * t / w) * (s / w).powi(2);
            MU0_MM * t / (PI * w) / near.max(1e-6).sqrt()
        };
        let most = if self.corner[0] < self.across[0] {
            part(self.across).max(part(self.corner))
        } else {
            part(self.across)
        };
        most * if self.is_buried { BETWEEN_PLANES } else { 1.0 }
    }

    /// Share of the signal's voltage that ends up along the board.
    fn imbalance(&self) -> f64 {
        let (a, t) = (self.width.max(0.01), self.height.max(0.01));
        let per_c = |ohm: f64| ohm / (LIGHT * 1e3);
        let track = if a <= t {
            per_c(60.0 * (8.0 * t / a + a / (4.0 * t)).ln())
        } else {
            per_c(120.0 * PI / (a / t + 1.393 + 0.667 * (a / t + 1.444).ln()))
        };
        let back = self.back();
        back / (back + track)
    }
}

/// What a return current has to go around.
#[derive(Debug, Clone)]
struct Obstacle {
    at: Point,
    layer: usize,
    henry: f64,
    text: String,
}

/// A net on the board.
#[derive(Debug, Clone, Default)]
struct Course {
    samples: Vec<Sample>,
    obstacles: Vec<Obstacle>,
    /// Cables on both sides of it.
    is_between: bool,
}

/// Why a net radiates.
#[derive(Debug, Clone, Serialize)]
pub struct Cause {
    pub text: String,
    /// Of its field, from 0 to 1.
    pub share: f64,
    pub at: Point,
    pub layer: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetEmission {
    #[serde(flatten)]
    pub signal: Signal,
    /// Where it comes closest to the limit, in dBµV/m.
    pub level_db: f64,
    pub limit_db: f64,
    pub at_hertz: f64,
    /// How much of the level is due to gaps, the edge of the board and missing planes, in dB.
    pub layout_db: f64,
    pub length_mm: f64,
    pub causes: Vec<Cause>,
}

impl NetEmission {
    #[must_use]
    pub fn over_db(&self) -> f64 {
        self.level_db - self.limit_db
    }

    #[must_use]
    pub fn verdict(&self) -> LoopVerdict {
        verdict_of(self.over_db(), self.layout_db)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Cable {
    pub part: String,
    pub is_on: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmissionFix {
    pub text: String,
    /// None for ferrites on cables, which reach nothing on the board.
    pub proposal: Option<Proposal>,
    pub change: Change,
    /// What becomes of the net it is for.
    pub level_db: f64,
    pub limit_db: f64,
    pub verdict: LoopVerdict,
    pub at: Option<Point>,
    pub layer: usize,
    pub outline: Vec<Vec<Point>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmissionReport {
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    /// The one closest to its limit first.
    pub nets: Vec<NetEmission>,
    /// Nets that sound like clocks, of which nothing says how fast they are.
    pub unknown: Vec<String>,
    pub cables: Vec<Cable>,
    /// Frequency, the most any one net gives, and the limit.
    pub curve: Vec<[f64; 3]>,
    pub fixes: Vec<EmissionFix>,
    pub tried: Vec<String>,
    pub map: Option<FlowMap>,
    pub middle: Option<Point>,
    pub notes: Vec<String>,
}

fn db(volts_per_m: f64) -> f64 {
    20.0 * (volts_per_m.max(1e-15) * 1e6).log10()
}

/// Shape of the strongest beam of a cable (Su and Hubing).
fn beam(hertz: f64) -> f64 {
    2.0 / (LIGHT / (hertz * CABLE_M)).min(2.0).sqrt().sin()
}

/// How well something this long takes current, against one at its resonance.
fn grip(metres: f64, hertz: f64) -> f64 {
    let turns = metres * hertz / LIGHT;
    if turns < 0.25 {
        (2.0 * PI * turns).sin()
    } else {
        1.0
    }
}

/// Field at 3 m, in V/m, for one volt between a cable and a board of this length. Without a length,
/// between two cables.
#[must_use]
pub fn cable_field(hertz: f64, board_m: Option<f64>, extra_ohm: f64) -> f64 {
    let antenna = ANTENNA_OHM / (board_m.map_or(1.0, |m| grip(m, hertz)) * grip(CABLE_M, hertz));
    60.0 / AWAY_M * beam(hertz) / (antenna + extra_ohm)
}

/// Field at 3 m of a loop of one ampere and one square metre (Paul).
fn loop_field(hertz: f64) -> f64 {
    1.316e-14 * hertz * hertz / AWAY_M
}

struct Settings {
    has_cable: bool,
    ferrite_ohm: f64,
    diagonal_m: f64,
}

/// The parts of a field that each place on a track causes.
struct Parts {
    /// By millimetre and share of the voltage, by henry, and by square metre.
    electric: f64,
    magnetic: f64,
    direct: f64,
}

impl Course {
    fn mm(&self) -> f64 {
        self.samples.iter().map(|s| s.mm).sum()
    }

    fn parts(&self, signal: &Signal, hertz: f64, set: &Settings) -> Parts {
        let volts = signal.volts_at(hertz);
        // What is in the way also holds the current back: it can't take more than the signal has.
        let jammed = 2.0 * PI * hertz * self.obstacles.iter().map(|o| o.henry).sum::<f64>();
        let amps = volts / (1.0 / signal.siemens(hertz).max(1e-12)).hypot(jammed);
        let metres = self.mm() / 1e3;
        // A loop longer than a sixth of a wave stops adding up.
        let whole = (LIGHT / hertz / 6.0 / metres.max(1e-9)).min(1.0);
        let direct = amps * loop_field(hertz) * whole;
        if !set.has_cable {
            return Parts {
                electric: 0.0,
                magnetic: 0.0,
                direct,
            };
        }
        let sides = if self.is_between { 2.0 } else { 1.0 };
        let electric =
            volts * cable_field(hertz, Some(metres * sides), set.ferrite_ohm) / self.mm().max(1e-9);
        let board = (!self.is_between).then_some(set.diagonal_m);
        Parts {
            electric,
            magnetic: amps * 2.0 * PI * hertz * cable_field(hertz, board, set.ferrite_ohm),
            direct,
        }
    }

    fn of_sample(s: &Sample, p: &Parts) -> f64 {
        // The plane mirrors the track, so the loop is twice as high.
        s.mm * (s.imbalance() * p.electric
            + s.back() * p.magnetic
            + 2.0 * s.height * 1e-6 * p.direct)
    }

    fn field(&self, signal: &Signal, hertz: f64, set: &Settings) -> f64 {
        let p = self.parts(signal, hertz, set);
        self.samples
            .iter()
            .map(|s| Self::of_sample(s, &p))
            .sum::<f64>()
            + self
                .obstacles
                .iter()
                .map(|o| o.henry * p.magnetic)
                .sum::<f64>()
    }

    fn change(&mut self, kind: ChangeKind, usual_height: f64) {
        match kind {
            ChangeKind::Bridge => self.obstacles.clear(),
            ChangeKind::Inward => {
                for s in &mut self.samples {
                    // A quarter of the width in from either side.
                    s.across[1] = s.across[1].min(s.across[0] / 4.0);
                    s.corner = s.across;
                }
            }
            ChangeKind::Plane => {
                self.obstacles.clear();
                for s in &mut self.samples {
                    s.height = s.height.min(usual_height);
                }
            }
            ChangeKind::Buried => {
                self.obstacles.clear();
                for s in &mut self.samples {
                    s.height = s.height.min(usual_height);
                    s.is_buried = true;
                }
            }
            ChangeKind::Edge | ChangeKind::Ferrite => {}
        }
    }
}

/// A board and what goes on on it.
#[derive(Debug)]
pub struct EmissionStudy {
    layout: BoardLayout,
    standard: Standard,
    signals: Vec<(Signal, Course)>,
    unknown: Vec<String>,
    cables: Vec<Cable>,
    diagonal_m: f64,
    /// From a track to its plane, where there is one.
    usual_height: f64,
    has_plane: bool,
    inner_layer: Option<String>,
    unfilled: bool,
}

/// `SPI_CLK`, `SCK2`, `XTAL_IN`. Words count, so `BLOCK` is no clock.
pub(super) fn sounds_like_a_clock(net: &str) -> bool {
    let name = net.rsplit('/').next().unwrap_or(net).to_ascii_uppercase();
    name.split(|c: char| !c.is_ascii_alphabetic()).any(|w| {
        [
            "CLK", "CLOCK", "SCK", "SCLK", "MCLK", "BCLK", "PCLK", "HCLK", "XCLK", "TCK", "SWCLK",
            "REFCLK", "CLKOUT", "CLKIN", "MCO", "SCL",
        ]
        .contains(&w)
    })
}

/// A connector that a cable is plugged into, and not one for a programmer or a jumper.
fn takes_a_cable(c: &SchematicComponent) -> bool {
    let letters: String = c
        .part
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect();
    let kind = format!("{} {}", c.lib_id, c.value).to_ascii_uppercase();
    let is_connector = kind.contains("CONNECTOR") || ["J", "P", "CN", "CON"].contains(&&*letters);
    let is_inside = [
        "JTAG",
        "SWD",
        "TAG-CONNECT",
        "DEBUG",
        "JUMPER",
        "TESTPOINT",
        "ICSP",
    ]
    .iter()
    .any(|w| kind.contains(w));
    is_fitted(c) && is_connector && !is_inside && !c.is_power_symbol()
}

/// How often a waveform repeats, its swing, and its fastest edge if the run has enough points on it.
pub(super) fn read_wave(x: &[f64], y: &[f64]) -> Option<(f64, f64, Option<f64>)> {
    let m = probio_core::dsp::measure_waveform(x, y).ok()?;
    let hertz = m.freq_hz.filter(|f| *f > 0.0)?;
    if m.vpp < 0.05 {
        return None;
    }
    let (from, to) = (m.min + 0.1 * m.vpp, m.min + 0.9 * m.vpp);
    let mut fastest: Option<(f64, usize)> = None;
    let mut start: Option<(usize, bool)> = None;
    for i in 1..y.len().min(x.len()) {
        let (a, b) = (y[i - 1], y[i]);
        // It leaves one end here, or it turned back.
        if a <= from && b > from {
            start = Some((i - 1, true));
        } else if a >= to && b < to {
            start = Some((i - 1, false));
        }
        if let Some((s, is_up)) = start {
            if (is_up && b >= to) || (!is_up && b <= from) {
                let time = x[i] - x[s];
                if fastest.map_or(true, |f| time < f.0) {
                    fastest = Some((time, i - s));
                }
                start = None;
            }
        }
    }
    // An edge between two points of the run says nothing about how long it takes.
    let edge = fastest.filter(|f| f.1 >= 4).map(|f| f.0);
    Some((hertz, m.vpp, edge))
}

/// The signals of a schematic: from the last run, its converters, its crystals and the user.
#[must_use]
pub fn signals_of(
    doc: &SchematicDocument,
    plot: Option<&PlotData>,
    given: &BTreeMap<String, GivenSignal>,
) -> (Vec<Signal>, Vec<String>) {
    let quiet: BTreeSet<u32> = supplies(doc);
    let stages = stages(doc);
    let plot = plot.filter(|p| p.x_unit == Unit::Second && !p.is_complex);
    let mut found: Vec<Signal> = Vec::new();
    let mut unknown = Vec::new();
    for net in &doc.nets {
        let id = net.id.0;
        if quiet.contains(&id) {
            continue;
        }
        let parts: Vec<&SchematicComponent> = net
            .pins
            .iter()
            .filter_map(|p| doc.pins.get(p.0 as usize))
            .filter_map(|p| doc.components.get(p.component.0 as usize))
            .filter(|c| is_fitted(c) && !c.is_power_symbol())
            .collect();
        let has =
            |class: ComponentClass| parts.iter().any(|c| ComponentClass::classify(c) == class);
        let stage = stages.iter().find(|s| s.switch.0 == id);
        let wave = plot
            .and_then(|p| {
                let y = p.find_trace(&net.name)?.values.as_real();
                read_wave(&p.x, &y)
            })
            // Switching noise on a level is not a signal of its own.
            .filter(|w| w.1 > 0.2);
        let crystal = parts
            .iter()
            .filter(|c| {
                let lib = c.lib_id.to_ascii_uppercase();
                lib.contains("CRYSTAL") || lib.contains("OSCILLATOR")
            })
            .find_map(|c| megahertz(&c.value));
        let said = given.get(&net.name).copied().unwrap_or_default();
        let origin = if said.hertz.is_some() {
            Origin::Given
        } else if wave.is_some() {
            Origin::Simulated
        } else if stage.is_some() {
            Origin::Converter
        } else if crystal.is_some() {
            Origin::Crystal
        } else {
            if sounds_like_a_clock(&net.name) && parts.len() > 1 {
                unknown.push(net.name.clone());
            }
            continue;
        };
        let mut assumed = Vec::new();
        let mut or_guess = |known: Option<f64>, guess: f64, what: &'static str| {
            known.filter(|v| *v > 0.0).unwrap_or_else(|| {
                assumed.push(what);
                guess
            })
        };
        let hertz = or_guess(
            said.hertz.or(wave.map(|w| w.0)).or(crystal),
            USUAL_SWITCHING_HZ,
            "frequency",
        );
        let volts = or_guess(
            said.volts
                .or(wave.map(|w| w.1))
                .or_else(|| stage.and_then(|s| rail_volts(doc, s))),
            if stage.is_some() { 12.0 } else { USUAL_LOGIC_V },
            "voltage",
        );
        let usual = if origin == Origin::Crystal {
            // It is nearly a sine.
            0.3 / hertz
        } else if let Some(s) = stage {
            let is_transistor = doc.components.iter().any(|c| {
                c.part == s.upper && ComponentClass::classify(c) == ComponentClass::Mosfet
            });
            USUAL_EDGE_S[if is_transistor { 2 } else { 1 }]
        } else {
            USUAL_EDGE_S[0]
        };
        let edge_s = or_guess(
            said.edge_s.or(wave.and_then(|w| w.2)),
            usual.min(0.4 / hertz),
            "edge",
        );
        let farad = if stage.is_some() {
            // Its large currents flow in the loop of the switches, which has a tool of its own.
            0.0
        } else if has(ComponentClass::Mosfet) {
            GATE_F
        } else {
            INPUT_F * f64::from(u32::try_from(parts.len().max(2) - 1).unwrap_or(1))
        };
        found.push(Signal {
            net: net.name.clone(),
            volts,
            hertz,
            edge_s,
            origin,
            assumed,
            farad,
            net_id: id,
        });
    }
    (found, unknown)
}

/// `8MHz`, `32.768k`, `25M`.
fn megahertz(value: &str) -> Option<f64> {
    let text = value.split([' ', '/', ',']).next()?;
    let text = text
        .trim_end_matches(['z', 'Z'])
        .trim_end_matches(['h', 'H']);
    let scale = match text.chars().last()? {
        'M' | 'm' => 1e6,
        'k' | 'K' => 1e3,
        _ => return None,
    };
    let number: f64 = text[..text.len() - 1].trim().parse().ok()?;
    (number > 0.0).then_some(number * scale)
}

/// Ground and the supplies.
pub(super) fn supplies(doc: &SchematicDocument) -> BTreeSet<u32> {
    let grounds = doc.nets.iter().filter(|n| n.is_ground).map(|n| n.id.0);
    let named = crate::supply_names::named_supplies(doc);
    grounds.chain(named.into_iter().map(|s| s.0 .0)).collect()
}

impl EmissionStudy {
    /// # Errors
    /// If the board has no copper to judge, or a figure makes no sense.
    pub fn new(
        doc: &SchematicDocument,
        copper: &BoardCopper,
        plot: Option<&PlotData>,
        question: &EmissionQuestion,
    ) -> Result<Self, String> {
        let found = signals_of(doc, plot, &question.signals);
        Self::with_signals(doc, copper, found, question)
    }

    /// With the signals that [`signals_of`] found, and the nets that may be some.
    ///
    /// # Errors
    /// As for [`Self::new`].
    pub fn with_signals(
        doc: &SchematicDocument,
        copper: &BoardCopper,
        (signals, unknown): (Vec<Signal>, Vec<String>),
        question: &EmissionQuestion,
    ) -> Result<Self, String> {
        for (net, g) in &question.signals {
            if [g.hertz, g.volts, g.edge_s]
                .iter()
                .flatten()
                .any(|v| !(v.is_finite() && *v > 0.0))
            {
                return Err(format!("The figures of {net} must be above zero"));
            }
            if !doc.nets.iter().any(|n| n.name == *net) {
                return Err(format!("There is no net called {net}"));
            }
        }
        let layout = &copper.layout;
        let [low, high] = extent(layout).ok_or("The board is empty")?;
        let on_board = nets_on_board(doc, layout);
        let quiet_ids = supplies(doc);
        let board_nets = |ids: &mut dyn Iterator<Item = u32>| -> Vec<usize> {
            ids.filter_map(|id| on_board.get(&id).copied()).collect()
        };
        let quiet = board_nets(&mut quiet_ids.iter().copied());
        let ground = board_nets(&mut doc.nets.iter().filter(|n| n.is_ground).map(|n| n.id.0));
        let planes = Planes::draw(layout, &quiet, &ground).ok_or("The board is empty")?;

        let mut cables: Vec<Cable> = Vec::new();
        for c in doc.components.iter().filter(|c| takes_a_cable(c)) {
            if !cables.iter().any(|k| k.part == c.part) && middle_of(layout, &c.part).is_some() {
                let is_on = question
                    .cables
                    .as_ref()
                    .map_or(true, |on| on.contains(&c.part));
                cables.push(Cable {
                    part: c.part.clone(),
                    is_on,
                });
            }
        }
        let sockets: Vec<Point> = cables
            .iter()
            .filter(|c| c.is_on)
            .filter_map(|c| middle_of(layout, &c.part))
            .collect();

        let hops = Hops::new(layout, &quiet);
        let signals: Vec<(Signal, Course)> = signals
            .into_iter()
            .filter_map(|s| {
                let net = *on_board.get(&s.net_id)?;
                let mut course = course_of(layout, &planes, &hops, net);
                if course.samples.is_empty() {
                    return None;
                }
                let at = middle_of_course(&course);
                course.is_between = sockets.iter().any(|a| {
                    sockets.iter().any(|b| {
                        (a[0] - at[0]) * (b[0] - at[0]) + (a[1] - at[1]) * (b[1] - at[1]) < 0.0
                    })
                });
                Some((s, course))
            })
            .collect();
        // The least distance from an outer layer to a plane.
        let has_layer = |k: usize| {
            layout
                .fills
                .iter()
                .any(|f| f.layer == k && quiet.contains(&f.net))
        };
        let depth = |k: usize| layout.layers[k].depth_mm;
        let n = layout.layers.len();
        let mut usual_height = f64::INFINITY;
        for k in 0..n {
            for j in (0..n).filter(|&j| j != k && has_layer(j)) {
                usual_height = usual_height.min((depth(j) - depth(k)).abs());
            }
        }
        let has_plane = usual_height.is_finite();
        if !has_plane {
            // What a pour on the other side would give.
            usual_height = if n > 1 {
                (depth(1) - depth(0)).abs()
            } else {
                0.2
            };
        }
        let inner_layer = (1..n.saturating_sub(1))
            .find(|&k| (0..k).any(has_layer) && (k + 1..n).any(has_layer))
            .map(|k| layout.layers[k].name.clone());
        Ok(Self {
            layout: layout.clone(),
            standard: question.standard.unwrap_or_default(),
            signals,
            unknown,
            cables,
            diagonal_m: distance(low, high) / 1e3,
            usual_height,
            has_plane,
            inner_layer,
            unfilled: layout.unfilled.iter().any(|n| quiet.contains(n)),
        })
    }

    fn settings(&self, tried: &[Change]) -> Settings {
        Settings {
            has_cable: self.cables.iter().any(|c| c.is_on),
            ferrite_ohm: if tried.iter().any(|c| c.kind == ChangeKind::Ferrite) {
                FERRITE_OHM
            } else {
                0.0
            },
            diagonal_m: self.diagonal_m,
        }
    }

    /// A net with changes made to it.
    fn changed(&self, i: usize, tried: &[Change]) -> (Signal, Course) {
        let (mut signal, mut course) = self.signals[i].clone();
        for c in tried.iter().filter(|c| c.net == signal.net) {
            if let (ChangeKind::Edge, Some(edge)) = (c.kind, c.edge_s) {
                signal.edge_s = signal.edge_s.max(edge);
                signal.assumed.retain(|a| *a != "edge");
            }
            course.change(c.kind, self.usual_height);
        }
        (signal, course)
    }

    /// Where a net comes closest to the limit: frequency and level.
    fn worst(&self, signal: &Signal, course: &Course, set: &Settings) -> Option<(f64, f64)> {
        signal
            .harmonics()
            .into_iter()
            .map(|f| (f, db(course.field(signal, f, set))))
            .max_by(|a, b| {
                (a.1 - self.standard.limit(a.0)).total_cmp(&(b.1 - self.standard.limit(b.0)))
            })
    }

    /// How much more a net gives than on a sound track, against the limit.
    fn layout_db(&self, signal: &Signal, course: &Course, set: &Settings, over_db: f64) -> f64 {
        let mut sound = course.clone();
        for kind in [ChangeKind::Bridge, ChangeKind::Inward, ChangeKind::Plane] {
            sound.change(kind, self.usual_height);
        }
        self.worst(signal, &sound, set)
            .map_or(0.0, |(f, l)| over_db - (l - self.standard.limit(f)))
            .max(0.0)
    }

    /// The answer with some changes made.
    #[must_use]
    pub fn report(&self, tried: &[Change]) -> EmissionReport {
        let set = self.settings(tried);
        let mut nets: Vec<(NetEmission, Signal, Course)> = (0..self.signals.len())
            .filter_map(|i| {
                let (signal, course) = self.changed(i, tried);
                let (at_hertz, level_db) = self.worst(&signal, &course, &set)?;
                let limit_db = self.standard.limit(at_hertz);
                let one = NetEmission {
                    level_db,
                    limit_db,
                    layout_db: self.layout_db(&signal, &course, &set, level_db - limit_db),
                    at_hertz,
                    length_mm: course.mm(),
                    causes: self.causes(&signal, &course, at_hertz, &set),
                    signal: signal.clone(),
                };
                Some((one, signal, course))
            })
            .collect();
        nets.sort_by(|a, b| b.0.over_db().total_cmp(&a.0.over_db()));
        let curve = self.curve(&nets, &set);
        let map = nets.first().map(|_| self.map(&nets, &set));
        let fixes = nets
            .first()
            .map_or_else(Vec::new, |(one, _, _)| self.fixes(one, tried));
        let nets: Vec<NetEmission> = nets.into_iter().map(|n| n.0).collect();
        let (verdict, headline, because, todo) = self.words(&nets, &fixes, &set);
        EmissionReport {
            verdict,
            headline,
            because,
            todo,
            middle: nets.first().and_then(|n| n.causes.first()).map(|c| c.at),
            nets,
            unknown: self.unknown.clone(),
            cables: self.cables.clone(),
            curve,
            fixes,
            tried: tried.iter().map(|c| self.describe(c)).collect(),
            map,
            notes: self.notes(&set),
        }
    }

    fn curve(&self, nets: &[(NetEmission, Signal, Course)], set: &Settings) -> Vec<[f64; 3]> {
        let steps = 160_u32;
        let [from, to] = RANGE_HZ;
        (0..=steps)
            .map(|i| {
                let f = from * (to / from).powf(f64::from(i) / f64::from(steps));
                let most = nets
                    .iter()
                    .filter(|(_, s, _)| s.hertz <= f)
                    .map(|(_, s, c)| db(c.field(s, f, set)))
                    .fold(-60.0, f64::max);
                [f, most, self.standard.limit(f)]
            })
            .collect()
    }

    /// Reasons, the largest first. Their shares add up to one.
    fn causes(&self, signal: &Signal, course: &Course, hertz: f64, set: &Settings) -> Vec<Cause> {
        let p = course.parts(signal, hertz, set);
        let all = course.field(signal, hertz, set).max(1e-30);
        // Which reason a place counts for: no plane near it, the edge of the board, or neither.
        let mut groups: [(f64, f64, Option<&Sample>, f64); 3] = [(0.0, 0.0, None, 0.0); 3];
        for s in &course.samples {
            let e = Course::of_sample(s, &p);
            let kind = if s.height > 3.0 * self.usual_height.max(0.1) {
                0
            } else if s.to_edge() < 3.0_f64.min(s.across[0] / 8.0) {
                1
            } else {
                2
            };
            let g = &mut groups[kind];
            g.0 += e;
            g.1 += s.mm;
            if e / s.mm.max(1e-9) > g.3 {
                g.3 = e / s.mm.max(1e-9);
                g.2 = Some(s);
            }
        }
        let mut out: Vec<Cause> = Vec::new();
        for (kind, (e, mm, place, _)) in groups.into_iter().enumerate() {
            let Some(s) = place else { continue };
            let text = match kind {
                0 => format!("{mm:.0} mm have no plane under them"),
                1 => format!("{mm:.0} mm run along the edge of the board"),
                _ => format!("{mm:.0} mm over a plane"),
            };
            out.push(Cause {
                text,
                share: e / all,
                at: s.at,
                layer: s.layer,
            });
        }
        out.extend(course.obstacles.iter().map(|o| Cause {
            text: o.text.clone(),
            share: o.henry * p.magnetic / all,
            at: o.at,
            layer: o.layer,
        }));
        out.retain(|c| c.share >= 0.005);
        out.sort_by(|a, b| b.share.total_cmp(&a.share));
        out
    }

    /// Where on the board the field of the nets comes from, each at its worst frequency.
    fn map(&self, nets: &[(NetEmission, Signal, Course)], set: &Settings) -> FlowMap {
        let mut places = Vec::new();
        for (one, signal, course) in nets.iter().take(12) {
            let p = course.parts(signal, one.at_hertz, set);
            // Against the limit there, so that nets can be compared.
            let scale = 1e6 / 10_f64.powf(one.limit_db / 20.0);
            places.extend(course.samples.iter().map(|s| {
                let e = Course::of_sample(s, &p) / s.mm.max(1e-9) * scale;
                (s.layer, s.at, (s.width / 2.0).max(0.4), e)
            }));
            places.extend(
                course
                    .obstacles
                    .iter()
                    .map(|o| (o.layer, o.at, 1.2, o.henry * p.magnetic / 2.0 * scale)),
            );
        }
        FlowMap::of_places(&self.layout, &places)
    }

    fn describe(&self, c: &Change) -> String {
        let net = &c.net;
        match c.kind {
            ChangeKind::Edge => format!(
                "Slow the edges of {net} to {}",
                nanoseconds(c.edge_s.unwrap_or(0.0))
            ),
            ChangeKind::Bridge => format!("Add a return path for {net}"),
            ChangeKind::Inward => format!("Move {net} away from the edge of the board"),
            ChangeKind::Plane => format!("Add ground under all of {net}"),
            ChangeKind::Buried => format!(
                "Route {net} on {}, between two planes",
                self.inner_layer.as_deref().unwrap_or("an inner layer")
            ),
            ChangeKind::Ferrite => "Put ferrites on the cables".to_string(),
        }
    }

    /// Changes that help the worst net, the best first.
    fn fixes(&self, worst: &NetEmission, tried: &[Change]) -> Vec<EmissionFix> {
        if worst.over_db() < -SPARE_DB {
            return Vec::new();
        }
        let net = &worst.signal.net;
        let Some(i) = self.signals.iter().position(|s| s.0.net == *net) else {
            return Vec::new();
        };
        let of = |kind: ChangeKind, edge_s: Option<f64>| Change {
            kind,
            net: if kind == ChangeKind::Ferrite {
                String::new()
            } else {
                net.clone()
            },
            edge_s,
        };
        let mut options = vec![
            of(ChangeKind::Bridge, None),
            of(ChangeKind::Inward, None),
            of(ChangeKind::Plane, None),
        ];
        // A switch node needs its wide copper next to the switches.
        if self.inner_layer.is_some() && worst.signal.origin != Origin::Converter {
            options.push(of(ChangeKind::Buried, None));
        }
        if self.cables.iter().any(|c| c.is_on) {
            options.push(of(ChangeKind::Ferrite, None));
        }
        // The fastest of the usual steps that does, and no slower than the signal stands.
        let most = 0.2 / worst.signal.hertz;
        let level = |c: &Change| {
            let mut all = tried.to_vec();
            all.push(c.clone());
            let (signal, course) = self.changed(i, &all);
            let set = self.settings(&all);
            let (f, level) = self.worst(&signal, &course, &set)?;
            let limit = self.standard.limit(f);
            let layout = self.layout_db(&signal, &course, &set, level - limit);
            Some((level, limit, verdict_of(level - limit, layout)))
        };
        let slower: Vec<Change> = [2.0, 3.0, 5.0, 10.0, 20.0, 50.0, 100.0]
            .map(|ns| ns * 1e-9)
            .into_iter()
            .filter(|e| *e > worst.signal.edge_s * 1.3 && *e <= most)
            .map(|e| of(ChangeKind::Edge, Some(e)))
            .collect();
        let enough = slower
            .iter()
            .find(|c| level(c).is_some_and(|l| l.2 == LoopVerdict::Good));
        options.extend(enough.or(slower.last()).cloned());
        let mut out: Vec<EmissionFix> = options
            .into_iter()
            .filter_map(|change| {
                let (level_db, limit_db, verdict) = level(&change)?;
                if worst.over_db() - (level_db - limit_db) < 1.0 {
                    return None;
                }
                let (outline, layer, at) = self.place_of(&change, i, tried);
                Some(EmissionFix {
                    text: self.describe(&change),
                    proposal: change.proposal(),
                    change,
                    level_db,
                    limit_db,
                    verdict,
                    at,
                    layer,
                    outline,
                })
            })
            .collect();
        out.sort_by(|a, b| (a.level_db - a.limit_db).total_cmp(&(b.level_db - b.limit_db)));
        out
    }

    /// What to outline on the board for a change.
    fn place_of(
        &self,
        change: &Change,
        i: usize,
        tried: &[Change],
    ) -> (Vec<Vec<Point>>, usize, Option<Point>) {
        let (_, course) = self.changed(i, tried);
        let square = |p: Point, r: f64| {
            vec![
                [p[0] - r, p[1] - r],
                [p[0] + r, p[1] - r],
                [p[0] + r, p[1] + r],
                [p[0] - r, p[1] + r],
            ]
        };
        let along = |keep: &dyn Fn(&Sample) -> bool| -> Vec<&Sample> {
            course.samples.iter().filter(|s| keep(s)).collect()
        };
        let places: Vec<(Point, usize, f64)> = match change.kind {
            ChangeKind::Bridge => course
                .obstacles
                .iter()
                .map(|o| (o.at, o.layer, 1.5))
                .collect(),
            ChangeKind::Inward => along(&|s| s.across[1] > s.across[0] / 4.0)
                .into_iter()
                .map(|s| (s.at, s.layer, s.width / 2.0 + 0.3))
                .collect(),
            ChangeKind::Plane => along(&|s| s.height > 1.5 * self.usual_height)
                .into_iter()
                .map(|s| (s.at, s.layer, s.width / 2.0 + 0.5))
                .collect(),
            _ => Vec::new(),
        };
        // On the layer that has most of them.
        let mut by_layer: BTreeMap<usize, usize> = BTreeMap::new();
        for p in &places {
            *by_layer.entry(p.1).or_default() += 1;
        }
        let layer = by_layer
            .into_iter()
            .max_by_key(|l| l.1)
            .or_else(|| course.samples.first().map(|s| (s.layer, 0)))
            .map_or(0, |l| l.0);
        let outline: Vec<Vec<Point>> = places
            .iter()
            .filter(|p| p.1 == layer)
            .map(|p| square(p.0, p.2))
            .collect();
        let at = places
            .iter()
            .find(|p| p.1 == layer)
            .map(|p| p.0)
            .or_else(|| course.samples.first().map(|s| s.at));
        (outline, layer, at)
    }

    fn words(
        &self,
        nets: &[NetEmission],
        fixes: &[EmissionFix],
        set: &Settings,
    ) -> (LoopVerdict, String, String, String) {
        let unknown = if self.unknown.is_empty() {
            String::new()
        } else {
            format!(
                "{} appear{} to be a clock. Enter the frequency.",
                list(&self.unknown),
                if self.unknown.len() == 1 { "s" } else { "" }
            )
        };
        let Some(worst) = nets.first() else {
            return (
                LoopVerdict::Open,
                "No signal known".into(),
                "The simulation has no repeating signal, and the schematic has no converter or crystal with tracks on the board.".into(),
                if unknown.is_empty() {
                    "Run a transient simulation, or enter the frequency of a net.".into()
                } else {
                    unknown
                },
            );
        };
        let over = worst.over_db();
        let name = &worst.signal.net;
        let verdict = worst.verdict();
        let headline = match verdict {
            LoopVerdict::Good => "Nothing stands out".to_string(),
            LoopVerdict::Risky if over < 0.0 => format!("{name} may approach the limit"),
            LoopVerdict::Risky => format!("{name} could exceed the limit"),
            _ => format!("{name} is likely to exceed the limit"),
        };
        let against = if over >= 0.0 {
            format!("{over:.0} dB over")
        } else {
            format!("{:.0} dB under", -over)
        };
        let mut because = format!(
            "At {} the upper bound at 3 m is {:.0} dBµV/m, {against} {}.",
            megahertz_text(worst.at_hertz),
            worst.level_db,
            self.standard.name()
        );
        if verdict == LoopVerdict::Good {
            because = format!("{name} comes closest. {because}");
        } else if worst.layout_db < 1.0 {
            because.push_str(" The layout is near optimum. The signal and the cables dominate.");
        } else if worst.layout_db < FAULT_DB {
            let _ = write!(
                because,
                " The layout adds only {:.0} dB. The signal and the cables dominate.",
                worst.layout_db
            );
        } else if let Some(c) = worst.causes.first() {
            let _ = write!(
                because,
                " {:.0} % comes from this: {}.",
                c.share * 100.0,
                c.text
            );
        }
        if !set.has_cable {
            because.push_str(" No cable is included. Cables are usually the dominant radiator.");
        }
        let todo = match fixes.first() {
            Some(f) if f.verdict == LoopVerdict::Good => {
                format!("This would do: {}.", small(&f.text))
            }
            Some(f) => format!("What helps most: {}.", small(&f.text)),
            None => unknown,
        };
        (verdict, headline, because, todo)
    }

    fn notes(&self, set: &Settings) -> Vec<String> {
        let mut out = vec![
            "This is an upper bound for the mechanisms included: cables driven by the signal voltage and by its return current, and the signal loop. It does not replace a chamber test. Not included: switching regulator loops, supply noise, crosstalk into cables and enclosure slots.".to_string(),
        ];
        if set.has_cable {
            out.push("Cables are assumed 1 m long, unshielded and unfiltered.".into());
        }
        if self.unfilled {
            out.push("Zones on this board are not filled. Fill them in KiCad (B) and save. Unfilled planes are not included.".into());
        }
        if !self.has_plane {
            out.push("This board has no ground or supply plane.".into());
        }
        if self.signals.iter().any(|s| !s.0.assumed.is_empty()) {
            out.push("Unknown rise times are assumed to be those of a fast part. Enter the datasheet value for a tighter bound.".into());
        }
        out
    }
}

pub(super) fn list(all: &[String]) -> String {
    match all {
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
        [] => String::new(),
    }
}

fn nanoseconds(s: f64) -> String {
    format!("{:.0} ns", s * 1e9)
}

fn megahertz_text(f: f64) -> String {
    format!("{:.0} MHz", f / 1e6)
}

/// With a small first letter.
fn small(text: &str) -> String {
    let mut c = text.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_lowercase().chain(c).collect())
}

fn verdict_of(over_db: f64, layout_db: f64) -> LoopVerdict {
    if over_db < -SPARE_DB {
        LoopVerdict::Good
    } else if over_db >= 0.0 && layout_db >= FAULT_DB {
        LoopVerdict::Bad
    } else {
        LoopVerdict::Risky
    }
}

/// Which net on the board each net of the schematic is.
pub(crate) fn nets_on_board(doc: &SchematicDocument, layout: &BoardLayout) -> BTreeMap<u32, usize> {
    let mut out: BTreeMap<u32, usize> = BTreeMap::new();
    for (id, terminals) in places(doc, layout) {
        let mut votes: BTreeMap<usize, usize> = BTreeMap::new();
        for net in terminals
            .iter()
            .flat_map(|t| &t.pads)
            .filter_map(|&p| layout.pads[p].net)
        {
            *votes.entry(net).or_default() += 1;
        }
        if let Some((net, _)) = votes.into_iter().max_by_key(|v| v.1) {
            out.insert(id, net);
        }
    }
    // A plane may have no pad of a part that both know.
    for net in &doc.nets {
        let is_same =
            |name: &String| name.trim_start_matches('/') == net.name.trim_start_matches('/');
        if let Some(found) = layout.nets.iter().position(is_same) {
            out.entry(net.id.0).or_insert(found);
        }
    }
    out
}

fn middle_of(layout: &BoardLayout, part: &str) -> Option<Point> {
    let pads: Vec<Point> = layout
        .pads
        .iter()
        .filter(|p| p.reference == part)
        .map(|p| p.at)
        .collect();
    average(&pads)
}

fn average(points: &[Point]) -> Option<Point> {
    let n = f64::from(u32::try_from(points.len()).ok()?);
    (n > 0.0).then(|| [0, 1].map(|k| points.iter().map(|p| p[k]).sum::<f64>() / n))
}

fn middle_of_course(c: &Course) -> Point {
    let all = c.mm().max(1e-9);
    [0, 1].map(|k| c.samples.iter().map(|s| s.at[k] * s.mm).sum::<f64>() / all)
}

/// Where a return current can change planes.
struct Hops<'a> {
    layout: &'a BoardLayout,
    /// Middle of each part with pads on two quiet nets, and those nets.
    capacitors: Vec<(Point, usize, usize)>,
}

impl<'a> Hops<'a> {
    fn new(layout: &'a BoardLayout, quiet: &[usize]) -> Self {
        let mut parts: BTreeMap<&str, Vec<(usize, Point)>> = BTreeMap::new();
        for p in &layout.pads {
            if let Some(net) = p.net {
                parts.entry(&p.reference).or_default().push((net, p.at));
            }
        }
        let capacitors = parts
            .values()
            .filter_map(|pads| match pads[..] {
                [(a, p), (b, q)] if a != b && quiet.contains(&a) && quiet.contains(&b) => {
                    Some(([(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0], a, b))
                }
                _ => None,
            })
            .collect();
        Self { layout, capacitors }
    }

    /// Inductance of changing from one plane to another near a point, and what is there.
    fn between(&self, a: Plane, b: Plane, at: Point) -> (f64, f64) {
        let deep = (self.layout.layers[a.layer].depth_mm - self.layout.layers[b.layer].depth_mm)
            .abs()
            .max(0.1);
        let nearest = |all: &mut dyn Iterator<Item = Point>| {
            all.map(|p| distance(p, at)).fold(LOST_MM, f64::min)
        };
        let (away, own) = if a.net == b.net {
            let joins =
                |(lo, hi): (usize, usize)| lo <= a.layer.min(b.layer) && a.layer.max(b.layer) <= hi;
            let vias = self
                .layout
                .vias
                .iter()
                .filter(|v| v.net == a.net && joins(v.layers))
                .map(|v| v.at);
            let holes = self
                .layout
                .pads
                .iter()
                .filter(|p| p.net == Some(a.net) && p.hole > 0.0)
                .map(|p| p.at);
            (nearest(&mut vias.chain(holes)), 0.0)
        } else {
            let caps = self
                .capacitors
                .iter()
                .filter(|c| (c.1, c.2) == (a.net, b.net) || (c.1, c.2) == (b.net, a.net))
                .map(|c| c.0);
            (nearest(&mut caps.into_iter()), HOP_H)
        };
        // Two vias side by side.
        let pair = MU0_MM / PI * deep * (away.max(0.5) / 0.15).ln();
        (pair + own, away)
    }
}

/// Every place of a net on the board, and what is in the way of its return current.
fn course_of(layout: &BoardLayout, planes: &Planes, hops: &Hops, net: usize) -> Course {
    let mut course = Course::default();
    let edges: Vec<(Point, Point)> = layout
        .edges
        .iter()
        .flat_map(|e| e.windows(2).map(|w| (w[0], w[1])))
        .collect();
    let bounds = extent(layout).unwrap_or([[0.0; 2], [1.0; 2]]);
    for chain in chains(layout, net) {
        let mut here: Vec<Sample> = Vec::new();
        for (from, to, width, layer) in chain {
            let long = distance(from, to);
            let n = u32::try_from(count((long / STEP_MM).ceil()).max(1)).unwrap_or(1);
            if long < 1e-6 {
                continue;
            }
            let along = [(to[0] - from[0]) / long, (to[1] - from[1]) / long];
            for i in 0..n {
                let k = (f64::from(i) + 0.5) / f64::from(n);
                let at = [
                    from[0] + k * (to[0] - from[0]),
                    from[1] + k * (to[1] - from[1]),
                ];
                here.push(sample(
                    layout,
                    planes,
                    &edges,
                    bounds,
                    at,
                    along,
                    layer,
                    long / f64::from(n),
                    width,
                ));
            }
        }
        gaps(planes, hops, &here, &mut course.obstacles);
        course.samples.append(&mut here);
    }
    // Zones of the net, as pieces of a very wide track.
    for f in layout.fills.iter().filter(|f| f.net == net) {
        let mut inside = Vec::new();
        let [low, high] = bounds;
        let (pitch, columns, rows) = (
            1.0,
            count(high[0] - low[0]) + 1,
            count(high[1] - low[1]) + 1,
        );
        super::grid::spans(&f.outline, low, pitch, columns, rows, |row, run| {
            for x in run {
                let middle = |n: usize| f64::from(u32::try_from(n).unwrap_or(0)) + 0.5;
                inside.push([low[0] + middle(x) * pitch, low[1] + middle(row) * pitch]);
            }
        });
        let n = f64::from(u32::try_from(inside.len()).unwrap_or(0));
        if n < 1.0 {
            continue;
        }
        let area = n * pitch * pitch;
        let reach = |k: usize| {
            let ends = inside
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |m, p| {
                    (m.0.min(p[k]), m.1.max(p[k]))
                });
            ends.1 - ends.0 + pitch
        };
        let (w, h) = (reach(0), reach(1));
        let long = w.max(h);
        let along = if w > h { [1.0, 0.0] } else { [0.0, 1.0] };
        for at in inside {
            course.samples.push(sample(
                layout,
                planes,
                &edges,
                bounds,
                at,
                along,
                f.layer,
                long / n,
                area / long,
            ));
        }
    }
    changes_of_layer(layout, hops, net, &mut course);
    course
}

/// Tracks of a net on one layer that follow each other, each as from, to, width and layer.
fn chains(layout: &BoardLayout, net: usize) -> Vec<Vec<(Point, Point, f64, usize)>> {
    let mine: Vec<_> = layout.tracks.iter().filter(|t| t.net == net).collect();
    let near = |a: Point, b: Point| distance(a, b) < 1e-3;
    let mut used = vec![false; mine.len()];
    let mut out = Vec::new();
    for first in 0..mine.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let t = mine[first];
        let mut chain = std::collections::VecDeque::from([(t.from, t.to, t.width, t.layer)]);
        for is_forward in [true, false] {
            loop {
                let end = if is_forward {
                    chain.back().map_or(t.to, |c| c.1)
                } else {
                    chain.front().map_or(t.from, |c| c.0)
                };
                let next = (0..mine.len()).find(|&i| {
                    !used[i]
                        && mine[i].layer == t.layer
                        && (near(mine[i].from, end) || near(mine[i].to, end))
                });
                let Some(i) = next else { break };
                used[i] = true;
                let n = mine[i];
                let far = if near(n.from, end) { n.to } else { n.from };
                if is_forward {
                    chain.push_back((end, far, n.width, n.layer));
                } else {
                    chain.push_front((far, end, n.width, n.layer));
                }
            }
        }
        out.push(chain.into());
    }
    out
}

/// How far the edge of the board is from a point, that way.
fn to_edge(edges: &[(Point, Point)], [low, high]: [Point; 2], p: Point, d: Point) -> f64 {
    let mut least = f64::INFINITY;
    for (a, b) in edges {
        let e = [b[0] - a[0], b[1] - a[1]];
        let cross = d[0] * e[1] - d[1] * e[0];
        if cross.abs() < 1e-12 {
            continue;
        }
        let r = [a[0] - p[0], a[1] - p[1]];
        let far = (r[0] * e[1] - r[1] * e[0]) / cross;
        let on = (r[0] * d[1] - r[1] * d[0]) / cross;
        if far > 0.0 && (0.0..=1.0).contains(&on) {
            least = least.min(far);
        }
    }
    if least.is_finite() {
        return least;
    }
    // Without an edge, the box around everything.
    (0..2)
        .filter(|&k| d[k].abs() > 1e-9)
        .map(|k| {
            (if d[k] > 0.0 {
                high[k] - p[k]
            } else {
                low[k] - p[k]
            }) / d[k]
        })
        .fold(f64::INFINITY, f64::min)
        .max(0.1)
}

#[allow(clippy::too_many_arguments)]
fn sample(
    layout: &BoardLayout,
    planes: &Planes,
    edges: &[(Point, Point)],
    bounds: [Point; 2],
    at: Point,
    along: Point,
    layer: usize,
    mm: f64,
    width: f64,
) -> Sample {
    let cell = planes.cell(at);
    let depth = |k: usize| layout.layers.get(k).map_or(0.0, |l| l.depth_mm);
    let mut best: Option<(f64, Option<Plane>)> = None;
    let (mut above, mut below) = (false, false);
    for k in 0..layout.layers.len() {
        let Some(side) = planes.sideways(k, cell) else {
            continue;
        };
        let is_covered = side < 1.5 * planes.pitch;
        let far = if k == layer {
            // Beside it, from middle to middle.
            side.max(planes.pitch) + width / 2.0
        } else {
            above |= is_covered && k < layer;
            below |= is_covered && k > layer;
            let side = if is_covered { 0.0 } else { side };
            side.hypot(depth(k) - depth(layer))
        };
        if best.as_ref().map_or(true, |b| far < b.0) {
            let under = (is_covered && k != layer)
                .then(|| planes.net(k, cell))
                .flatten()
                .map(|net| Plane { layer: k, net });
            best = Some((far, under));
        }
    }
    let across = [-along[1], along[0]];
    let back = |d: Point| [-d[0], -d[1]];
    let ways =
        [across, back(across), along, back(along)].map(|d| to_edge(edges, bounds, at, d).max(0.05));
    let pair = |a: f64, b: f64| [a + b, (a - b).abs() / 2.0];
    let across = pair(ways[0], ways[1]);
    let (height, reference) = best.unwrap_or((across[0] / 2.0, None));
    Sample {
        at,
        layer,
        mm,
        width,
        height: height.clamp(0.01, across[0] / 2.0),
        reference,
        is_buried: above && below,
        across,
        corner: pair(ways[0].min(ways[1]), ways[2].min(ways[3])),
    }
}

/// Gaps in the plane under a track, and changes from one plane to another.
fn gaps(planes: &Planes, hops: &Hops, track: &[Sample], out: &mut Vec<Obstacle>) {
    let mut last: Option<usize> = None;
    for (i, s) in track.iter().enumerate() {
        let Some(now) = s.reference else { continue };
        if let Some(j) = last {
            let was = track[j].reference.unwrap_or(now);
            let middle = &track[(i + j) / 2];
            if was == now && i > j + 1 {
                let straight = distance(track[j].at, s.at);
                let way = planes.way(now, track[j].at, s.at);
                let more = way.unwrap_or(LOST_MM) - straight;
                if more > 2.0 {
                    out.push(Obstacle {
                        at: middle.at,
                        layer: middle.layer,
                        henry: more / 2.0 * SLOT_H_PER_MM,
                        text: way.map_or_else(
                            || "it crosses a gap with no return path".to_string(),
                            |w| format!("it crosses a gap in the plane, and its return current detours {w:.0} mm"),
                        ),
                    });
                }
            } else if was != now {
                out.push(hop(hops, was, now, middle.at, middle.layer));
            }
        }
        last = Some(i);
    }
}

fn hop(hops: &Hops, a: Plane, b: Plane, at: Point, layer: usize) -> Obstacle {
    let (henry, away) = hops.between(a, b, at);
    let what = if a.net == b.net { "via" } else { "capacitor" };
    let text = if away < LOST_MM {
        format!("its return current changes planes, over a {what} {away:.0} mm away")
    } else {
        format!("its return current changes planes, and no {what} joins them")
    };
    Obstacle {
        at,
        layer,
        henry,
        text,
    }
}

/// Vias of the net between tracks that have different planes under them.
fn changes_of_layer(layout: &BoardLayout, hops: &Hops, net: usize, course: &mut Course) {
    for v in layout.vias.iter().filter(|v| v.net == net) {
        let mut sides: BTreeMap<usize, Plane> = BTreeMap::new();
        for s in &course.samples {
            if let Some(plane) = s
                .reference
                .filter(|_| distance(s.at, v.at) < v.size / 2.0 + 1.5 * STEP_MM)
            {
                sides.entry(s.layer).or_insert(plane);
            }
        }
        let sides: Vec<(usize, Plane)> = sides.into_iter().collect();
        for w in sides.windows(2) {
            if w[0].1 != w[1].1 {
                course
                    .obstacles
                    .push(hop(hops, w[0].1, w[1].1, v.at, w[0].0));
            }
        }
    }
}
