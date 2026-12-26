//! Pairs that carry USB, Ethernet and the like: followed through the resistors in their way, held
//! against what their makers ask for, and solved in time for the eye that the far end sees.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use probio_core::NetId;
use probio_kicad::layout::{distance, BoardLayout, Point};
use probio_kicad::{
    figure, About, Assumptions, ComponentClass, SchematicComponent, SchematicDocument,
};
use serde::{Deserialize, Serialize};

use super::channel::{cell_at, Answer, Channel, Lane, Through};
use super::coupled::Ends;
use super::crosstalk::{cells_of, farads_of};
use super::emission::{nets_on_board, supplies};
use super::far_end::FarEnd;
use super::holes::{crossings, notch_ghz, shape_of, stub_of, Crossing, SHORTEST_STUB_MM};
use super::impedance::{self, partner_name, ImpedanceQuestion, ImpedanceReport, Slicer, WidthFix};
use super::route::{route_to, Route};
use super::switching::LoopVerdict;
use super::window::{passage, Found, Key, Transition, WindowReport};
use super::BoardCopper;
use crate::regulators::{neighbours, ohms};

const MIL: f64 = 0.0254;
/// Capacitors from this are in the way of a fast signal, which passes them. Smaller ones shape it.
const COUPLING_FARAD: f64 = 9e-9;
const COUPLING_OHM: f64 = 0.05;
/// Resistors up to this are in the way of a signal, larger ones pull it.
const SERIES_OHM: f64 = 60.0;
/// Track off the way that is no more than the inside of a pad.
const STUB_MM: f64 = 1.0;
/// Vias of both halves that are this close to each other carry one signal together.
const BESIDE_MM: f64 = 2.5;
/// The eye has to open by this much for a stub to be worth drilling.
const WORTH_DRILLING: f64 = 0.05;
const NONE: &str = "No pair is routed on the board. A pair is two nets that run together and end in + and −, P and N, or DP and DM";
/// Pairs that are solved to find the worst.
const PAIRS: usize = 8;
/// Points of a bit in the eye.
const POINTS: usize = 40;
/// Bits after which the last echo is taken to be gone.
const BITS: i32 = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairKind {
    /// 480 Mbit/s and 12 Mbit/s.
    UsbHigh,
    UsbFull,
    #[serde(rename = "ethernet_1000")]
    Ethernet1000,
    #[serde(rename = "ethernet_100")]
    Ethernet100,
    Can,
    Lvds,
    /// 5 Gbit/s.
    UsbSuper,
    Pcie,
    Sata,
    Hdmi,
    DisplayPort,
    /// CSI and DSI of MIPI, over a D-PHY.
    Mipi,
}

/// What a kind of pair is like, and what is asked of its layout.
struct Rules {
    name: &'static str,
    /// Time of one bit or symbol, and rise time, in ns.
    bit_ns: f64,
    edge_ns: f64,
    /// Of each half.
    source_ohm: f64,
    load_ohm: f64,
    load_pf: f64,
    /// None where nobody asks for it at this speed.
    target_ohm: Option<f64>,
    skew_mm: Option<f64>,
    length_mm: Option<f64>,
    vias: Option<usize>,
    /// Share of the eye that passes, and below which it fails.
    open: [f64; 2],
    /// Who says so.
    source: &'static str,
}

impl PairKind {
    /// By its name in files and commands, such as `usb_high`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::from(name)).ok()
    }

    const fn rules(self) -> Rules {
        let base = Rules {
            name: "",
            bit_ns: 8.0,
            edge_ns: 4.0,
            source_ohm: 50.0,
            load_ohm: 50.0,
            load_pf: 5.0,
            target_ohm: Some(100.0),
            skew_mm: None,
            length_mm: None,
            vias: None,
            open: [0.75, 0.5],
            source: "",
        };
        // Receivers this fast take a small eye, and most of them undo part of the loss.
        let fast = Rules {
            bit_ns: 0.2,
            edge_ns: 0.05,
            load_pf: 0.5,
            skew_mm: Some(5.0 * MIL),
            open: [0.5, 0.25],
            source: "TI SPRAAR7",
            ..base
        };
        match self {
            Self::UsbHigh => Rules {
                name: "USB high speed",
                bit_ns: 1e3 / 480.0,
                edge_ns: 0.5,
                source_ohm: 45.0,
                load_ohm: 45.0,
                target_ohm: Some(90.0),
                skew_mm: Some(50.0 * MIL),
                length_mm: Some(12_000.0 * MIL),
                vias: Some(4),
                source: "TI SPRAAR7",
                ..base
            },
            Self::UsbFull => Rules {
                name: "USB full speed",
                bit_ns: 1e3 / 12.0,
                source_ohm: 36.0,
                load_ohm: f64::INFINITY,
                load_pf: 20.0,
                target_ohm: None,
                ..base
            },
            Self::Ethernet1000 => Rules {
                name: "Ethernet 1 Gbit/s",
                skew_mm: Some(20.0 * MIL),
                length_mm: Some(2_000.0 * MIL),
                source: "TI SNLA387",
                ..base
            },
            Self::Ethernet100 => Rules {
                name: "Ethernet 100 Mbit/s",
                skew_mm: Some(50.0 * MIL),
                length_mm: Some(2_000.0 * MIL),
                source: "TI SNLA387",
                ..base
            },
            Self::Can => Rules {
                name: "CAN",
                bit_ns: 200.0,
                edge_ns: 30.0,
                source_ohm: 25.0,
                load_ohm: 60.0,
                load_pf: 50.0,
                target_ohm: None,
                ..base
            },
            Self::Lvds => Rules {
                name: "LVDS, 400 Mbit/s",
                bit_ns: 2.5,
                edge_ns: 0.4,
                ..base
            },
            Self::UsbSuper => Rules {
                name: "USB SuperSpeed, 5 Gbit/s",
                source_ohm: 45.0,
                load_ohm: 45.0,
                target_ohm: Some(90.0),
                length_mm: Some(3_500.0 * MIL),
                vias: Some(2),
                ..fast
            },
            Self::Pcie => Rules {
                name: "PCI Express, 5 GT/s",
                length_mm: Some(4_700.0 * MIL),
                vias: Some(2),
                ..fast
            },
            Self::Sata => Rules {
                name: "SATA, 6 Gbit/s",
                bit_ns: 1.0 / 6.0,
                length_mm: Some(3_500.0 * MIL),
                ..fast
            },
            Self::Hdmi => Rules {
                name: "HDMI, 3.4 Gbit/s",
                bit_ns: 1.0 / 3.4,
                edge_ns: 0.075,
                length_mm: Some(4_000.0 * MIL),
                ..fast
            },
            Self::DisplayPort => Rules {
                name: "DisplayPort, 5.4 Gbit/s",
                bit_ns: 1.0 / 5.4,
                skew_mm: None,
                source: "",
                ..fast
            },
            // Skew of a fiftieth of a bit, at 150 mm/ns.
            Self::Mipi => Rules {
                name: "MIPI CSI or DSI, 2.5 Gbit/s",
                bit_ns: 0.4,
                edge_ns: 0.1,
                skew_mm: Some(1.2),
                length_mm: Some(10_000.0 * MIL),
                vias: Some(2),
                ..fast
            },
        }
    }
}

/// Two tracks that take the voltage of a supply back to its regulator, or that across a shunt. They
/// run side by side and carry no bits.
fn feels_a_voltage(net: &str) -> bool {
    let name = net.to_ascii_uppercase();
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| matches!(w, "SEN" | "SENSE" | "SNS" | "ISEN" | "ISENSE" | "ISNS"))
}

/// The kinds that a name gives away on its own.
fn fast_kind(net: &str) -> Option<PairKind> {
    let name = net.to_ascii_uppercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    let last = name.rsplit(['/', '.']).next().unwrap_or(&name);
    let is_lane = ["TX", "RX", "LANE", "ML"].iter().any(|w| last.contains(w));
    if has(&["PCIE", "PCI_E", "PEX_"]) {
        // Its clock of 100 MHz is far slower than its lanes.
        let is_clock = last.contains("CLK");
        Some(if is_clock {
            PairKind::Lvds
        } else {
            PairKind::Pcie
        })
    } else if has(&["SATA"]) {
        Some(PairKind::Sata)
    } else if has(&["USBSS", "SSTX", "SSRX", "SS_TX", "SS_RX"]) || (has(&["USB"]) && is_lane) {
        Some(PairKind::UsbSuper)
    } else if has(&["AUX"]) {
        None // beside HDMI and DisplayPort, at 1 Mbit/s
    } else if has(&["DISPLAYPORT", "EDP_", "DP0_", "DP1_", "DP2_"]) && is_lane {
        Some(PairKind::DisplayPort)
    } else if has(&["HDMI", "TMDS"]) {
        Some(PairKind::Hdmi)
    } else if has(&["CSI", "DSI", "MIPI"]) {
        Some(PairKind::Mipi)
    } else {
        None
    }
}

/// Swing of one half, and its rise time in seconds, if the name of a net and of its partner say what
/// it carries.
pub(super) fn usual_signal(net: &str) -> Option<(f64, f64)> {
    super::impedance::partner_name(net)?;
    let kind = fast_kind(net);
    let volts = match kind {
        Some(PairKind::Mipi) => 0.3,
        Some(PairKind::DisplayPort) => 0.4,
        Some(PairKind::Pcie) => 0.6,
        Some(_) => 0.5,
        // At high speed it swings by 0.4 V, but it begins every connection at full speed.
        None if net.to_ascii_uppercase().contains("USB") => return Some((3.3, 4e-9)),
        None => return None,
    };
    Some((volts, kind?.rules().edge_ns * 1e-9))
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairQuestion {
    /// One half of a pair. Most critical on the board if none is named.
    pub net: Option<String>,
    /// If the user says what it carries.
    pub kind: Option<PairKind>,
    /// Touchstone file of what follows at the far end, relative to the project.
    pub cable_file: Option<String>,
    /// Solve its changes of layers in 3D, with the copper around them as it is. Needs a net.
    #[serde(default)]
    pub in_3d: bool,
    /// What the project says about its nets and the board. What is asked here comes first.
    #[serde(skip)]
    pub given: Assumptions,
}

/// One thing that was looked at.
#[derive(Debug, Clone, Serialize)]
pub struct PairCheck {
    pub name: &'static str,
    pub value: String,
    /// What is asked for, empty if nothing is.
    pub limit: String,
    pub verdict: LoopVerdict,
    pub text: String,
    pub at: Option<(Point, usize)>,
}

/// A via on the way of a pair.
#[derive(Debug, Clone, Serialize)]
pub struct PairVia {
    pub net: String,
    pub at: Point,
    /// Layers it comes from and goes to.
    pub layers: [usize; 2],
    /// Part of it that leads nowhere.
    pub stub_mm: f64,
    /// First frequency that the stub shorts, up to 30 GHz.
    pub notch_ghz: Option<f64>,
    /// There are no planes around it, so it is left out of the eye.
    pub is_left_out: bool,
    /// If it was asked for in 3D.
    pub window: Option<WindowReport>,
}

/// A pair of the board in a line.
#[derive(Debug, Clone, Serialize)]
pub struct PairRow {
    pub net: String,
    pub partner: String,
    pub kind: PairKind,
    pub kind_name: &'static str,
    pub verdict: LoopVerdict,
    pub headline: String,
    /// Share of the full swing that is open in the worst case, 0 if it is closed.
    pub eye: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PairReport {
    #[serde(flatten)]
    pub row: PairRow,
    /// Only a guess from the parts on it.
    pub is_kind_guess: bool,
    pub because: String,
    pub todo: String,
    pub length_mm: [f64; 2],
    pub skew_ps: f64,
    /// Share of the way on which both run side by side.
    pub together: f64,
    /// Part of the signal that turns into noise common to both.
    pub common: Option<f64>,
    /// File of the cable or connector at the far end, as it was given.
    pub cable_file: Option<String>,
    pub checks: Vec<PairCheck>,
    pub fixes: Vec<WidthFix>,
    pub vias: Vec<PairVia>,
    /// How open the eye is with the stubs of all vias drilled out, if they are worth it.
    pub drilled_eye: Option<f64>,
    /// Two bits long, for every pattern of five: s, share of the full swing.
    pub traces: Vec<Vec<[f64; 2]>>,
    pub pairs: Vec<PairRow>,
    pub notes: Vec<String>,
}

/// A pair and its names in the schematic.
pub(super) struct Pair {
    nets: [NetId; 2],
    pub names: [String; 2],
}

/// Both halves between two parts, or between a part and the resistors in the way.
pub(super) struct Leg {
    nets: [NetId; 2],
    pub on_board: [usize; 2],
    pub ways: [Route; 2],
}

/// The whole way of a pair.
pub(super) struct Way {
    pub legs: Vec<Leg>,
    /// Between the legs, for each half.
    series: Vec<[f64; 2]>,
}

pub(super) struct Board<'a> {
    doc: &'a SchematicDocument,
    pub copper: &'a BoardCopper,
    pub slicer: Slicer<'a>,
    /// Net of the layout by net of the schematic.
    pub places: BTreeMap<u32, usize>,
    quiet: BTreeSet<u32>,
    /// Changes of layers that were asked for in 3D.
    windows: RefCell<HashMap<Key, Found>>,
}

/// Millimetres through the board where a way changes layers.
fn through(layout: &BoardLayout, way: &Route) -> f64 {
    way.steps
        .windows(2)
        .map(|s| (layout.layers[s[0].layer].depth_mm - layout.layers[s[1].layer].depth_mm).abs())
        .sum()
}

/// A change of layers of one half as a window has it, with the other half if it changes to the same layer beside it.
/// The first half always comes first.
fn transition<'a>(
    layout: &BoardLayout,
    leg: &'a Leg,
    half: usize,
    at: (&Crossing, Option<usize>),
    is_drilled: bool,
) -> Transition<'a> {
    let (c, partner) = at;
    let mate = crossings(layout, &leg.ways[1 - half])
        .into_iter()
        .find(|o| Some(o.via) == partner && o.layers == c.layers);
    let mut sides = vec![(*c, &leg.ways[half])];
    if let Some(mate) = mate {
        sides.insert(1 - half, (mate, &leg.ways[1 - half]));
    }
    Transition { sides, is_drilled }
}

/// Changes of layer of one half, each with the via of the other half that is beside it.
fn partners(layout: &BoardLayout, leg: &Leg, half: usize) -> Vec<(Crossing, Option<usize>)> {
    let others = crossings(layout, &leg.ways[1 - half]);
    crossings(layout, &leg.ways[half])
        .into_iter()
        .map(|c| {
            let at = layout.vias[c.via].at;
            let far = |v: usize| distance(layout.vias[v].at, at);
            let other = others
                .iter()
                .filter(|o| far(o.via) < BESIDE_MM)
                .min_by(|a, b| far(a.via).total_cmp(&far(b.via)));
            (c, other.map(|o| o.via))
        })
        .collect()
}

impl<'a> Board<'a> {
    pub fn new(doc: &'a SchematicDocument, copper: &'a BoardCopper) -> Self {
        let places = nets_on_board(doc, &copper.layout);
        let quiet = supplies(doc);
        let still: Vec<usize> = quiet
            .iter()
            .filter_map(|id| places.get(id).copied())
            .collect();
        Self {
            doc,
            copper,
            slicer: Slicer::new(&copper.layout, &still, copper.clearance_mm),
            places,
            quiet,
            windows: RefCell::default(),
        }
    }

    pub fn pairs(&self) -> Vec<Pair> {
        let by_name: HashMap<&str, NetId> = self
            .doc
            .nets
            .iter()
            .filter(|n| !self.quiet.contains(&n.id.0))
            .map(|n| (n.name.as_str(), n.id))
            .collect();
        let has_tracks = |id: NetId| {
            let net = self.places.get(&id.0);
            net.is_some_and(|n| self.copper.layout.tracks.iter().any(|t| t.net == *n))
        };
        let mut out: Vec<Pair> = Vec::new();
        for net in &self.doc.nets {
            let Some(other) = partner_name(&net.name) else {
                continue;
            };
            let Some(&id) = by_name.get(other.as_str()) else {
                continue;
            };
            if self.quiet.contains(&net.id.0)
                || out.iter().any(|p| p.nets.contains(&net.id))
                || !has_tracks(net.id)
                || !has_tracks(id)
            {
                continue;
            }
            let mut pair = [(net.id, net.name.clone()), (id, other)];
            // The one that is up comes first.
            pair.sort_by_key(|p| !(p.1.ends_with(['+', 'P', 'p']) || p.1.ends_with("CANH")));
            let [a, b] = pair;
            out.push(Pair {
                nets: [a.0, b.0],
                names: [a.1, b.1],
            });
        }
        out
    }

    /// Fitted parts on a net that are more than a resistor or the like.
    pub fn parts_on(&self, net: NetId) -> Vec<&'a SchematicComponent> {
        let Some(n) = self.doc.nets.get(net.0 as usize) else {
            return Vec::new();
        };
        n.pins
            .iter()
            .filter_map(|p| self.doc.pins.get(p.0 as usize))
            .filter_map(|p| self.doc.components.get(p.component.0 as usize))
            .filter(|c| !c.dnp && !c.is_power_symbol())
            .collect()
    }

    /// What a pair carries by its names and parts. None if neither says.
    fn guess(&self, pair: &Pair) -> Option<PairKind> {
        let name = pair.names[0].to_ascii_uppercase();
        let has = |words: &[&str], text: &str| words.iter().any(|w| text.contains(w));
        let parts: Vec<String> = pair
            .nets
            .iter()
            .flat_map(|n| [Some(*n), self.beyond(*n).map(|b| b.0)])
            .flatten()
            .flat_map(|n| self.parts_on(n))
            .map(|c| format!("{} {}", c.lib_id, c.value).to_ascii_uppercase())
            .collect();
        let on = |words: &[&str]| parts.iter().any(|p| has(words, p));
        if let Some(kind) = fast_kind(&name) {
            return Some(kind);
        }
        if name.contains("CAN") {
            return Some(PairKind::Can);
        }
        let is_usb = has(&["USB"], &name)
            || name.ends_with("DP")
            || name.ends_with("DM")
            || name.ends_with("D+")
            || on(&["USB"]);
        if is_usb {
            // Microcontrollers and serial bridges are nearly all 12 Mbit/s.
            let slow = [
                "MCU_", "CH340", "CP210", "FT23", "FT201", "ATMEGA", "STM32", "RP2040", "ESP32",
            ];
            let fast = ["_HS", "USB3", "USB251", "FE1", "HUB"];
            return Some(if on(&slow) && !on(&fast) && !has(&["HS"], &name) {
                PairKind::UsbFull
            } else {
                PairKind::UsbHigh
            });
        }
        // `LANE0` is no network.
        let is_lan = name.replace("LANE", "").contains("LAN");
        if is_lan || has(&["ETH", "MDI", "TRD", "BI_D"], &name) || on(&["RJ45", "ETHERNET", "8P8C"])
        {
            return Some(if has(&["TRD", "BI_D", "MDI"], &name) {
                PairKind::Ethernet1000
            } else {
                PairKind::Ethernet100
            });
        }
        has(&["LVDS"], &name).then_some(PairKind::Lvds)
    }

    /// The net behind a resistor or a coupling capacitor in the way of `net`, that part and its ohms.
    pub fn beyond(&self, net: NetId) -> Option<(NetId, String, f64)> {
        let none = HashMap::<_, _>::new();
        let of = |class: ComponentClass| {
            neighbours(self.doc, net, class)
                .filter(|(c, far)| !c.dnp && !self.quiet.contains(&far.0))
        };
        let resistors = of(ComponentClass::Resistor)
            .filter_map(|(c, far)| Some((c, far, ohms(c, &none).filter(|r| *r <= SERIES_OHM)?)));
        let capacitors = of(ComponentClass::Capacitor)
            .filter(|(c, far)| farads_of(c) >= COUPLING_FARAD && !self.is_across(net, *far))
            .map(|(c, far)| (c, far, COUPLING_OHM));
        let mut found = resistors
            .chain(capacitors)
            .map(|(c, far, ohm)| (far, c.part.clone(), ohm));
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }

    /// A capacitor between the two halves of a pair filters it, and is not in its way.
    fn is_across(&self, net: NetId, far: NetId) -> bool {
        let name = |id: NetId| self.doc.nets.get(id.0 as usize).map(|n| n.name.as_str());
        name(net).and_then(partner_name).as_deref() == name(far)
    }

    pub fn pads(&self, net: usize, part: &str) -> Vec<usize> {
        let pads = &self.copper.layout.pads;
        (0..pads.len())
            .filter(|&p| pads[p].net == Some(net) && pads[p].reference == part)
            .collect()
    }

    /// Follow both halves of a pair over all of its legs.
    pub fn way(&self, pair: &Pair) -> Option<Way> {
        // Nets in order, and the resistors between them.
        let mut nets = vec![pair.nets];
        let mut between: Vec<([String; 2], [f64; 2])> = Vec::new();
        if let (Some(a), Some(b)) = (self.beyond(pair.nets[0]), self.beyond(pair.nets[1])) {
            let next = [a.0, b.0];
            let is_routed = |id: NetId| {
                let net = self.places.get(&id.0);
                net.is_some_and(|n| self.copper.layout.tracks.iter().any(|t| t.net == *n))
            };
            if next[0] != next[1] && next.iter().all(|n| is_routed(*n)) {
                nets.push(next);
                between.push(([a.1, b.1], [a.2, b.2]));
            }
        }
        let layout = &self.copper.layout;
        let mut legs = Vec::new();
        for (i, pair) in nets.iter().enumerate() {
            let on = [*self.places.get(&pair[0].0)?, *self.places.get(&pair[1].0)?];
            // Parts that have both halves.
            let common = || {
                let mut parts: Vec<&str> = layout
                    .pads
                    .iter()
                    .filter(|p| p.net == Some(on[0]))
                    .map(|p| p.reference.as_str())
                    .filter(|r| !self.pads(on[1], r).is_empty())
                    .collect();
                parts.sort_unstable();
                parts.dedup();
                parts
            };
            let of = |half: usize, link: Option<&([String; 2], [f64; 2])>| -> Vec<usize> {
                link.map_or_else(
                    || {
                        common()
                            .iter()
                            .flat_map(|r| self.pads(on[half], r))
                            .collect()
                    },
                    |l| self.pads(on[half], &l.0[half]),
                )
            };
            let before = i.checked_sub(1).map(|k| &between[k]);
            let after = between.get(i);
            let a = route_to(layout, on[0], &of(0, before), &of(0, after))?;
            // The other half goes between the same parts.
            let same = |end: usize, link: Option<&([String; 2], [f64; 2])>| {
                let part = layout.pads[a.ends[end]].reference.as_str();
                let pads = self.pads(on[1], part);
                if link.is_some() || pads.is_empty() {
                    of(1, link)
                } else {
                    pads
                }
            };
            let b = route_to(layout, on[1], &same(0, before), &same(1, after))?;
            legs.push(Leg {
                nets: *pair,
                on_board: on,
                ways: [a, b],
            });
        }
        let mut way = Way {
            legs,
            series: between.iter().map(|b| b.1).collect(),
        };
        // From the chip to the connector.
        let part =
            |l: &Leg, end: usize| layout.pads[l.ways[0].ends[end]].reference.starts_with('U');
        if !part(way.legs.first()?, 0) && part(way.legs.last()?, 1) {
            way.legs.reverse();
            way.series.reverse();
            for l in &mut way.legs {
                let turned = l.ways.clone().map(Route::reversed);
                l.ways = turned;
            }
        }
        Some(way)
    }

    /// Solve every change of layers of a pair in 3D.
    fn solve_windows(&self, pair: &Pair, go_on: &mut dyn FnMut(f64) -> bool) -> bool {
        let layout = &self.copper.layout;
        let Some(way) = self.way(pair) else {
            return true;
        };
        let mut all: Vec<Transition> = Vec::new();
        for (leg, half) in way.legs.iter().flat_map(|l| [(l, 0), (l, 1)]) {
            for (c, partner) in partners(layout, leg, half) {
                let next = transition(layout, leg, half, (&c, partner), false);
                if all.iter().all(|t| t.key() != next.key()) {
                    all.push(next);
                }
            }
        }
        self.solve_all(&all, go_on)
    }

    /// False if it was stopped.
    pub fn solve_all(&self, all: &[Transition], go_on: &mut dyn FnMut(f64) -> bool) -> bool {
        for (i, what) in all.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            if !go_on(i as f64 / all.len() as f64) {
                return false;
            }
            let found = passage(self.copper, &self.slicer, what);
            self.windows.borrow_mut().insert(what.key(), found);
        }
        true
    }

    /// A change of layers for the channel: the window if it was asked for, or else the via by itself.
    pub fn through(&self, what: &Transition, own: (&Crossing, Option<usize>)) -> Option<Through> {
        let layout = &self.copper.layout;
        if !self.windows.borrow().is_empty() {
            let mut known = self.windows.borrow().get(&what.key()).cloned();
            // What is drilled is asked for later, and only where the whole via was solved.
            if known.is_none() && what.is_drilled {
                let found = passage(self.copper, &self.slicer, what);
                self.windows.borrow_mut().insert(what.key(), found.clone());
                known = Some(found);
            }
            if let Some(Ok(found)) = known {
                return Some(Through::Window(found));
            }
        }
        let shape = shape_of(layout, own.0, own.1, what.is_drilled)?;
        self.slicer.via(&shape).map(Through::Via)
    }

    /// What was found for a change of layers in 3D, if it was asked for.
    pub fn window(&self, what: &Transition) -> Option<Found> {
        self.windows.borrow().get(&what.key()).cloned()
    }

    fn vias_of(&self, way: &Way, pair: &Pair) -> Vec<PairVia> {
        let layout = &self.copper.layout;
        let mut out = Vec::new();
        for leg in &way.legs {
            for half in [0, 1] {
                for (c, partner) in partners(layout, leg, half) {
                    let what = transition(layout, leg, half, (&c, partner), false);
                    let via = self.through(&what, (&c, partner));
                    let stub_mm = stub_of(layout, &c).0;
                    let lane = if what.sides.len() == 2 { half } else { 0 };
                    out.push(PairVia {
                        net: pair.names[half].clone(),
                        at: layout.vias[c.via].at,
                        layers: c.layers,
                        stub_mm,
                        notch_ghz: via
                            .as_ref()
                            .filter(|_| stub_mm >= SHORTEST_STUB_MM)
                            .and_then(|v| notch_ghz(|ghz| v.passes(ghz, lane))),
                        is_left_out: via.is_none(),
                        window: self.window(&what).map(|w| WindowReport::new(&w, lane)),
                    });
                }
            }
        }
        out
    }

    /// Both ways as lines, and what an edge on each half does to both: seen from the first, and from the second.
    /// Stubs of vias may be taken for drilled out.
    fn solve(
        &self,
        way: &Way,
        rules: &Rules,
        far_end: Option<&FarEnd>,
        is_drilled: bool,
    ) -> Option<Solved> {
        let layout = &self.copper.layout;
        let long = |half: usize| way.legs.iter().map(|l| l.ways[half].mm()).sum::<f64>();
        let longest = long(0).max(long(1));
        let pitch = (rules.edge_ns * 5.0)
            .min(long(0).min(long(1)) / 8.0)
            .min(1.0)
            .max(longest / 500.0)
            .max(0.05);
        let lane = |half: usize| -> Option<Lane> {
            let mut lane = Lane {
                cells: Vec::new(),
                nets: way.legs.iter().map(|l| l.on_board[half]).collect(),
                series: Vec::new(),
                vias: Vec::new(),
                branches: Vec::new(),
                taps: Vec::new(),
            };
            for (i, leg) in way.legs.iter().enumerate() {
                if i > 0 {
                    let last = lane.cells.len().checked_sub(1)?;
                    lane.series.push((last, way.series[i - 1][half]));
                }
                let route = &leg.ways[half];
                lane.branches
                    .push((lane.cells.len(), route.branches.clone()));
                let start = lane.cells.len();
                lane.cells.extend(cells_of(route, pitch));
                for (c, partner) in partners(layout, leg, half) {
                    let what = transition(layout, leg, half, (&c, partner), is_drilled);
                    let Some(via) = self.through(&what, (&c, partner)) else {
                        continue;
                    };
                    let at = cell_at(start, c.mm, pitch, lane.cells.len());
                    lane.vias.push((at, via));
                }
            }
            Some(lane)
        };
        let mut channel = Channel::new(&self.slicer, layout, &[lane(0)?, lane(1)?], pitch)?;
        if far_end.is_some_and(|f| !channel.follow(&f.data)) {
            return None;
        }
        let ends = Ends {
            source_ohm: rules.source_ohm,
            load_pf: rules.load_pf,
            load_ohm: rules.load_ohm,
        };
        // Until the last echo is gone, there and back a few times.
        let flight = longest / 150.0;
        let until = (f64::from(BITS + 3) * rules.bit_ns).max(6.0 * flight + 3.0 * rules.edge_ns)
            + far_end.map_or(0.0, |f| 2.0 * f.data.lasts_ns());
        let answer = channel.answer(ends, rules.edge_ns, until)?;
        Some(Solved {
            step: Step::of(&answer),
            has_loose: channel.has_loose,
            together: channel.together,
        })
    }
}

/// What an edge on each half does to both.
struct Solved {
    step: Option<Step>,
    /// Somewhere nothing returns the current, and the lines are a guess.
    has_loose: bool,
    /// Share of the way on which both run side by side.
    together: f64,
}

/// The answer to one step, as shares of where it ends up.
struct Step {
    /// ns
    dt: f64,
    level: Vec<f64>,
    /// Largest part that both halves have in common.
    common: f64,
}

impl Step {
    fn of(answer: &Answer) -> Option<Self> {
        let [[aa, ab], [ba, bb]] = &answer.waves;
        let each = || aa.iter().zip(ab).zip(ba.iter().zip(bb));
        // Opposite edges on the halves, and what then is between them and what they have in common.
        let apart: Vec<f64> = each()
            .map(|((aa, ab), (ba, bb))| (aa - ab - ba + bb) / 2.0)
            .collect();
        let end = *apart.last()?;
        if answer.dt.total_cmp(&0.0).is_le() || end.total_cmp(&0.05).is_lt() {
            return None;
        }
        let common = each()
            .map(|((aa, ab), (ba, bb))| ((aa - ab + ba - bb) / 2.0).abs())
            .fold(0.0, f64::max);
        Some(Self {
            dt: answer.dt,
            level: apart.iter().map(|v| v / end).collect(),
            common: common / end,
        })
    }

    fn at(&self, ns: f64) -> f64 {
        if ns <= 0.0 {
            return 0.0;
        }
        let k = ns / self.dt;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let i = k as usize;
        match (self.level.get(i), self.level.get(i + 1)) {
            (Some(a), Some(b)) => a + (b - a) * k.fract(),
            _ => *self.level.last().unwrap_or(&1.0),
        }
    }

    /// One bit on its own.
    fn pulse(&self, ns: f64, bit_ns: f64) -> f64 {
        self.at(ns) - self.at(ns - bit_ns)
    }

    /// Openest moment of the worst pattern of bits, and how open it is there.
    #[allow(clippy::cast_precision_loss)]
    fn eye(&self, bit_ns: f64) -> (f64, f64) {
        // The first bit arrives when the step is half way up.
        let arrives = self.level.iter().position(|v| *v > 0.5).unwrap_or(0) as f64 * self.dt;
        (0..=POINTS)
            .map(|k| {
                let t = arrives + bit_ns * k as f64 / POINTS as f64;
                let others: f64 = (-2..=BITS)
                    .filter(|&n| n != 0)
                    .map(|n| self.pulse(t + f64::from(n) * bit_ns, bit_ns).abs())
                    .sum();
                (t, self.pulse(t, bit_ns) - others)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or((arrives, 0.0))
    }

    /// Every pattern of five bits over two of them, around the middle of the eye.
    #[allow(clippy::cast_precision_loss)]
    fn traces(&self, bit_ns: f64) -> Vec<Vec<[f64; 2]>> {
        let (middle, _) = self.eye(bit_ns);
        (0..32_u32)
            .map(|pattern| {
                (0..=2 * POINTS)
                    .map(|k| {
                        let t = bit_ns * (k as f64 / POINTS as f64 - 1.0);
                        let v: f64 = (0..5)
                            .map(|n| {
                                let up = if pattern >> n & 1 == 1 { 1.0 } else { -1.0 };
                                up * self.pulse(middle + t + (f64::from(n) - 2.0) * bit_ns, bit_ns)
                            })
                            .sum();
                        [(t + bit_ns) * 1e-9, v]
                    })
                    .collect()
            })
            .collect()
    }
}

/// How open an eye of the worst pattern has to be to pass, and to be trusted.
fn verdict_of_eye(open: f64, rules: &Rules) -> LoopVerdict {
    if open >= rules.open[0] {
        LoopVerdict::Good
    } else if open >= rules.open[1] {
        LoopVerdict::Risky
    } else {
        LoopVerdict::Bad
    }
}

const fn rank(v: LoopVerdict) -> u8 {
    match v {
        LoopVerdict::Good => 0,
        LoopVerdict::Open => 1,
        LoopVerdict::Risky => 2,
        LoopVerdict::Bad => 3,
    }
}

#[allow(clippy::too_many_lines)]
fn judge_one(
    board: &Board,
    pair: &Pair,
    said: Option<PairKind>,
    cable: Option<(&str, &Result<FarEnd, String>)>,
) -> PairReport {
    let far_end = cable.and_then(|c| c.1.as_ref().ok());
    let kind = said.or_else(|| board.guess(pair)).unwrap_or(PairKind::Lvds);
    let mut rules = kind.rules();
    let layout = &board.copper.layout;
    let [net, partner] = pair.names.clone();
    let way = board.way(pair);
    // What the designer wrote down counts for more than what is usual.
    let asked = way.iter().flat_map(|w| &w.legs).find_map(|leg| {
        let of = |n: &usize| board.copper.asked.get(n)?.of(true);
        leg.on_board.iter().find_map(of)
    });
    if rules.target_ohm.is_some() {
        rules.target_ohm = asked.or(rules.target_ohm);
    }
    let solved = way
        .as_ref()
        .and_then(|w| board.solve(w, &rules, far_end, false));
    let mut report = PairReport {
        row: PairRow {
            net: net.clone(),
            partner: partner.clone(),
            kind,
            kind_name: rules.name,
            verdict: LoopVerdict::Open,
            headline: format!("{net} and {partner} cannot be traced"),
            eye: None,
        },
        is_kind_guess: said.is_none(),
        because: "Its tracks do not join two parts. It is routed by a zone or incomplete.".into(),
        todo: String::new(),
        length_mm: [0.0; 2],
        skew_ps: 0.0,
        together: solved.as_ref().map_or(0.0, |s| s.together),
        common: None,
        cable_file: cable.map(|c| c.0.to_string()),
        checks: Vec::new(),
        fixes: Vec::new(),
        vias: Vec::new(),
        drilled_eye: None,
        traces: Vec::new(),
        pairs: Vec::new(),
        notes: Vec::new(),
    };
    let Some(way) = way else {
        return report;
    };
    let mut checks: Vec<PairCheck> = Vec::new();
    let judged: Vec<ImpedanceReport> = way
        .legs
        .iter()
        .filter_map(|leg| {
            let name = |id: NetId| board.doc.nets.get(id.0 as usize).map(|n| n.name.clone());
            let question = ImpedanceQuestion {
                net: name(leg.nets[0]),
                target_ohm: rules.target_ohm,
                edge_s: Some(rules.edge_ns * 1e-9),
                ..ImpedanceQuestion::default()
            };
            impedance::judge(board.doc, board.copper, &question).ok()
        })
        .collect();
    let step = solved.as_ref().and_then(|s| s.step.as_ref());

    // The eye says what it all amounts to.
    if let Some(step) = step {
        let open = step.eye(rules.bit_ns).1.clamp(0.0, 1.0);
        report.row.eye = Some(open);
        report.common = Some(step.common);
        report.traces = step.traces(rules.bit_ns);
        checks.push(PairCheck {
            name: "Eye",
            value: format!("{:.0} % open", open * 100.0),
            limit: format!("{:.0} %", rules.open[0] * 100.0),
            verdict: verdict_of_eye(open, &rules),
            text: "Share of the full swing at the far end, for the worst bit pattern".into(),
            at: None,
        });
    }
    match cable.map(|c| c.1) {
        Some(Ok(found)) => {
            let ghz = 0.5 / rules.bit_ns;
            let [_, last] = found.data.ghz;
            checks.push(PairCheck {
                name: "Cable",
                value: format!("{:.1} dB", 20.0 * found.through(ghz).max(1e-6).log10()),
                limit: String::new(),
                verdict: if last < 1.5 * ghz {
                    LoopVerdict::Open
                } else {
                    LoopVerdict::Good
                },
                text: if last < 1.5 * ghz {
                    format!(
                        "{} ends at {last:.3} GHz, too low for this data rate",
                        found.file
                    )
                } else {
                    format!("{} at {ghz:.3} GHz, included in the eye", found.file)
                },
                at: None,
            });
            if found.data.one_way > 0.05 {
                report.notes.push(format!(
                    "{} passes signals differently in each direction, which a cable does not. Check its ports.",
                    found.file
                ));
            }
        }
        Some(Err(why)) => checks.push(PairCheck {
            name: "Cable",
            value: "Not included".into(),
            limit: String::new(),
            verdict: LoopVerdict::Open,
            text: why.clone(),
            at: None,
        }),
        None => {}
    }
    // Outside of what is asked for, but the eye decides whether it is a fault.
    let outside = if report
        .row
        .eye
        .map_or(true, |e| verdict_of_eye(e, &rules) == LoopVerdict::Good)
    {
        LoopVerdict::Risky
    } else {
        LoopVerdict::Bad
    };
    let meets = |ok: bool| if ok { LoopVerdict::Good } else { outside };

    // Impedance of each leg.
    let mut range: Option<[f64; 2]> = None;
    let mut without = 0.0;
    let mut gap_at = None;
    let mut off_at = None;
    let mut speed = 160.0;
    for found in judged {
        if found.picoseconds > 0.0 {
            speed = found.length_mm / found.picoseconds * 1e3;
        }
        if found.partner.is_none() {
            continue;
        }
        if let Some([low, high]) = found.ohm {
            range = Some(range.map_or([low, high], |r| [r[0].min(low), r[1].max(high)]));
        }
        if let Some(target) = rules.target_ohm {
            for s in &found.sections {
                let off = s.ohm.map_or(0.0, |ohm| (ohm - target).abs());
                if off > off_at.map_or(0.0, |o: (f64, _)| o.0) {
                    off_at = Some((off, (s.at, s.layer)));
                }
            }
        }
        for s in found.sections.iter().filter(|s| s.ohm.is_none()) {
            without += s.length_mm;
            gap_at.get_or_insert((s.at, s.layer));
        }
        if rules.target_ohm.is_some() {
            report.fixes.extend(found.fixes);
        }
    }
    let mm = |half: usize| -> f64 {
        way.legs
            .iter()
            .map(|l| l.ways[half].mm() + through(layout, &l.ways[half]))
            .sum()
    };
    report.length_mm = [mm(0), mm(1)];
    let longest = report.length_mm[0].max(report.length_mm[1]);
    let short_mm = rules.edge_ns * speed / 6.0;
    if let (Some([low, high]), Some(target)) = (range, rules.target_ohm) {
        let ok = low >= 0.9 * target && high <= 1.1 * target;
        checks.push(PairCheck {
            name: "Impedance",
            value: if high - low < 1.5 {
                format!("{low:.0} Ω")
            } else {
                format!("{low:.0} to {high:.0} Ω")
            },
            limit: format!("{target:.0} Ω ± 10 %"),
            verdict: meets(ok || longest < short_mm),
            text: if longest < short_mm && !ok {
                format!("Off target, not critical at {longest:.0} mm")
            } else {
                "Between the two halves".into()
            },
            at: off_at.map(|o| o.1),
        });
    }
    let skew_mm = (report.length_mm[0] - report.length_mm[1]).abs();
    report.skew_ps = skew_mm / speed * 1e3;
    let longer = &pair.names[usize::from(report.length_mm[1] > report.length_mm[0])];
    checks.push(PairCheck {
        name: "Length match",
        value: format!("{skew_mm:.2} mm"),
        limit: rules
            .skew_mm
            .map_or_else(String::new, |s| format!("{s:.2} mm")),
        verdict: meets(rules.skew_mm.map_or(true, |s| skew_mm <= s + 0.005)),
        text: if skew_mm < 0.05 {
            "Both are as long".into()
        } else {
            format!("{longer} is longer, by {:.0} ps", report.skew_ps)
        },
        at: None,
    });
    checks.push(PairCheck {
        name: "Length",
        value: format!("{longest:.1} mm"),
        limit: rules
            .length_mm
            .map_or_else(String::new, |l| format!("{l:.0} mm")),
        verdict: meets(rules.length_mm.map_or(true, |l| longest <= l)),
        text: match way.legs.len() {
            1 => "From part to part".into(),
            _ => "With the parts in its way".into(),
        },
        at: None,
    });
    let vias = |half: usize| {
        way.legs
            .iter()
            .map(|l| l.ways[half].vias.len())
            .sum::<usize>()
    };
    let most = vias(0).max(vias(1));
    let first_via = way
        .legs
        .iter()
        .flat_map(|l| &l.ways)
        .find_map(|w| w.vias.first())
        .map(|&v| (layout.vias[v].at, layout.vias[v].layers.0));
    checks.push(PairCheck {
        name: "Vias",
        value: format!("{} and {}", vias(0), vias(1)),
        limit: rules.vias.map_or_else(String::new, |v| format!("{v} each")),
        verdict: meets(vias(0) == vias(1) && rules.vias.map_or(true, |v| most <= v)),
        text: if vias(0) == vias(1) {
            "Equal in both halves".into()
        } else {
            "Different in each half".into()
        },
        at: first_via,
    });
    report.vias = board.vias_of(&way, pair);
    let longest_stub = report
        .vias
        .iter()
        .max_by(|a, b| a.stub_mm.total_cmp(&b.stub_mm))
        .filter(|v| v.stub_mm >= SHORTEST_STUB_MM)
        .cloned();
    if let Some(via) = longest_stub {
        // A bit has little left above five times its rate.
        let matters = via
            .notch_ghz
            .is_some_and(|ghz| ghz < 5.0 / (2.0 * rules.bit_ns));
        let now = report.row.eye.unwrap_or_default();
        report.drilled_eye = (matters && step.is_some())
            .then(|| board.solve(&way, &rules, far_end, true)?.step)
            .flatten()
            .map(|s| s.eye(rules.bit_ns).1.clamp(0.0, 1.0))
            .filter(|open| *open > now + WORTH_DRILLING);
        checks.push(PairCheck {
            name: "Via stubs",
            value: format!("{:.1} mm", via.stub_mm),
            limit: String::new(),
            verdict: meets(report.drilled_eye.is_none()),
            text: match (via.notch_ghz, report.drilled_eye) {
                (_, Some(open)) => format!(
                    "Without them the eye opens from {:.0} to {:.0} %",
                    now * 100.0,
                    open * 100.0
                ),
                (Some(ghz), None) => {
                    format!("They short the signal at {ghz:.0} GHz, above its data rate")
                }
                (None, None) => "Not critical below 30 GHz".into(),
            },
            at: Some((via.at, via.layers[0])),
        });
    }
    let aside = way
        .legs
        .iter()
        .flat_map(|l| &l.ways)
        .map(|w| w.aside_mm)
        .fold(0.0, f64::max);
    checks.push(PairCheck {
        name: "Branches",
        value: if aside > STUB_MM {
            format!("{aside:.1} mm")
        } else {
            "None".into()
        },
        limit: if rules.vias.is_some() {
            "None".into()
        } else {
            String::new()
        },
        verdict: meets(
            aside
                <= if rules.vias.is_some() {
                    STUB_MM
                } else {
                    short_mm
                },
        ),
        text: if aside > STUB_MM {
            "Side track that causes a reflection".into()
        } else {
            "It goes from part to part".into()
        },
        at: None,
    });
    checks.push(PairCheck {
        name: "Plane",
        value: if without > 0.5 {
            format!("{without:.1} mm without")
        } else {
            "All the way".into()
        },
        limit: "All the way".into(),
        verdict: meets(without <= short_mm / 3.0),
        text: if without > 0.5 {
            "No plane beneath to return the common-mode current".into()
        } else {
            "Ground or a supply beneath it".into()
        },
        at: gap_at,
    });

    let worst = checks
        .iter()
        .map(|c| c.verdict)
        .max_by_key(|v| rank(*v))
        .unwrap_or(LoopVerdict::Open);
    let verdict = if step.is_none() && worst == LoopVerdict::Good {
        LoopVerdict::Open
    } else {
        worst
    };
    let faults: Vec<String> = checks
        .iter()
        .filter(|c| rank(c.verdict) >= 2)
        .map(|c| c.name.to_lowercase())
        .collect();
    report.row.verdict = verdict;
    report.row.headline = match verdict {
        LoopVerdict::Good => format!("{net} and {partner} do for {}", rules.name),
        LoopVerdict::Open => format!("{net} and {partner} can’t be solved"),
        LoopVerdict::Risky => format!("{net} and {partner} are outside the guidelines"),
        LoopVerdict::Bad => format!("{net} and {partner} fail for {}", rules.name),
    };
    let eye = report.row.eye.map_or_else(String::new, |e| {
        format!(
            "At the far end the eye stays {:.0} % open in the worst case.",
            e * 100.0
        )
    });
    report.because = match (verdict, faults.as_slice()) {
        (_, []) => eye,
        (LoopVerdict::Risky, f) => format!(
            "{eye} Operation is likely, but these published guidelines are not met: {}.",
            f.join(", ")
        ),
        (_, f) => format!("{eye} Not met: {}.", f.join(", ")),
    };
    report.fixes.retain(|f| f.blocked_by.is_none());
    let is_off = |name: &str| {
        checks
            .iter()
            .any(|c| c.name == name && rank(c.verdict) >= 2)
    };
    report.todo = if is_off("Plane") {
        "Add ground beneath the entire route.".into()
    } else if let (true, Some(open)) = (is_off("Via stubs"), report.drilled_eye) {
        advice_on_stubs(layout, &way, open)
    } else if is_off("Impedance") && !report.fixes.is_empty() {
        format!("{}.", report.fixes[0].text)
    } else if is_off("Length match") {
        let other = &pair.names[usize::from(report.length_mm[1] <= report.length_mm[0])];
        format!("Make {other} {skew_mm:.1} mm longer, close to where they separate.")
    } else if is_off("Branches") {
        "Route it from part to part without a side track.".into()
    } else if is_off("Vias") {
        "Keep both on one layer, or change it together with ground vias beside.".into()
    } else if is_off("Length") {
        "Move the chip closer to the connector.".into()
    } else {
        String::new()
    };
    if !is_off("Impedance") {
        report.fixes.clear();
    }
    checks.sort_by_key(|c| std::cmp::Reverse(rank(c.verdict)));
    report.checks = checks;

    if !rules.source.is_empty() {
        let note = format!("The limits are those of {}.", rules.source);
        report.notes.push(note);
    } else if rules.target_ohm.is_none() {
        report.notes.push(format!(
            "At the data rate of {} the eye determines the verdict. Length and match are informative.",
            rules.name
        ));
    }
    if report.is_kind_guess {
        report.notes.push(format!(
            "{} is {}. Select another if incorrect.",
            rules.name,
            if board.guess(pair).is_some() {
                "inferred from its names and parts"
            } else {
                "assumed, neither names nor parts identify it"
            }
        ));
    }
    if solved.as_ref().is_some_and(|s| s.has_loose) {
        report.notes.push(
            "Part of the route has no plane beneath it and is a coarse estimate in the eye.".into(),
        );
    }
    if report.vias.iter().any(|v| v.is_left_out) {
        report
            .notes
            .push("Vias without a plane around them are not included in the eye.".into());
    }
    if !layout.has_stackup && layout.layers.len() > 2 {
        report.notes.push("The board file has no stackup of its own, so equal layer spacing is assumed. Enter it in KiCad (Board Setup, Physical Stackup).".into());
    }
    report.notes.push(format!("The eye covers the tracks with typical drivers and loads, including branches and vias with their stubs, and the loss of laminate and of copper with reverse-treated foil. {} transformers, ESD parts and jitter are not included and reduce it further. It is not a compliance test.",
        if far_end.is_some() { "Other connectors," } else { "Cables, connectors," }
    ));
    report
}

/// Drill the stubs, or go to a layer that leaves none.
fn advice_on_stubs(layout: &BoardLayout, way: &Way, open: f64) -> String {
    let stubs: Vec<(Crossing, bool)> = way
        .legs
        .iter()
        .flat_map(|leg| &leg.ways)
        .flat_map(|w| crossings(layout, w))
        .filter_map(|c| {
            let (mm, is_below) = stub_of(layout, &c);
            (mm >= SHORTEST_STUB_MM).then_some((c, is_below))
        })
        .collect();
    let Some(&(first, is_below)) = stubs.first() else {
        return String::new();
    };
    let inner = if is_below {
        first.layers[0].max(first.layers[1])
    } else {
        first.layers[0].min(first.layers[1])
    };
    format!(
        "Drill the stubs of {} vias from the {} to just before {}, which opens the eye to {:.0} %. A layer nearer to the {} would shorten them as well.",
        stubs.len(),
        if is_below { "bottom" } else { "top" },
        layout.layers[inner].name,
        open * 100.0,
        if is_below { "bottom" } else { "top" },
    )
}

/// Judge a pair, or find the one of the board that is worst off.
///
/// # Errors
/// If the board has no pair, or none of that name.
pub fn judge(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    question: &PairQuestion,
) -> Result<PairReport, String> {
    judge_while(doc, copper, question, &mut |_| true)
}

/// Like [`judge`]. `go_on` hears the share that is done, and stops the work by saying no.
///
/// # Errors
/// As for [`judge`], or [`super::STOPPED`].
pub fn judge_while(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    question: &PairQuestion,
    go_on: &mut dyn FnMut(f64) -> bool,
) -> Result<PairReport, String> {
    let board = Board::new(doc, copper);
    let pairs = board.pairs();
    if pairs.is_empty() {
        return Err(NONE.into());
    }
    let asked = match &question.net {
        Some(name) => Some(
            pairs
                .iter()
                .position(|p| p.names.contains(name))
                .ok_or_else(|| format!("{name} is not half of a pair with tracks"))?,
        ),
        None => None,
    };
    if question.in_3d {
        let a = asked.ok_or("Name a net to solve its vias in 3D")?;
        if !board.solve_windows(&pairs[a], go_on) {
            return Err(super::STOPPED.into());
        }
    }
    let mut all: Vec<(usize, PairReport)> = Vec::new();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    for (i, pair) in pairs.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        if !go_on(i as f64 / pairs.len() as f64) {
            return Err(super::STOPPED.into());
        }
        // Both sides of the same resistors are one pair.
        if asked != Some(i) && pair.nets.iter().any(|n| seen.contains(&n.0)) {
            continue;
        }
        seen.extend(pair.nets.iter().map(|n| n.0));
        seen.extend(
            pair.nets
                .iter()
                .filter_map(|n| board.beyond(*n))
                .map(|b| b.0 .0),
        );
        if i < PAIRS || asked == Some(i) {
            let said = question
                .kind
                .filter(|_| asked.is_none() || asked == Some(i))
                .or_else(|| {
                    let of = |n: &String| question.given.text(About::Net(n), figure::CARRIES);
                    PairKind::named(of(&pair.names[0]).or_else(|| of(&pair.names[1]))?)
                });
            let stored = question
                .cable_file
                .as_deref()
                .filter(|_| asked.is_none() || asked == Some(i))
                .or_else(|| {
                    let of = |n: &String| question.given.text(About::Net(n), figure::CABLE_FILE);
                    of(&pair.names[0]).or_else(|| of(&pair.names[1]))
                });
            let cable = stored.map(|s| (s, FarEnd::open(copper, s)));
            let found = judge_one(&board, pair, said, cable.as_ref().map(|c| (c.0, &c.1)));
            // Names alone, such as those of a supply, make no pair of two nets that go separate ways.
            let is_pair = (found.together > 0.5 && !feels_a_voltage(&pair.names[0]))
                || board.guess(pair).is_some()
                || said.is_some();
            if is_pair || asked == Some(i) {
                all.push((i, found));
            }
        }
    }
    if all.is_empty() {
        return Err(NONE.into());
    }
    let rows: Vec<PairRow> = all.iter().map(|r| r.1.row.clone()).collect();
    let chosen = asked
        .and_then(|a| all.iter().position(|r| r.0 == a))
        .or_else(|| {
            let eye = |r: &PairReport| r.row.eye.unwrap_or(1.0);
            (0..all.len()).max_by(|&a, &b| {
                rank(all[a].1.row.verdict)
                    .cmp(&rank(all[b].1.row.verdict))
                    .then(eye(&all[b].1).total_cmp(&eye(&all[a].1)))
                    // The first of equals.
                    .then(b.cmp(&a))
            })
        })
        .unwrap_or(0);
    let mut report = all.swap_remove(chosen).1;
    report.pairs = rows;
    if question.in_3d {
        let windows = report.vias.iter().map(|v| v.window.as_ref());
        report.notes.insert(0, super::window::note(windows));
    }
    if pairs.len() > PAIRS {
        report.notes.push(format!(
            "{} more pairs were not evaluated. Select one by its net.",
            pairs.len() - PAIRS
        ));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_give_fast_pairs_away() {
        for (net, kind) in [
            ("/SoM/PCIE1_TX_P", Some(PairKind::Pcie)),
            ("Ethernet Controller_PCIE1_TX_N", Some(PairKind::Pcie)),
            ("PCIE1_REFCLK_P", Some(PairKind::Lvds)),
            ("USB_C_USBSS_RX2_P", Some(PairKind::UsbSuper)),
            ("USB3_TX1+", Some(PairKind::UsbSuper)),
            ("USB3_D_P", None),
            ("USB_DP", None),
            ("Display_TMDS_CLK_N", Some(PairKind::Hdmi)),
            ("HDMI_AUX_P", None),
            ("DP1_TXD0_P", Some(PairKind::DisplayPort)),
            ("HDMI_DP1_TXD2_N", Some(PairKind::DisplayPort)),
            ("CSI_LANE0_P", Some(PairKind::Mipi)),
            ("SATA_RX_N", Some(PairKind::Sata)),
            ("LVDS_TX_P", None),
        ] {
            assert_eq!(fast_kind(net), kind, "{net}");
        }
        assert!(feels_a_voltage("Supply_MGTAVCC_SEN_+") && !feels_a_voltage("SENSOR_TX_P"));
        assert_eq!(usual_signal("USB_DP"), Some((3.3, 4e-9)));
        assert_eq!(usual_signal("PCIE_WAKE"), None);
        for kind in ["usb_super", "pcie", "sata", "hdmi", "display_port", "mipi"] {
            assert!(PairKind::named(kind).is_some(), "{kind}");
        }
    }
}
