//! Board checks: what is wrong or risky in this circuit, how it is known, and what to do about it.
//!
//! Two rules keep the answers honest. A voltage is only used if everything that sets it was
//! simulated. And a check that cannot be made is listed as such instead of passing.

mod abuse;
mod copper;
pub mod effects;
mod firmware;
mod layout;
mod parts;
mod power;
mod signals;
mod tree;
mod why;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use probio_core::signal::PlotData;
use probio_core::value::part_value_text;
use probio_core::{ComponentId, NetId};
use probio_kicad::{
    is_fitted, ChipLoad, ComponentClass, PinKind, PlacedPin, SchematicComponent, SchematicDocument,
};
use probio_mcu::{ChipStates, McuRunSpec};
use serde::{Deserialize, Serialize};

use crate::analyses::{
    audit_mcu_pin_stress, audit_soa_stress, CircuitLintFinding, SoaComponentReport, ValueChange,
};
use crate::copper::heat::{warm, Air, Heat, Source, Warmth};
use crate::copper::{BoardCopper, NetDrop};
use crate::deck::{sanitize_node_name, ModelNote, Rail, RailSource};
use crate::instruments::extract_real_component_vi;
pub use abuse::{Abuse, AbuseResult, Outcome as AbuseOutcome};
pub(crate) use copper::average;
pub use tree::{LimitedBy, Supply, SupplyFrom, Taker};
pub use why::{explain_net, Why, WhyStep};

use crate::regulators::{is_ground, pin_name, pins_of, regulator_output, stated_volts};

/// How a finding is known, from strongest to weakest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// Measured in the simulation.
    #[default]
    Simulated,
    /// Worked out from values and connections on the schematic.
    Calculated,
    /// Rests on a typical figure, because the schematic doesn't give the real one.
    Assumed,
}

/// Everything known about one run.
#[derive(Debug)]
pub struct CheckInput<'a> {
    pub doc: &'a SchematicDocument,
    /// Values being tried out and not yet written to the schematic.
    pub edits: &'a HashMap<ComponentId, String>,
    /// None if nothing was simulated.
    pub plot: Option<&'a PlotData>,
    pub ammeter_branches: &'a HashMap<String, String>,
    pub model_notes: &'a [ModelNote],
    pub rails: &'a [Rail],
    pub stress: &'a [SoaComponentReport],
    pub mcu_specs: &'a [McuRunSpec],
    /// How the chips with firmware fared, and those they talk to.
    pub chips: &'a ChipStates,
    /// What the user says chips draw.
    pub loads: &'a [ChipLoad],
    /// The board that goes with the schematic, if there is one.
    pub copper: Option<&'a BoardCopper>,
}

/// A supply of a chip whose current the simulation doesn't know by itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChipSupply {
    pub part: String,
    pub net: String,
    /// What the user said it draws.
    pub amps: Option<f64>,
}

/// What the copper does to the voltage at one pin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinDrop {
    /// Index into the schematic's pins.
    pub pin: u32,
    /// Relative to where the net gets its current from.
    pub volts: f64,
    /// Average current from the part into the net.
    pub amps: f64,
}

/// What a run sends through the copper of the board.
#[derive(Debug, Clone, Default)]
pub struct BoardFlows {
    pub nets: Vec<NetFlow>,
    pub heat: Vec<PartHeat>,
    /// Chips whose current, and so whose heat, is not known.
    pub unknown: Vec<String>,
}

impl BoardFlows {
    /// Everything that warms the board.
    #[must_use]
    pub fn heat_in(&self, copper: &BoardCopper) -> Heat {
        let board = &copper.layout;
        let parts = self
            .heat
            .iter()
            .filter_map(|h| Source::of_part(board, &h.part, h.watts));
        let mut heat = Heat {
            parts: parts.collect(),
            ..Heat::default()
        };
        for n in &self.nets {
            heat.tracks
                .extend(n.drop.tracks.iter().map(|f| (f.index, f.rms)));
            heat.vias
                .extend(n.drop.vias.iter().map(|f| (f.index, f.rms)));
            if let Some(c) = copper.net(n.net).as_ref() {
                heat.zones.extend(c.zone_heat(&n.drop));
            }
        }
        heat
    }

    /// How warm all of this makes the board in still air of so many °C.
    #[must_use]
    pub fn warmth(&self, copper: &BoardCopper, air_c: f64) -> Option<Warmth> {
        warm(&copper.layout, &self.heat_in(copper), Air::Still(air_c))
    }
}

/// One net, solved.
#[derive(Debug, Clone)]
pub struct NetFlow {
    /// Into the nets of the board.
    pub net: usize,
    /// On the schematic.
    pub name: String,
    /// The part its current comes from, or for ground, goes back to.
    pub source: String,
    pub drop: Arc<NetDrop>,
}

/// Average power a part turns into heat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartHeat {
    pub part: String,
    pub watts: f64,
}

/// Every part against the limits it has. Empty unless the run went over time.
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn stress_reports(
    doc: &SchematicDocument,
    plot: &PlotData,
    ammeter_branches: &HashMap<String, String>,
) -> Vec<SoaComponentReport> {
    if plot.is_complex || plot.x.len() < 4 {
        return Vec::new();
    }
    doc.components
        .iter()
        .filter(|c| !c.is_power_symbol() && !c.is_pwr_flag())
        .map(|comp| {
            let (v, i) = extract_real_component_vi(doc, comp, plot, ammeter_branches);
            audit_soa_stress(comp, &plot.x, &v, &i)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictLevel {
    Problem,
    Risk,
    Clear,
    /// Too little of the circuit runs to say anything.
    Unknown,
}

/// The answer in one line, and what it does not cover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub level: VerdictLevel,
    pub headline: String,
    pub detail: String,
}

/// One kind of check and how much of the board it looked at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckCoverage {
    pub title: String,
    pub checked: usize,
    /// What it could not look at, and why.
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardReport {
    pub verdict: Verdict,
    /// Most serious first.
    pub findings: Vec<CircuitLintFinding>,
    pub coverage: Vec<CheckCoverage>,
    pub supplies: Vec<ChipSupply>,
    pub copper: Vec<PinDrop>,
    /// Every supply, from the inputs down.
    pub power: Vec<Supply>,
    /// For drawing the board. Too much to send along with every run.
    #[serde(skip)]
    pub flows: BoardFlows,
}

/// Lowest, highest and final voltage of a net.
#[derive(Debug, Clone, Copy)]
struct Level {
    min: f64,
    max: f64,
    settled: f64,
    basis: Basis,
}

impl Level {
    const fn steady(v: f64, basis: Basis) -> Self {
        Self {
            min: v,
            max: v,
            settled: v,
            basis,
        }
    }
}

/// All units of one chip.
struct Chip<'a> {
    part: &'a str,
    units: Vec<&'a SchematicComponent>,
    class: ComponentClass,
}

impl<'a> Chip<'a> {
    fn pins(&'a self, doc: &'a SchematicDocument) -> impl Iterator<Item = &'a PlacedPin> + 'a {
        self.units.iter().flat_map(|u| pins_of(doc, u))
    }

    /// Reference of the unit that is drawn, which is what a click goes to.
    fn reference(&self) -> &'a str {
        &self.units[0].reference
    }
}

struct Board<'a> {
    input: &'a CheckInput<'a>,
    doc: &'a SchematicDocument,
    class: Vec<ComponentClass>,
    fitted: Vec<bool>,
    chips: Vec<Chip<'a>>,
    /// Nets whose simulated voltage depends on a part that was not simulated.
    doubtful: HashSet<NetId>,
    /// Nets a source on the sheet holds, as on a test bench.
    bench: HashSet<NetId>,
    findings: Vec<CircuitLintFinding>,
    coverage: Vec<CheckCoverage>,
}

const PROBLEM: &str = "ERROR";
const RISK: &str = "WARN";
const NOTE: &str = "INFO";

/// A finding still being written. `why` is the evidence, `fix` what to do.
struct Draft<'a> {
    rule: &'static str,
    severity: &'static str,
    basis: Basis,
    reference: &'a str,
    headline: String,
    why: String,
    fix: String,
}

impl<'a> Board<'a> {
    fn new(input: &'a CheckInput<'a>) -> Self {
        let doc = input.doc;
        let class: Vec<_> = doc
            .components
            .iter()
            .map(|c| {
                // Fuses and net ties pass current on as a closed switch does.
                if c.pins.len() == 2 && crate::parts::conducts(c) {
                    ComponentClass::Switch
                } else {
                    ComponentClass::classify(c)
                }
            })
            .collect();
        let fitted: Vec<_> = doc
            .components
            .iter()
            .map(|c| is_fitted(c) && !c.is_power_symbol() && !c.is_pwr_flag())
            .collect();
        let mut chips: Vec<Chip<'a>> = Vec::new();
        let mut chip_index: HashMap<&str, usize> = HashMap::new();
        for (i, comp) in doc.components.iter().enumerate() {
            let named_chip = ["U", "IC"].iter().any(|p| {
                comp.reference
                    .strip_prefix(p)
                    .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
            });
            let is_chip = named_chip
                || matches!(
                    class[i],
                    ComponentClass::Mcu
                        | ComponentClass::OpAmp
                        | ComponentClass::Comparator
                        | ComponentClass::Regulator
                );
            if !fitted[i] || !is_chip {
                continue;
            }
            if let Some(&k) = chip_index.get(comp.part.as_str()) {
                chips[k].units.push(comp);
            } else {
                chip_index.insert(&comp.part, chips.len());
                chips.push(Chip {
                    part: &comp.part,
                    units: vec![comp],
                    class: class[i],
                });
            }
        }
        let bench = doc
            .components
            .iter()
            .zip(&class)
            .filter(|(_, c)| **c == ComponentClass::Source)
            .flat_map(|(c, _)| pins_of(doc, c))
            .filter_map(|p| p.net)
            .filter(|n| !is_ground(doc, *n))
            .collect();
        let mut board = Self {
            input,
            doc,
            class,
            fitted,
            chips,
            doubtful: HashSet::new(),
            bench,
            findings: Vec::new(),
            coverage: Vec::new(),
        };
        board.doubtful = board.find_doubtful_nets();
        board
    }

    /// Start at every pin where a part that was left out could set the voltage, and follow the
    /// parts that would carry it, up to nets that something firm holds.
    fn find_doubtful_nets(&self) -> HashSet<NetId> {
        let doc = self.doc;
        let missing: HashSet<ComponentId> = self
            .input
            .model_notes
            .iter()
            .filter(|n| n.left_out)
            .map(|n| n.component)
            .collect();
        let mut firm = self.bench.clone();
        for net in &doc.nets {
            if net.is_ground
                || self
                    .rail(net.id)
                    .is_some_and(|r| r.from != RailSource::Unknown)
            {
                firm.insert(net.id);
            }
        }
        for (i, comp) in doc.components.iter().enumerate() {
            if self.class[i] == ComponentClass::Regulator && !missing.contains(&comp.id) {
                firm.extend(regulator_output(doc, comp));
            }
        }
        let mut seen = HashSet::new();
        let mut todo = Vec::new();
        for comp in doc.components.iter().filter(|c| missing.contains(&c.id)) {
            // A crystal's pins have no steady voltage of their own to be wrong about.
            if comp.lib_id.to_ascii_uppercase().contains("CRYSTAL") {
                continue;
            }
            todo.extend(
                pins_of(doc, comp)
                    .filter(|p| !p.kind.only_listens())
                    .filter_map(|p| p.net),
            );
        }
        // A supply that nothing feeds reads 0 V, and so does all it should power.
        todo.extend(
            doc.nets
                .iter()
                .filter(|n| {
                    self.rail(n.id)
                        .is_some_and(|r| r.from == RailSource::Unknown)
                        && self.is_dead(n.id)
                })
                .map(|n| n.id),
        );
        while let Some(net) = todo.pop() {
            if firm.contains(&net) || !seen.insert(net) {
                continue;
            }
            for pin in self.pins_on(net) {
                let k = pin.component.0 as usize;
                if self.fitted[k]
                    && !matches!(
                        self.class[k],
                        ComponentClass::DnpMechanical
                            | ComponentClass::Capacitor
                            | ComponentClass::Subcircuit
                            | ComponentClass::Regulator
                            | ComponentClass::Source
                    )
                {
                    todo.extend(pins_of(doc, &doc.components[k]).filter_map(|p| p.net));
                }
            }
        }
        seen
    }

    fn pins_on(&self, net: NetId) -> impl Iterator<Item = &'a PlacedPin> + 'a {
        let doc = self.doc;
        doc.nets
            .get(net.0 as usize)
            .into_iter()
            .flat_map(|n| n.pins.iter())
            .filter_map(move |p| doc.pins.get(p.0 as usize))
    }

    /// Pins of parts that are really on the board, power symbols not counted.
    fn fitted_pins_on(&self, net: NetId) -> impl Iterator<Item = &'a PlacedPin> + '_ {
        self.pins_on(net)
            .filter(|p| self.fitted[p.component.0 as usize])
    }

    fn net_name(&self, net: NetId) -> &'a str {
        self.doc
            .nets
            .get(net.0 as usize)
            .map_or("", |n| n.name.as_str())
    }

    /// The net's name, or a pin on it when KiCad gave it none: `the net at U3 VREF`.
    fn describe(&self, net: NetId) -> Cow<'a, str> {
        match self.doc.nets.get(net.0 as usize) {
            Some(n) if !n.is_unnamed() => Cow::Borrowed(n.name.as_str()),
            _ => {
                let part =
                    |p: &PlacedPin| self.doc.components[p.component.0 as usize].part.as_str();
                // A pin of a chip says more than one of a resistor.
                let pin = self
                    .fitted_pins_on(net)
                    .min_by_key(|p| !(part(p).starts_with('U') || part(p).starts_with("IC")));
                pin.map_or(Cow::Borrowed("this net"), |p| {
                    let part = part(p);
                    Cow::Owned(
                        if matches!(p.name.as_str(), "" | "~") || p.name == p.number {
                            format!("the net at {part} pin {}", p.number)
                        } else {
                            format!("the net at {part} {}", p.name)
                        },
                    )
                })
            }
        }
    }

    /// It has no voltage, or it is a negative supply that chips pull up because nothing feeds it.
    fn is_dead(&self, net: NetId) -> bool {
        self.raw_level(net).is_some_and(|l| {
            (l.max.abs() < 0.01 && l.min.abs() < 0.01)
                || (l.min > 0.0 && self.net_name(net).trim_start_matches('/').starts_with('-'))
        })
    }

    fn rail(&self, net: NetId) -> Option<&'a Rail> {
        let name = self.net_name(net);
        self.input.rails.iter().find(|r| r.net == name)
    }

    /// What the simulation gives for a net over time.
    fn waveform(&self, net: NetId) -> Option<Cow<'a, [f64]>> {
        let plot = self.input.plot.filter(|p| !p.is_complex)?;
        let name = self.net_name(net);
        let node = sanitize_node_name(name);
        let trace = plot
            .find_trace(name)
            .or_else(|| plot.find_trace(&node))
            .or_else(|| plot.find_trace(&format!("v({node})")))?;
        Some(trace.values.as_real())
    }

    /// The simulated voltage as it is, trustworthy or not.
    fn raw_level(&self, net: NetId) -> Option<Level> {
        let ys = self.waveform(net)?;
        let (min, max) = ys
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
                (lo.min(v), hi.max(v))
            });
        // The end of the run, without the last ripple.
        let tail = &ys[ys.len() - (ys.len() / 10).max(1).min(ys.len())..];
        if tail.is_empty() {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let settled = tail.iter().sum::<f64>() / tail.len() as f64;
        Some(Level {
            min,
            max,
            settled,
            basis: Basis::Simulated,
        })
    }

    /// The simulated voltage, if everything that sets it was simulated.
    fn simulated(&self, net: NetId) -> Option<Level> {
        if self.doubtful.contains(&net) {
            return None;
        }
        self.raw_level(net)
    }

    /// Best knowledge of a net's voltage: simulated, given, or stated by its name.
    fn level(&self, net: NetId) -> Option<Level> {
        if is_ground(self.doc, net) {
            return Some(Level::steady(0.0, Basis::Calculated));
        }
        if let Some(v) = self.rail(net).and_then(|r| r.volts) {
            return Some(Level::steady(v, Basis::Calculated));
        }
        self.simulated(net)
            .filter(|l| l.max.abs() > 0.05)
            .or_else(|| {
                stated_volts(self.net_name(net)).map(|v| Level::steady(v, Basis::Calculated))
            })
    }

    fn report(&mut self, d: Draft) {
        self.add(d, None, Vec::new());
    }

    /// Report something that other values would settle.
    fn report_with(&mut self, d: Draft, remedy: Vec<ValueChange>) {
        self.add(d, None, remedy);
    }

    /// Report something about one place on the board.
    fn report_at(&mut self, d: Draft, place: [f64; 2]) {
        self.add(d, Some(place), Vec::new());
    }

    fn add(&mut self, d: Draft, place: Option<[f64; 2]>, remedy: Vec<ValueChange>) {
        self.findings.push(CircuitLintFinding {
            reference: d.reference.to_string(),
            severity: d.severity.to_string(),
            headline: d.headline,
            explanation: d.why,
            rule: d.rule.to_string(),
            basis: d.basis,
            fix: d.fix,
            place,
            remedy,
        });
    }

    fn cover(&mut self, title: &str, checked: usize, skipped: Vec<String>) {
        if checked > 0 || !skipped.is_empty() {
            self.coverage.push(CheckCoverage {
                title: title.to_string(),
                checked,
                skipped,
            });
        }
    }

    /// The pin takes power in: by its type, or by its name in symbols that don't state one.
    fn is_supply_pin(&self, pin: &PlacedPin) -> bool {
        if pin.net.is_some_and(|n| is_ground(self.doc, n)) {
            return false;
        }
        let name = pin_name(pin);
        if ["GND", "VSS", "EP", "PAD", "VEE", "V-", "GROUND"]
            .iter()
            .any(|g| name.starts_with(g))
        {
            return false;
        }
        // A resistor there sets a current. Symbols often call it a supply.
        if ["RREF", "RCAL", "REXT", "RBIAS", "RSET"]
            .iter()
            .any(|r| name.contains(r))
        {
            return false;
        }
        match pin.kind {
            PinKind::PowerIn => true,
            PinKind::Unspecified | PinKind::Passive => {
                ["VCC", "VDD", "AVCC", "AVDD", "DVDD", "IOVDD", "VDDIO"]
                    .iter()
                    .any(|v| {
                        name.strip_prefix(v)
                            .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_alphanumeric()))
                    })
            }
            _ => false,
        }
    }

    /// Supply voltage of a chip that has only one.
    fn single_supply(&self, chip: &Chip) -> Option<f64> {
        let mut volts: Option<f64> = None;
        for pin in chip.pins(self.doc).filter(|p| self.is_supply_pin(p)) {
            let v = self.level(pin.net?)?.max;
            match volts {
                None => volts = Some(v),
                Some(known) if (known - v).abs() > 0.2 => return None,
                Some(_) => {}
            }
        }
        volts.filter(|v| *v >= 1.0)
    }

    fn verdict(&self) -> Verdict {
        let count = |s: &str| self.findings.iter().filter(|f| f.severity == s).count();
        let (problems, risks) = (count(PROBLEM), count(RISK));
        let plural = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
        // Chips first: a clamp diode that is left out matters less.
        let mut missing: Vec<(bool, &str)> = Vec::new();
        for note in self.input.model_notes.iter().filter(|n| n.left_out) {
            let Some(comp) = self.doc.components.get(note.component.0 as usize) else {
                continue;
            };
            // A crystal has a check of its own, and drives nothing that is judged.
            if comp.lib_id.to_ascii_uppercase().contains("CRYSTAL") {
                continue;
            }
            let minor = !self.chips.iter().any(|c| c.part == comp.part);
            if !missing.iter().any(|(_, r)| *r == comp.part) {
                missing.push((minor, &comp.part));
            }
        }
        missing.sort_by_key(|(minor, _)| *minor);
        let missing: Vec<&str> = missing.into_iter().map(|(_, r)| r).collect();
        let mut gaps = Vec::new();
        if self.input.plot.is_some_and(|p| p.is_complex) {
            gaps.push(
                "An AC run has no steady voltages, so supplies, limits and heat are not checked. Run Transient for those."
                    .to_string(),
            );
        }
        let unfed: Vec<&str> = self
            .input
            .rails
            .iter()
            .filter(|r| r.from == RailSource::Unknown)
            .filter(|r| {
                self.doc
                    .nets
                    .iter()
                    .any(|n| n.name == r.net && self.is_dead(n.id))
            })
            .map(|r| r.net.as_str())
            .collect();
        if !unfed.is_empty() {
            gaps.push(format!(
                "Nothing feeds {}, so what {} is not checked.",
                list(&unfed),
                if unfed.len() == 1 {
                    "it powers"
                } else {
                    "they power"
                }
            ));
        }
        if !missing.is_empty() {
            gaps.push(format!(
                "{} {} not simulated, so what {} is not checked.",
                list(&missing),
                if missing.len() == 1 { "is" } else { "are" },
                if missing.len() == 1 {
                    "it drives"
                } else {
                    "they drive"
                }
            ));
        }
        let detail = gaps.join(" ");
        // With no voltage anywhere, silence means nothing.
        let dead = self.input.plot.is_some_and(|p| !p.is_complex)
            && self
                .doc
                .nets
                .iter()
                .filter(|n| !n.is_ground)
                .filter_map(|n| self.raw_level(n.id))
                .all(|l| l.max.abs() < 0.01 && l.min.abs() < 0.01);
        let (level, headline) = if problems > 0 && risks > 0 {
            (
                VerdictLevel::Problem,
                format!(
                    "{} and {}",
                    plural(problems, "problem"),
                    plural(risks, "risk")
                ),
            )
        } else if problems > 0 {
            (VerdictLevel::Problem, plural(problems, "problem"))
        } else if dead {
            (
                VerdictLevel::Unknown,
                "No supply drives this circuit".to_string(),
            )
        } else if risks == 0 && self.coverage.iter().all(|c| c.checked == 0) {
            (
                VerdictLevel::Unknown,
                "No checks apply to this run".to_string(),
            )
        } else if risks > 0 {
            (
                VerdictLevel::Risk,
                format!("No problems, {}", plural(risks, "risk")),
            )
        } else {
            (
                VerdictLevel::Clear,
                if detail.is_empty() {
                    "No problems found"
                } else {
                    "No problems found by the checks that ran"
                }
                .to_string(),
            )
        };
        Verdict {
            level,
            headline,
            detail,
        }
    }
}

/// Check the whole board.
#[must_use]
pub fn check_board(input: &CheckInput) -> BoardReport {
    let mut board = Board::new(input);
    power::check(&mut board);
    signals::check(&mut board);
    parts::check(&mut board);
    let (copper, flows) = copper::check(&mut board);
    layout::check(&mut board);
    let supplies = copper::chip_supplies(&board);
    let power = tree::check(&mut board);
    if let Some(plot) = input.plot.filter(|p| !p.is_complex) {
        board
            .findings
            .extend(audit_mcu_pin_stress(plot, input.mcu_specs));
        board.cover("Microcontroller pins", input.mcu_specs.len(), Vec::new());
        firmware::check(&mut board);
    }
    let rank = |f: &CircuitLintFinding| match f.severity.as_str() {
        PROBLEM => 0,
        RISK => 1,
        _ => 2,
    };
    board.findings.sort_by_key(rank);
    BoardReport {
        verdict: board.verdict(),
        findings: board.findings,
        coverage: board.coverage,
        supplies,
        copper,
        power,
        flows,
    }
}

/// `U1`, `U1 and U2`, or `U1, U2 and 3 more`.
fn list(items: &[impl AsRef<str>]) -> String {
    match items {
        [] => String::new(),
        [a] => a.as_ref().to_string(),
        [a, b] => format!("{} and {}", a.as_ref(), b.as_ref()),
        [a, b, c] => format!("{}, {} and {}", a.as_ref(), b.as_ref(), c.as_ref()),
        [a, b, rest @ ..] => format!("{}, {} and {} more", a.as_ref(), b.as_ref(), rest.len()),
    }
}

/// A part with another value.
fn change(part: &str, value: f64) -> ValueChange {
    ValueChange {
        part: part.to_string(),
        value: part_value_text(value),
    }
}

fn volts(v: f64) -> String {
    probio_core::value::format_engineering(v, probio_core::Unit::Volt)
}

fn amps(v: f64) -> String {
    probio_core::value::format_engineering(v, probio_core::Unit::Ampere)
}

fn watts(v: f64) -> String {
    probio_core::value::format_engineering(v, probio_core::Unit::Watt)
}

/// Group findings about the same thing, keeping the order of the sheet.
type Grouped<K, V> = BTreeMap<K, Vec<V>>;
