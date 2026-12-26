//! Creepage and clearance between nets that differ by a high voltage, and across parts that
//! isolate.
//!
//! What a distance has to be follows from a standard, the pollution, the material and the grade of
//! insulation. Probio measures, and holds the result against the distance that the user gives.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;

use probio_core::signal::PlotData;
use probio_kicad::schema::is_fitted;
use probio_kicad::{
    figure, About, Assumptions, ComponentClass, SchematicComponent, SchematicDocument,
};
use serde::Serialize;

use super::distances::{Surface, Way};
use super::emission::nets_on_board;
use super::switching::LoopVerdict;
use super::BoardCopper;
use crate::regulators::{pins_of, stated_volts};

/// From here on the distance between two nets is looked at, unless the user says otherwise.
pub const USUAL_FROM_VOLTS: f64 = 60.0;
/// What a cut-out has to be wide to count, unless the board or the user says otherwise.
pub const USUAL_GROOVE_MM: f64 = 1.0;
/// Ways are looked for up to here if no distance is asked for.
const REACH_MM: f64 = 10.0;
/// Nets of one circuit that get a line of their own.
const MOST: usize = 3;

/// The least distances that the user asks for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Need {
    pub creepage_mm: Option<f64>,
    pub clearance_mm: Option<f64>,
}

impl Need {
    fn reach(self) -> f64 {
        let most = self.creepage_mm.into_iter().chain(self.clearance_mm);
        most.fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.max(b))))
            .map_or(REACH_MM, |mm| mm * 1.5 + 1.0)
    }
}

/// Two groups of nets, and how far their copper is apart.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Gap {
    /// Parts that isolate one from the other. None within one circuit.
    pub across: Vec<String>,
    /// The two nets that are closest.
    pub nets: [String; 2],
    /// Highest voltage between them, if it is known.
    pub volts: Option<f64>,
    pub need: Need,
    /// None if they are further apart than was looked for.
    pub creepage: Option<Way>,
    pub clearance: Option<Way>,
    /// How far was looked.
    pub reach_mm: f64,
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    /// All nets of both groups, for a rule in KiCad.
    #[serde(skip)]
    pub groups: [Vec<String>; 2],
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Insulation {
    /// The worst first.
    pub gaps: Vec<Gap>,
    pub left_out: Vec<String>,
}

/// Parts between two groups of nets, the groups, their voltage, and what is asked of them.
type Ask = (Vec<String>, [Vec<usize>; 2], Option<f64>, Need);

/// Groups of nets that are joined through parts.
struct Joined(Vec<usize>);

impl Joined {
    fn root(&mut self, k: usize) -> usize {
        let mut at = k;
        while self.0[at] != at {
            self.0[at] = self.0[self.0[at]];
            at = self.0[at];
        }
        at
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b)] = a.min(b);
    }
}

/// What the description of a part that isolates says. A resistor network has "isolated" elements too.
const ISOLATING: [&str; 10] = [
    "optocoupler",
    "photocoupler",
    "galvanic",
    "digital isolator",
    "isolated dc",
    "isolated ac",
    "isolated gate",
    "isolated amplifier",
    "isolated rs",
    "isolated can",
];

fn isolates(comp: &SchematicComponent, given: &Assumptions) -> bool {
    if let Some(said) = given.flag(About::Part(&comp.part), figure::ISOLATES) {
        return said;
    }
    let library = comp
        .lib_id
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    let about = comp.about.to_ascii_lowercase();
    let is_plug = comp.reference.starts_with(['J', 'P']);
    !is_plug
        && (ComponentClass::classify(comp) == ComponentClass::Transformer
            || ["ISOLATOR", "RELAY", "CONVERTER_ACDC", "TRANSFORMER"].contains(&library.as_str())
            || ISOLATING.iter().any(|word| about.contains(word)))
}

/// The nets on each side of a part that isolates: its units, or the left and the right of its
/// symbol, which is how such parts are drawn.
fn sides(doc: &SchematicDocument, part: &str) -> [BTreeSet<usize>; 2] {
    let mut out = [BTreeSet::new(), BTreeSet::new()];
    let units: Vec<&SchematicComponent> =
        doc.components.iter().filter(|c| c.part == part).collect();
    for comp in &units {
        let drawn = doc
            .lib_symbols
            .get(&comp.symbol)
            .or_else(|| doc.lib_symbols.get(&comp.lib_id));
        let x = |number: &str| {
            drawn
                .and_then(|s| s.pins.iter().find(|p| p.number == number))
                .map_or(0.0, |p| p.x)
        };
        let all: Vec<(f64, usize)> = pins_of(doc, comp)
            .filter_map(|p| Some((x(&p.number), p.net?.0 as usize)))
            .collect();
        let low = all.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
        let high = all.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
        for (x, net) in all {
            let side = if units.len() > 1 {
                usize::from(comp.unit != units[0].unit)
            } else {
                usize::from(2.0 * x > low + high)
            };
            out[side].insert(net);
        }
    }
    out
}

/// What is known about the voltages of a design.
struct Volts<'a> {
    doc: &'a SchematicDocument,
    given: &'a Assumptions,
    traces: BTreeMap<usize, Vec<f64>>,
}

impl<'a> Volts<'a> {
    fn new(doc: &'a SchematicDocument, plot: Option<&PlotData>, given: &'a Assumptions) -> Self {
        let mut traces = BTreeMap::new();
        for (k, net) in doc.nets.iter().enumerate() {
            let run = plot.filter(|p| !p.is_complex && !net.is_ground);
            if let Some(v) = run.and_then(|p| p.trace_real(&net.name).ok()) {
                traces.insert(k, v);
            }
        }
        Self { doc, given, traces }
    }

    /// Said by the user or by the name of the net.
    fn stated(&self, net: usize) -> Option<f64> {
        let n = &self.doc.nets[net];
        let said = self.given.number(About::Net(&n.name), figure::PEAK_VOLTS);
        said.or_else(|| n.is_ground.then_some(0.0))
            .or_else(|| stated_volts(&n.name))
    }

    /// The highest voltage between two nets. The larger of what a run shows and what was stated.
    fn between(&self, a: usize, b: usize) -> Option<f64> {
        let stated = self
            .stated(a)
            .zip(self.stated(b))
            .map(|(a, b)| (a - b).abs());
        let is_ground = |n: usize| self.doc.nets[n].is_ground;
        let most = |v: &[f64]| v.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
        let run = match (self.traces.get(&a), self.traces.get(&b)) {
            (Some(x), Some(y)) => Some(
                x.iter()
                    .zip(y)
                    .fold(0.0_f64, |m, (x, y)| m.max((x - y).abs())),
            ),
            (Some(x), None) if is_ground(b) => Some(most(x)),
            (None, Some(y)) if is_ground(a) => Some(most(y)),
            _ => None,
        };
        match (stated, run) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// The highest voltage that appears on any of some nets.
    fn highest(&self, nets: &[usize]) -> Option<f64> {
        let ground = self.doc.nets.iter().position(|n| n.is_ground);
        nets.iter()
            .filter_map(|&n| {
                let run = ground.and_then(|g| self.between(n, g));
                run.or(self.stated(n).map(f64::abs))
            })
            .fold(None, |a: Option<f64>, b| Some(a.map_or(b, |a| a.max(b))))
    }
}

/// Circuits that only parts which isolate lie between, by net. With those parts for each two.
fn circuits(
    doc: &SchematicDocument,
    given: &Assumptions,
) -> (Vec<usize>, BTreeMap<[usize; 2], Vec<String>>) {
    let mut all = Joined((0..doc.nets.len()).collect());
    let mut between: Vec<(String, [BTreeSet<usize>; 2])> = Vec::new();
    let mut capacitors = Vec::new();
    for comp in doc.components.iter().filter(|c| is_fitted(c)) {
        let nets: Vec<usize> = pins_of(doc, comp)
            .filter_map(|p| Some(p.net?.0 as usize))
            .collect();
        if isolates(comp, given) {
            if between.iter().all(|b| b.0 != comp.part) {
                let both = sides(doc, &comp.part);
                // Its pins on one side belong to one circuit.
                for side in &both {
                    for (&a, &b) in side.iter().zip(side.iter().skip(1)) {
                        all.join(a, b);
                    }
                }
                between.push((comp.part.clone(), both));
            }
        } else if ComponentClass::classify(comp) == ComponentClass::Capacitor {
            capacitors.push(nets);
        } else if !comp.reference.starts_with(['J', 'P', 'X', 'H', '#']) {
            // Pins of a plug have nothing to do with each other.
            for pair in nets.windows(2) {
                all.join(pair[0], pair[1]);
            }
        }
    }
    let apart = |all: &mut Joined| -> BTreeMap<[usize; 2], Vec<String>> {
        let mut out: BTreeMap<[usize; 2], Vec<String>> = BTreeMap::new();
        for (part, [one, other]) in &between {
            for (&a, &b) in one.iter().flat_map(|a| other.iter().map(move |b| (a, b))) {
                let (a, b) = (all.root(a), all.root(b));
                let parts = out.entry([a.min(b), a.max(b)]).or_default();
                if a != b && !parts.contains(part) {
                    parts.push(part.clone());
                }
            }
        }
        out.retain(|_, parts| !parts.is_empty());
        out
    };
    // A capacitor joins what is not kept apart on purpose.
    for nets in capacitors {
        for pair in nets.windows(2) {
            let (a, b) = (all.root(pair[0]), all.root(pair[1]));
            if a != b && !apart(&mut all).contains_key(&[a.min(b), a.max(b)]) {
                all.join(a, b);
            }
        }
    }
    let between = apart(&mut all);
    let of = (0..doc.nets.len()).map(|k| all.root(k)).collect();
    (of, between)
}

fn millimetres(mm: f64) -> String {
    format!("{mm:.2} mm")
}

/// Everything worth a look, measured on the board.
pub fn judge_while(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    plot: Option<&PlotData>,
    given: &Assumptions,
    go_on: &mut dyn FnMut() -> bool,
) -> Option<Insulation> {
    let mut out = Insulation::default();
    let board = &copper.layout;
    let asked = |name: &str| given.number(About::Board, name);
    let isolation = Need {
        creepage_mm: asked(figure::ISOLATION_CREEPAGE_MM),
        clearance_mm: asked(figure::ISOLATION_CLEARANCE_MM),
    };
    let working = Need {
        creepage_mm: asked(figure::WORKING_CREEPAGE_MM),
        clearance_mm: asked(figure::WORKING_CLEARANCE_MM),
    };
    let from_volts = asked(figure::WORKING_FROM_VOLTS).unwrap_or(USUAL_FROM_VOLTS);
    let volts = Volts::new(doc, plot, given);
    let on_board = nets_on_board(doc, board);
    let place = |net: usize| on_board.get(&doc.nets[net].id.0).copied();
    let (circuit, isolated) = circuits(doc, given);
    let of_circuit =
        |c: usize| -> Vec<usize> { (0..circuit.len()).filter(|&n| circuit[n] == c).collect() };

    // Which pairs of groups are worth it is known before anything is measured.
    let mut asks: Vec<Ask> = Vec::new();
    for ([a, b], parts) in isolated {
        let groups = [of_circuit(a), of_circuit(b)];
        let known = [volts.highest(&groups[0]), volts.highest(&groups[1])];
        let most = known[0].into_iter().chain(known[1]).fold(0.0, f64::max);
        // Both sides are low, so it isolates for another reason.
        if known.iter().all(Option::is_some) && most < from_volts && isolation == Need::default() {
            continue;
        }
        let seen = (most >= from_volts).then_some(most);
        asks.push((parts, groups, seen, isolation));
    }
    for a in 0..doc.nets.len() {
        let mut most = 0.0_f64;
        let others: Vec<usize> = (a + 1..doc.nets.len())
            .filter(|&b| circuit[a] == circuit[b])
            .filter(|&b| {
                let v = volts.between(a, b).unwrap_or(0.0);
                most = most.max(if v >= from_volts { v } else { 0.0 });
                v >= from_volts
            })
            .collect();
        if !others.is_empty() {
            asks.push((Vec::new(), [vec![a], others], Some(most), working));
        }
    }
    if asks.is_empty() {
        out.left_out.push(format!(
            "No nets with {from_volts:.0} V or more between them, and no part that isolates, are known"
        ));
        return Some(out);
    }
    let groove = asked(figure::GROOVE_MM)
        .or(copper.groove_mm)
        .unwrap_or(USUAL_GROOVE_MM);
    let surface = Surface::new(board, groove);
    if !surface.has_outline() {
        out.left_out
            .push("The board has no closed outline, so ways over its edges are missing".into());
    }
    for (across, groups, seen, need) in asks {
        if !go_on() {
            return None;
        }
        let placed = |nets: &[usize]| {
            nets.iter()
                .filter_map(|&n| place(n))
                .collect::<HashSet<_>>()
        };
        let [one, other] = [placed(&groups[0]), placed(&groups[1])];
        if one.is_empty() || other.is_empty() || !one.is_disjoint(&other) {
            continue;
        }
        let reach = need.reach();
        let apart = surface.between(&one, &other, reach);
        let of_schematic = |board_net: usize| {
            groups
                .iter()
                .flatten()
                .copied()
                .find(|&n| place(n) == Some(board_net))
        };
        if need == Need::default() && apart.creepage.is_none() && apart.clearance.is_none() {
            if !across.is_empty() {
                out.left_out.push(format!(
                    "Isolation across {}: more than {reach:.0} mm",
                    across.join(", ")
                ));
            }
            continue;
        }
        let nearest = apart.creepage.as_ref().or(apart.clearance.as_ref());
        let ends = nearest.map(|w| w.nets.map(of_schematic));
        let ends = match ends {
            Some([Some(a), Some(b)]) => [a, b],
            _ => [groups[0][0], groups[1][0]],
        };
        // Within a circuit the voltage is that of the two that are closest.
        let v = if across.is_empty() {
            volts.between(ends[0], ends[1]).or(seen)
        } else {
            seen
        };
        let name = |n: usize| doc.nets[n].name.clone();
        let mut gap = Gap {
            across,
            nets: ends.map(name),
            volts: v,
            need,
            creepage: apart.creepage,
            clearance: apart.clearance,
            reach_mm: reach,
            verdict: LoopVerdict::Good,
            headline: String::new(),
            because: String::new(),
            todo: String::new(),
            groups: groups.map(|g| {
                let known = g.into_iter().filter_map(place);
                known.map(|n| board.nets[n].clone()).collect()
            }),
        };
        say(&mut gap);
        out.gaps.push(gap);
    }
    let share = |g: &Gap| {
        let part = |have: &Option<Way>, need: Option<f64>| {
            let have = have.as_ref().map_or(g.reach_mm, |w| w.mm);
            have / need.unwrap_or(REACH_MM)
        };
        part(&g.creepage, g.need.creepage_mm).min(part(&g.clearance, g.need.clearance_mm))
    };
    out.gaps.sort_by(|a, b| {
        (super::review::rank(a.verdict), !a.across.is_empty())
            .cmp(&(super::review::rank(b.verdict), !b.across.is_empty()))
            .then(share(a).total_cmp(&share(b)))
    });
    // One line for each thing to do. The rest of a circuit is told by its worst nets.
    let mut within = 0;
    let before = out.gaps.len();
    out.gaps.retain(|g| {
        within += usize::from(g.across.is_empty());
        !g.across.is_empty() || within <= MOST
    });
    if out.gaps.len() < before {
        out.left_out.push(format!(
            "{} more nets with {from_volts:.0} V or more to another, at larger distances",
            before - out.gaps.len()
        ));
    }
    Some(out)
}

/// The verdict of a gap, and what it says.
fn say(g: &mut Gap) {
    let kinds = [
        ("creepage", &g.creepage, g.need.creepage_mm),
        ("clearance", &g.clearance, g.need.clearance_mm),
    ];
    let short = kinds.iter().filter_map(|(kind, way, need)| {
        let (way, need) = (way.as_ref()?, (*need)?);
        (way.mm < need - 1e-6).then_some((*kind, way.mm, need))
    });
    let short: Vec<_> = short.collect();
    let whom = if g.across.is_empty() {
        format!("{} and {}", g.nets[0], g.nets[1])
    } else {
        format!("Isolation across {}", g.across.join(", "))
    };
    let volts = g
        .volts
        .map_or_else(String::new, |v| format!(" at up to {v:.0} V"));
    let has = |(kind, way, _): &(&str, &Option<Way>, Option<f64>)| {
        way.as_ref().map_or_else(
            || format!("more than {:.0} mm {kind}", g.reach_mm),
            |w| format!("{} {kind}", millimetres(w.mm)),
        )
    };
    let both = format!("{}, {}", has(&kinds[0]), has(&kinds[1]));
    let is_asked = g.need != Need::default();
    (g.verdict, g.headline) = if let Some((kind, mm, need)) = short.first() {
        (
            LoopVerdict::Bad,
            format!(
                "{whom}: {} {kind}, {} required",
                millimetres(*mm),
                millimetres(*need)
            ),
        )
    } else if is_asked {
        (LoopVerdict::Good, format!("{whom}: {both}"))
    } else {
        (
            LoopVerdict::Open,
            format!("{whom}: {both}, required distance not entered"),
        )
    };
    let mut because = String::new();
    if let Some(w) = g.creepage.as_ref().or(g.clearance.as_ref()) {
        let at = w.points[0].at;
        let over = w.points.windows(2).any(|p| p[0].back != p[1].back);
        let _ = write!(
            because,
            "Closest between {} and {} at x {:.1}, y {:.1} mm{}{volts}.",
            g.nets[0],
            g.nets[1],
            at[0],
            at[1],
            if over {
                ", over an edge of the board"
            } else {
                ""
            },
        );
    }
    if is_asked && !short.is_empty() {
        let _ = write!(because, " Measured: {both}.");
    }
    g.because = because;
    g.todo = match short.first() {
        Some((kind, mm, need)) => {
            let more = millimetres(need - mm);
            let slot = if *kind == "creepage" && g.clearance.as_ref().map_or(true, |c| c.mm >= need_of(g)) {
                ", or cut a slot between them"
            } else {
                ""
            };
            format!("Move {} and {} apart by {more} there{slot}.", g.nets[0], g.nets[1])
        }
        None if !is_asked => {
            "Enter the creepage and clearance that your standard requires for this voltage, pollution degree and insulation.".into()
        }
        None => String::new(),
    };
}

fn need_of(g: &Gap) -> f64 {
    g.need.clearance_mm.unwrap_or(0.0)
}

/// Where Probio's own rules begin and end in a `.kicad_dru`.
const BEGIN: &str = "# Probio: creepage and clearance";
const END: &str = "# Probio: end";

/// Rules for KiCad's own check, which hold what was asked for from then on.
#[must_use]
pub fn rules(found: &Insulation) -> Option<String> {
    let quoted = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('"', "\\\"")
    };
    let any = |item: char, nets: &[String]| {
        let each: Vec<String> = nets
            .iter()
            .map(|n| format!("{item}.NetName == '{}'", quoted(n)))
            .collect();
        format!("({})", each.join(" || "))
    };
    let mut text = String::new();
    for (k, g) in found.gaps.iter().enumerate() {
        let mut limits = String::new();
        for (kind, mm) in [
            ("creepage", g.need.creepage_mm),
            ("clearance", g.need.clearance_mm),
        ] {
            if let Some(mm) = mm {
                let _ = write!(limits, "\n  (constraint {kind} (min {mm}mm))");
            }
        }
        if limits.is_empty() {
            continue;
        }
        let name = if g.across.is_empty() {
            format!("{} {}", k + 1, g.nets[0])
        } else {
            format!("{} across {}", k + 1, g.across.join(" "))
        };
        let name = name.replace(['"', '\\'], "");
        let _ = write!(
            text,
            "(rule \"probio {name}\"{limits}\n  (condition \"{} && {}\"))\n",
            any('A', &g.groups[0]),
            any('B', &g.groups[1])
        );
    }
    (!text.is_empty()).then(|| format!("{BEGIN}\n{text}{END}\n"))
}

/// A `.kicad_dru` with Probio's rules in place of those it wrote before. Everything else stays.
#[must_use]
pub fn with_rules(file: Option<&str>, rules: &str) -> String {
    let Some(old) = file.filter(|t| !t.trim().is_empty()) else {
        return format!("(version 1)\n\n{rules}");
    };
    let kept = match (old.find(BEGIN), old.find(END)) {
        (Some(from), Some(to)) if from < to => {
            format!("{}{}", &old[..from], old[to + END.len()..].trim_start())
        }
        _ => old.to_string(),
    };
    format!("{}\n\n{rules}", kept.trim_end())
}

/// Put the rules into a `.kicad_dru`, keeping what is in it. The file as it was is kept beside it.
/// Gives what to tell the user.
pub fn write_rules(file: &std::path::Path, found: &Insulation) -> Result<String, String> {
    let text = rules(found).ok_or(
        "No distance to write. Enter the creepage or clearance that is required in Assumptions first",
    )?;
    let old = match std::fs::read_to_string(file) {
        Ok(old) => Some(old),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{} can't be read: {e}", file.display())),
    };
    let new = with_rules(old.as_deref(), &text);
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let count = text.matches("(rule ").count();
    if old.as_deref() == Some(new.as_str()) {
        return Ok(format!("{name} has these rules already"));
    }
    probio_kicad::save_text(file, old.as_deref(), &new).map_err(|e| e.to_string())?;
    Ok(format!(
        "{count} rule{} written to {name}. KiCad applies {} after the board is opened again",
        if count == 1 { "" } else { "s" },
        if count == 1 { "it" } else { "them" }
    ))
}
