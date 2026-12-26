//! What else a proposed fix does: the checks it can reach, before and after it.
//!
//! Which checks those are is fixed for each kind of change. They run when somebody looks at one
//! fix, not for every candidate.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::AtomicBool;

use probio_core::signal::PlotData;
use probio_core::NetId;
use probio_kicad::layout::{distance, is_inside, BoardLayout, Point, Track};
use probio_kicad::{
    figure, About, Assumptions, ComponentClass, PinKind, SchematicDocument, SpecAssertion,
};
use serde::{Deserialize, Serialize};

use super::BoardFlows;
use crate::analyses::ValueChange;
use crate::bench::Bench;
use crate::converters::ConverterGiven;
use crate::copper::crosstalk::{self, CrosstalkQuestion};
use crate::copper::emission::{self, nets_on_board, signals_of, EmissionQuestion};
use crate::copper::impedance::{self, choices, partner_name, ImpedanceQuestion, ImpedanceReport};
use crate::copper::patch::Patch;
use crate::copper::room::{narrowest_beside, off_line, room_for};
use crate::copper::supply::{
    loads, Load, Need, SupplyCopper, SupplyVerdict, UP_TO_HZ, USUAL_SHARE, USUAL_STEP_A,
};
use crate::copper::switching::{inspect, rail_volts, stages, Given, LoopVerdict};
use crate::copper::{track_ohms, warming_c, BoardCopper, STOPPED};
use crate::deck::{AddedCapacitor, AnalysisConfig, DeckOptions};
use crate::regulators::feedback_design;
use crate::small_signal::{loop_break_points, run_loop_gain, LoopBreakPoint, LoopGainResult};
use crate::specs::{applies_to, check_spec};
use crate::worker_client::WorkerError;
use crate::worker_pool::WarmWorkerPool;

/// Nets this close to changed copper notice it.
const BESIDE_MM: f64 = 1.0;
/// Together for less than this, two tracks do nothing to each other.
const TOGETHER_MM: f64 = 3.0;
/// Nets, chips and loops that are solved again. The closest first.
const MOST: usize = 4;
/// Where capacitors of a chip are looked for.
const NEAR_MM: f64 = 35.0;
/// A figure that gets worse by less than this share is as it was.
const SAME: f64 = 0.1;
/// Copper this much warmer than the air is worth a word, and far too warm.
const WARM_C: [f64; 2] = [20.0, 50.0];
/// Drops of voltage below this don't matter to anything on a supply.
const DROP_V: f64 = 0.01;
/// Share of a half period that an edge may take, for a level that is held, and for one that is reached.
const EDGE_SHARE: [f64; 2] = [0.5, 1.0];
/// Phase margins that are enough, and those that aren't.
const MARGIN_DEG: [f64; 2] = [45.0, 30.0];
/// Inside the output of a chip.
const DRIVER_OHM: f64 = 25.0;
/// Edges faster than this need their return current next to them.
const FAST_S: f64 = 3e-9;

/// A change that a tool proposes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Proposal {
    /// Copper that is added, or gets another width.
    Copper {
        patch: Patch,
        /// Capacitors that come with it.
        #[serde(default)]
        adds: Vec<AddedCapacitor>,
    },
    /// Slower edges on a net.
    Edge { net: String, seconds: f64 },
    /// A capacitor from a net to ground, somewhere on it.
    Load {
        net: String,
        farads: f64,
        /// What drives the net.
        ohm: Option<f64>,
    },
    /// Other values on the schematic.
    Values { changes: Vec<ValueChange> },
    /// Something about it is up to the designer.
    Open { what: String },
}

/// Something that gets worse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    /// The tool or check that says so.
    pub check: String,
    /// The net or part it is about.
    pub what: String,
    pub was: String,
    pub will: String,
    /// It no longer passes. Otherwise it only has less margin.
    pub breaks: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectsVerdict {
    Clear,
    Costs,
    Breaks,
    /// Nothing could be checked.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effects {
    pub verdict: EffectsVerdict,
    pub headline: String,
    /// What breaks comes first.
    pub effects: Vec<Effect>,
    /// What was solved again.
    pub checked: Vec<String>,
    /// What the change can reach but nothing could judge, and why.
    pub not_checked: Vec<String>,
}

/// A design as it is, and what is needed to run it again.
#[derive(Clone, Copy)]
pub struct Design<'a> {
    pub doc: &'a SchematicDocument,
    pub copper: Option<&'a BoardCopper>,
    /// The last run, if there was one.
    pub flows: Option<&'a BoardFlows>,
    pub plot: Option<&'a PlotData>,
    pub given: &'a Assumptions,
    pub limits: &'a [SpecAssertion],
    pub opts: &'a DeckOptions,
    /// How the circuit is run.
    pub analysis: &'a AnalysisConfig,
    /// Starts ngspice, only if something has to be run.
    pub pool: &'a (dyn Fn() -> Result<WarmWorkerPool, String> + Sync),
    pub cancel: &'a AtomicBool,
}

impl std::fmt::Debug for Design<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Design").finish_non_exhaustive()
    }
}

/// Run the checks that a change can reach, before and after it. `go_on` hears what is being done,
/// and stops the work by saying no.
///
/// # Errors
/// [`STOPPED`], or if the change is for another version of the board.
pub fn effects_of(
    of: &Design,
    proposal: &Proposal,
    go_on: &mut dyn FnMut(&'static str) -> bool,
) -> Result<Effects, String> {
    let mut study = Study {
        of,
        go_on,
        effects: Vec::new(),
        checked: BTreeSet::new(),
        not_checked: Vec::new(),
        pool: None,
    };
    match proposal {
        Proposal::Copper { patch, adds } => study.copper(patch, adds)?,
        Proposal::Edge { net, seconds } => study.edge(net, *seconds),
        Proposal::Load { net, farads, ohm } => {
            study.edge(net, 2.2 * ohm.unwrap_or(DRIVER_OHM) * farads);
            study.loops_with(&[AddedCapacitor {
                net: net.clone(),
                farads: *farads,
                ohm: 0.01,
            }])?;
        }
        Proposal::Values { changes } => study.values(changes)?,
        Proposal::Open { what } => study.not_checked.push(format!(
            "{what} is not known, so what is near it is not checked"
        )),
    }
    Ok(study.done())
}

struct Study<'a, 'b> {
    of: &'b Design<'a>,
    go_on: &'b mut dyn FnMut(&'static str) -> bool,
    effects: Vec<Effect>,
    checked: BTreeSet<&'static str>,
    not_checked: Vec<String>,
    pool: Option<WarmWorkerPool>,
}

/// How bad a verdict is, from 0 for good to 2 for a failure.
fn badness(v: LoopVerdict) -> Option<u8> {
    match v {
        LoopVerdict::Good => Some(0),
        LoopVerdict::Risky => Some(1),
        LoopVerdict::Bad => Some(2),
        LoopVerdict::Open => None,
    }
}

fn as_loop(v: SupplyVerdict) -> LoopVerdict {
    match v {
        SupplyVerdict::Good => LoopVerdict::Good,
        SupplyVerdict::Risky => LoopVerdict::Risky,
        SupplyVerdict::Bad => LoopVerdict::Bad,
        SupplyVerdict::Open => LoopVerdict::Open,
    }
}

/// Copper that comes to a board or gets wider: net, layer, both ends, and half its width.
struct Changed {
    net: usize,
    layer: usize,
    ends: [Point; 2],
    half: f64,
}

/// How far two tracks run beside each other, and how close.
fn beside(t: &Track, c: &Changed) -> Option<(f64, f64)> {
    if t.layer != c.layer || t.net == c.net {
        return None;
    }
    let long = distance(t.from, t.to);
    let reach = c.half + t.width / 2.0 + BESIDE_MM;
    // Most tracks are far away.
    let far = |k: usize| {
        let (a, b) = (t.from[k].min(t.to[k]), t.from[k].max(t.to[k]));
        let (c0, c1) = (
            c.ends[0][k].min(c.ends[1][k]),
            c.ends[0][k].max(c.ends[1][k]),
        );
        a - c1 > reach || c0 - b > reach
    };
    if far(0) || far(1) {
        return None;
    }
    let steps = (long / 0.5).ceil().clamp(1.0, 400.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = steps as u32;
    let (mut mm, mut least) = (0.0, f64::INFINITY);
    for i in 0..n {
        let k = (f64::from(i) + 0.5) / f64::from(n);
        let p = [0, 1].map(|j| t.from[j] + k * (t.to[j] - t.from[j]));
        let off = off_line(p, c.ends[0], c.ends[1]);
        if off < reach {
            mm += long / f64::from(n);
            least = least.min(off);
        }
    }
    (mm > 0.0).then_some((mm, least - c.half - t.width / 2.0))
}

impl Study<'_, '_> {
    fn tell(&mut self, doing: &'static str) -> Result<(), String> {
        if (self.go_on)(doing) {
            Ok(())
        } else {
            Err(STOPPED.to_string())
        }
    }

    fn cost(&mut self, check: &str, what: &str, [was, will]: [String; 2], breaks: bool) {
        let e = Effect {
            check: check.to_string(),
            what: what.to_string(),
            was,
            will,
            breaks,
        };
        if !self.effects.contains(&e) {
            self.effects.push(e);
        }
    }

    /// Hold two verdicts and what they were based on against each other. `grew` is by how much the
    /// figure got worse, as a share of its limit.
    fn compare(
        &mut self,
        check: &'static str,
        what: &str,
        verdicts: [LoopVerdict; 2],
        figures: [String; 2],
        grew: f64,
    ) {
        let [Some(was), Some(will)] = verdicts.map(badness) else {
            self.not_checked.push(format!("{check} of {what}"));
            return;
        };
        self.checked.insert(check);
        if will > was || (will == was && grew > SAME) {
            self.cost(check, what, figures, will == 2 && was < 2);
        }
    }

    fn done(mut self) -> Effects {
        self.effects.sort_by_key(|e| !e.breaks);
        let broken = self.effects.iter().filter(|e| e.breaks).count();
        let verdict = match (broken, self.effects.is_empty(), self.checked.is_empty()) {
            (1.., ..) => EffectsVerdict::Breaks,
            (0, false, _) => EffectsVerdict::Costs,
            (0, true, false) => EffectsVerdict::Clear,
            (0, true, true) => EffectsVerdict::Unknown,
        };
        let first = self
            .effects
            .first()
            .map(|e| format!("{} of {}", e.check, e.what))
            .unwrap_or_default();
        let more = match (if broken > 0 {
            broken
        } else {
            self.effects.len()
        })
        .max(1)
            - 1
        {
            0 => String::new(),
            1 => " and one more check".to_string(),
            n => format!(" and {n} more checks"),
        };
        self.not_checked.dedup();
        Effects {
            verdict,
            headline: match verdict {
                EffectsVerdict::Clear if self.not_checked.is_empty() => {
                    "No side effects found".to_string()
                }
                EffectsVerdict::Clear => "No side effects found in what was checked".to_string(),
                EffectsVerdict::Costs => format!("Costs margin: {first}{more}"),
                EffectsVerdict::Breaks => format!("Not recommended. Fails {first}{more}"),
                EffectsVerdict::Unknown => "Side effects not checked".to_string(),
            },
            effects: self.effects,
            checked: self.checked.into_iter().map(str::to_string).collect(),
            not_checked: self.not_checked,
        }
    }

    // ---------------------------------------------------------------------------------- Copper

    fn copper(&mut self, patch: &Patch, adds: &[AddedCapacitor]) -> Result<(), String> {
        let before = self.of.copper.ok_or("The project has no board")?;
        let after = before.with_layout(patch.on(&before.layout)?);
        self.tell("Checking clearances…")?;
        self.clearances(before, &after, patch);
        self.narrower(before, &after, patch);
        self.return_paths(before, patch);
        let changed = copper_of(&before.layout, patch);
        self.tell("Solving the impedance of its neighbours…")?;
        self.impedances(before, &after, patch, &changed)?;
        self.tell("Solving the crosstalk of its neighbours…")?;
        self.crosstalk(before, &after, patch, &changed)?;
        if !patch.freed.is_empty() {
            self.moved(before, &after, patch)?;
        }
        if !adds.is_empty() {
            self.loops_with(adds)?;
        }
        Ok(())
    }

    /// Zones don't count: KiCad fills them again around what is new.
    fn clearances(&mut self, before: &BoardCopper, after: &BoardCopper, patch: &Patch) {
        let least = before.clearance_mm;
        let (old, new) = (&before.layout, &after.layout);
        let own: BTreeSet<&str> = patch.pads.iter().map(|p| p.reference.as_str()).collect();
        let mut worst: BTreeMap<String, (Option<f64>, f64)> = BTreeMap::new();
        let mut hold = |board: &BoardLayout, i: usize, was: Option<f64>| {
            let Some(room) = room_for(board, &[i], least) else {
                return;
            };
            let gap = room.from_middle - board.tracks[i].width / 2.0;
            // The two pads of a new part are as far apart as its footprint makes them.
            let is_own = own
                .iter()
                .any(|o| room.beside.starts_with(&format!("{o} pin ")));
            if gap + 1e-4 < least && !is_own && was.map_or(true, |w| gap < w - 1e-6) {
                let entry = worst.entry(room.beside).or_insert((was, gap));
                if gap < entry.1 {
                    *entry = (was, gap);
                }
            }
        };
        for &(i, _) in &patch.widths {
            let was = room_for(old, &[i], least).map(|r| r.from_middle - old.tracks[i].width / 2.0);
            hold(new, i, was);
        }
        for i in old.tracks.len()..new.tracks.len() {
            hold(new, i, None);
        }
        // A via or a pad is a track that goes nowhere, on each of its layers.
        let mut local = new.clone();
        for v in &patch.vias {
            for layer in v.layers.0..=v.layers.1 {
                local.tracks.push(dot(v.net, layer, v.at, v.size));
                hold(&local, local.tracks.len() - 1, None);
                local.tracks.pop();
            }
        }
        for p in &patch.pads {
            let (Some(net), Some(&layer)) = (p.net, p.layers.first()) else {
                continue;
            };
            let thin = 2.0 * p.half()[0].min(p.half()[1]);
            local.tracks.push(dot(net, layer, p.at, thin));
            hold(&local, local.tracks.len() - 1, None);
            local.tracks.pop();
        }
        if !(patch.widths.is_empty() && patch.tracks.is_empty() && patch.vias.is_empty()) {
            self.checked.insert("Clearance");
        }
        for (what, (was, gap)) in worst {
            let was = was.map_or_else(|| "Nothing there".to_string(), |w| format!("{w:.2} mm"));
            let will = format!("{:.2} mm, {least:.2} mm required", gap.max(0.0));
            self.cost("Clearance", &what, [was, will], true);
        }
    }

    /// What less copper does to a current.
    fn narrower(&mut self, before: &BoardCopper, after: &BoardCopper, patch: &Patch) {
        let (old, new) = (&before.layout, &after.layout);
        let thinner: Vec<usize> = patch
            .widths
            .iter()
            .filter(|(i, w)| *w < old.tracks[*i].width - 1e-6)
            .map(|w| w.0)
            .collect();
        let Some(&first) = thinner.first() else {
            return;
        };
        if let Some((file, _)) = &before.file {
            let width = new.tracks[first].width;
            if let Some(least) = narrowest_beside(file) {
                self.checked.insert("Track width");
                if width + 1e-6 < least {
                    let was = format!("{:.2} mm", old.tracks[first].width);
                    let will = format!("{width:.2} mm, {least:.2} mm required");
                    let what = old.nets[old.tracks[first].net].clone();
                    self.cost("Track width", &what, [was, will], true);
                }
            }
        }
        let nets: BTreeSet<usize> = thinner.iter().map(|&i| old.tracks[i].net).collect();
        for net in nets {
            let name = old.nets[net].clone();
            let flow = self
                .of
                .flows
                .and_then(|f| f.nets.iter().find(|n| n.net == net));
            let Some(flow) = flow else {
                // The halves of a pair carry a signal, which warms nothing.
                if partner_name(&name).is_some_and(|p| old.nets.contains(&p)) {
                    continue;
                }
                self.not_checked.push(format!(
                    "Temperature and voltage drop of {name}: no run shows its current"
                ));
                continue;
            };
            let (mut hot, mut drop) = ([0.0_f64; 2], 0.0);
            for f in flow
                .drop
                .tracks
                .iter()
                .filter(|f| thinner.contains(&f.index))
            {
                let (a, b) = (&old.tracks[f.index], &new.tracks[f.index]);
                let warm = |t: &Track| warming_c(f.rms, t.width, old.layers[t.layer].thickness_mm);
                hot = [hot[0].max(warm(a)), hot[1].max(warm(b))];
                drop += f.amps.abs() * (track_ohms(new, b) - track_ohms(old, a));
            }
            self.checked.insert("Temperature");
            self.checked.insert("Voltage drop");
            if hot[1] > WARM_C[0] {
                let say = hot.map(|c| format!("{c:.0} °C above the air"));
                let breaks = hot[1] > WARM_C[1] && hot[0] <= WARM_C[1];
                self.cost("Temperature", &name, say, breaks);
            }
            if drop > DROP_V {
                let say = ["—".to_string(), format!("Up to {:.0} mV more", drop * 1e3)];
                self.cost("Voltage drop", &name, say, false);
            }
        }
    }

    /// Tracks that lose the ground beneath them to a new zone of another net.
    fn return_paths(&mut self, before: &BoardCopper, patch: &Patch) {
        let layout = &before.layout;
        let on_board = nets_on_board(self.of.doc, layout);
        let all = &self.of.doc.nets;
        let grounds: BTreeSet<usize> = all
            .iter()
            .filter(|n| n.is_ground)
            .filter_map(|n| on_board.get(&n.id.0).copied())
            .collect();
        let mut lost: BTreeMap<usize, (f64, usize)> = BTreeMap::new();
        let boxes: Vec<[Point; 2]> = patch.fills.iter().map(|f| frame(&f.outline)).collect();
        for t in &layout.tracks {
            let long = distance(t.from, t.to);
            let beneath: Vec<usize> = (0..patch.fills.len())
                .filter(|&k| patch.fills[k].layer.abs_diff(t.layer) == 1)
                .filter(|&k| patch.fills[k].net != t.net)
                .filter(|&k| {
                    (0..2).all(|a| {
                        t.from[a].min(t.to[a]) < boxes[k][1][a]
                            && t.from[a].max(t.to[a]) > boxes[k][0][a]
                    })
                })
                .collect();
            if beneath.is_empty() || long < 1e-6 {
                continue;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = (long / 0.4).ceil() as u32;
            for i in 0..n {
                let k = (f64::from(i) + 0.5) / f64::from(n);
                let p = [0, 1].map(|j| t.from[j] + k * (t.to[j] - t.from[j]));
                let Some(&over) = beneath
                    .iter()
                    .find(|&&k| is_inside(&patch.fills[k].outline, p))
                else {
                    continue;
                };
                let new = &patch.fills[over];
                let had = !grounds.contains(&new.net)
                    && layout.fills.iter().any(|f| {
                        grounds.contains(&f.net) && f.layer == new.layer && is_inside(&f.outline, p)
                    });
                if had {
                    let entry = lost.entry(t.net).or_insert((0.0, new.net));
                    entry.0 += long / f64::from(n);
                }
            }
        }
        if patch.fills.is_empty() {
            return;
        }
        self.checked.insert("Return path");
        let signals = self.signals();
        for (net, (mm, over)) in lost.into_iter().filter(|(_, (mm, _))| *mm > TOGETHER_MM) {
            let of = all.iter().find(|n| on_board.get(&n.id.0) == Some(&net));
            let name = of.map_or(layout.nets[net].as_str(), |n| n.name.as_str());
            let is_fast = signals.get(name).is_some_and(|s| s.1 < FAST_S);
            let say = [
                "Above ground".to_string(),
                format!("{mm:.0} mm above {}", layout.nets[over]),
            ];
            self.cost("Return path", name, say, is_fast);
        }
    }

    /// The nets that have something to do with what changed, those that changed themselves first,
    /// then the closest. By their names on the schematic.
    fn concerned(
        &self,
        before: &BoardCopper,
        patch: &Patch,
        changed: &[Changed],
        counts: &dyn Fn(usize) -> bool,
    ) -> Vec<String> {
        let layout = &before.layout;
        let mut near: BTreeMap<usize, (f64, f64)> = BTreeMap::new();
        for &(i, _) in &patch.widths {
            near.insert(layout.tracks[i].net, (f64::INFINITY, -1.0));
        }
        for t in &layout.tracks {
            for c in changed {
                if let Some((mm, gap)) = beside(t, c) {
                    let e = near.entry(t.net).or_insert((0.0, f64::INFINITY));
                    e.0 += mm;
                    e.1 = e.1.min(gap);
                }
            }
        }
        // A new zone is beneath or beside everything it covers.
        let boxes: Vec<[Point; 2]> = patch.fills.iter().map(|f| frame(&f.outline)).collect();
        for t in &layout.tracks {
            let middle = [0, 1].map(|k| (t.from[k] + t.to[k]) / 2.0);
            let is_near = |b: &[Point; 2]| {
                (0..2).all(|k| middle[k] > b[0][k] - BESIDE_MM && middle[k] < b[1][k] + BESIDE_MM)
            };
            if boxes.iter().any(is_near) {
                let e = near.entry(t.net).or_insert((0.0, f64::INFINITY));
                e.0 += distance(t.from, t.to);
                e.1 = e.1.min(BESIDE_MM);
            }
        }
        let mut found: Vec<(usize, (f64, f64))> = near
            .into_iter()
            .filter(|(net, (mm, _))| *mm > TOGETHER_MM && counts(*net))
            .collect();
        found.sort_by(|a, b| a.1 .1.total_cmp(&b.1 .1));
        let on_board = nets_on_board(self.of.doc, layout);
        let name = |net: usize| {
            let id = on_board.iter().find(|(_, n)| **n == net)?.0;
            let of = self.of.doc.nets.iter().find(|n| n.id.0 == *id);
            of.map(|n| n.name.clone())
        };
        found.into_iter().filter_map(|(net, _)| name(net)).collect()
    }

    fn impedances(
        &mut self,
        before: &BoardCopper,
        after: &BoardCopper,
        patch: &Patch,
        changed: &[Changed],
    ) -> Result<(), String> {
        let doc = self.of.doc;
        let given = self.of.given;
        let on_board = nets_on_board(doc, &before.layout);
        let ids: HashMap<&str, usize> = doc
            .nets
            .iter()
            .filter_map(|n| Some((n.name.as_str(), *on_board.get(&n.id.0)?)))
            .collect();
        // Only nets that anything asks an impedance of.
        let asked: Vec<(String, Option<String>)> = choices(doc, before)
            .into_iter()
            .filter(|c| {
                let said = given.number(About::Net(&c.net), figure::OHMS).is_some();
                let class = ids
                    .get(c.net.as_str())
                    .is_some_and(|n| before.asked.contains_key(n));
                c.partner.is_some() || said || class
            })
            .map(|c| (c.net, c.partner))
            .collect();
        let near = self.concerned(before, patch, changed, &|_| true);
        let mut found: Vec<&String> = Vec::new();
        for n in &near {
            let whole = asked.iter().find(|a| a.0 == *n || a.1.as_ref() == Some(n));
            if let Some((net, _)) = whole.filter(|w| !found.contains(&&w.0)) {
                found.push(net);
            }
        }
        for net in found.iter().take(MOST) {
            self.tell("Solving the impedance of its neighbours…")?;
            let question = ImpedanceQuestion {
                net: Some((*net).clone()),
                given: given.clone(),
                ..ImpedanceQuestion::default()
            };
            let judge = |copper: &BoardCopper| impedance::judge(doc, copper, &question);
            let (Ok(a), Ok(b)) = (judge(before), judge(after)) else {
                self.not_checked.push(format!("Impedance of {net}"));
                continue;
            };
            let off = |r: &ImpedanceReport| {
                let target = r.target_ohm.unwrap_or(f64::NAN);
                let far = |z: f64| (z / target - 1.0).abs();
                r.ohm.map_or(0.0, |[low, high]| far(low).max(far(high)))
            };
            let say = |r: &ImpedanceReport| {
                r.ohm.map_or("No return path".to_string(), |[low, high]| {
                    if high - low < 1.0 {
                        format!("{high:.0} Ω")
                    } else {
                        format!("{low:.0} to {high:.0} Ω")
                    }
                })
            };
            // A tenth off is what board makers allow, so half of it is a lot of margin.
            let grew = (off(&b) - off(&a)) * 2.0;
            let will = b
                .target_ohm
                .map_or_else(|| say(&b), |t| format!("{}, target {t:.0} Ω", say(&b)));
            self.compare(
                "Impedance",
                net,
                [a.verdict, b.verdict],
                [say(&a), will],
                grew,
            );
        }
        self.left_out("Impedance", found.iter().skip(MOST).map(|n| n.as_str()));
        Ok(())
    }

    fn left_out<'n>(&mut self, check: &str, more: impl Iterator<Item = &'n str>) {
        let more: Vec<&str> = more.collect();
        if !more.is_empty() {
            let (few, rest) = more.split_at(more.len().min(3));
            let and = match rest.len() {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            self.not_checked
                .push(format!("{check} of {}{and}, further away", few.join(", ")));
        }
    }

    fn crosstalk(
        &mut self,
        before: &BoardCopper,
        after: &BoardCopper,
        patch: &Patch,
        changed: &[Changed],
    ) -> Result<(), String> {
        let doc = self.of.doc;
        let known: BTreeSet<String> = choices(doc, before)
            .into_iter()
            .flat_map(|c| std::iter::once(c.net).chain(c.partner))
            .collect();
        let near = self.concerned(before, patch, changed, &|_| true);
        let near: Vec<&String> = near.iter().filter(|n| known.contains(*n)).collect();
        for net in near.iter().take(MOST) {
            let question = CrosstalkQuestion {
                net: Some((*net).clone()),
                given: self.of.given.clone(),
                ..CrosstalkQuestion::default()
            };
            let mut stopped = false;
            let mut judge = |copper: &BoardCopper| {
                let r = crosstalk::judge_while(doc, copper, self.of.plot, &question, &mut |_| {
                    (self.go_on)("Solving the crosstalk of its neighbours…")
                });
                stopped |= r.as_ref().is_err_and(|e| e == STOPPED);
                r
            };
            let (a, b) = (judge(before), judge(after));
            if stopped {
                return Err(STOPPED.to_string());
            }
            let (Ok(a), Ok(b)) = (a, b) else {
                self.not_checked.push(format!("Crosstalk into {net}"));
                continue;
            };
            let mv = |v: f64| format!("{:.0} mV", v * 1e3);
            let will = format!("{}, limit {}", mv(b.volts), mv(b.limit_v));
            self.compare(
                "Crosstalk",
                net,
                [a.verdict, b.verdict],
                [mv(a.volts), will],
                (b.volts - a.volts) / b.limit_v,
            );
        }
        self.left_out("Crosstalk", near.iter().skip(MOST).map(|n| n.as_str()));
        Ok(())
    }

    /// Chips and power stages that a capacitor served from where it was.
    fn moved(
        &mut self,
        before: &BoardCopper,
        after: &BoardCopper,
        patch: &Patch,
    ) -> Result<(), String> {
        let (of, layout) = (self.of, &before.layout);
        let on_board = nets_on_board(of.doc, layout);
        let was: Vec<(usize, Point)> = patch
            .freed
            .iter()
            .filter_map(|&i| Some((layout.pads.get(i)?.net?, layout.pads[i].at)))
            .collect();
        let id_of = |net: usize| on_board.iter().find(|(_, n)| **n == net).map(|x| *x.0);
        let nets: Vec<u32> = was.iter().filter_map(|w| id_of(w.0)).collect();
        // Those that were closest to it.
        let mut served: Vec<(f64, Load)> = loads(of.doc)
            .into_iter()
            .filter_map(|l| {
                let net = of.doc.nets.iter().find(|n| n.name == l.net)?;
                let k = nets.iter().position(|id| *id == net.id.0)?;
                let pads = layout
                    .pads
                    .iter()
                    .filter(|p| p.reference == l.part && p.net == Some(was[k].0));
                let mm = pads
                    .map(|p| distance(p.at, was[k].1))
                    .min_by(f64::total_cmp)?;
                (mm < NEAR_MM).then_some((mm, l))
            })
            .collect();
        served.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, load) in served.iter().take(MOST) {
            self.tell("Solving the supplies it was on…")?;
            let what = format!("{} on {}", load.part, load.net);
            let Some(volts) = load.volts else {
                self.not_checked.push(format!(
                    "Supply impedance at {what}: its voltage is not known"
                ));
                continue;
            };
            self.supply(&what, load, volts, [(of.doc, before), (of.doc, after)])?;
        }
        let more: Vec<String> = served.iter().skip(MOST).map(|s| s.1.part.clone()).collect();
        self.left_out("Supply impedance", more.iter().map(String::as_str));

        for stage in stages(of.doc)
            .iter()
            .filter(|s| nets.contains(&s.rail.0))
            .take(MOST)
        {
            let given = Given {
                rail_volts: rail_volts(of.doc, stage),
                ..Given::default()
            };
            let mut solve = |copper| {
                inspect(of.doc, Some(copper), stage, &given, &mut |_| {
                    (self.go_on)("Solving the switching loops it was in…")
                })
                .ok_or(STOPPED)
            };
            let (a, b) = (solve(before)?, solve(after)?);
            let nh = |r: &crate::copper::switching::LoopReport| {
                r.copper.as_ref().map_or(f64::NAN, |c| c.nanohenries)
            };
            if nh(&a).is_nan() || nh(&b).is_nan() {
                self.not_checked
                    .push(format!("Switching loop of {}", stage.name));
                continue;
            }
            self.compare(
                "Switching loop",
                &stage.name,
                [a.verdict, b.verdict],
                [&a, &b].map(|r| format!("{:.1} nH", nh(r))),
                nh(&b) / nh(&a) - 1.0,
            );
        }
        Ok(())
    }

    fn supply(
        &mut self,
        what: &str,
        load: &Load,
        volts: f64,
        versions: [(&SchematicDocument, &BoardCopper); 2],
    ) -> Result<(), String> {
        let need = Need::asked(volts, USUAL_SHARE, USUAL_STEP_A, UP_TO_HZ)?;
        let mut found = Vec::new();
        for (doc, copper) in versions {
            let solved = SupplyCopper::new(doc, Some(copper), load, Some(volts), &mut |_| {
                (self.go_on)("Solving the supplies it was on…")
            });
            found.push(solved.ok_or(STOPPED)?.judge(need));
        }
        let say = |k: usize| format!("{:.1} times the target", found[k].weakest.times);
        let grew = found[1].weakest.times - found[0].weakest.times;
        self.compare(
            "Supply impedance",
            what,
            [as_loop(found[0].verdict), as_loop(found[1].verdict)],
            [say(0), say(1)],
            grew,
        );
        Ok(())
    }

    // ----------------------------------------------------------------------------------- Edges

    /// Repeating signals, by name: how often in hertz, and their edge in seconds.
    fn signals(&self) -> HashMap<String, (f64, f64)> {
        let of = self.of;
        let asked = EmissionQuestion::default().with(of.given, of.doc);
        let (found, _): (Vec<emission::Signal>, _) = signals_of(of.doc, of.plot, &asked.signals);
        found
            .into_iter()
            .map(|s| (s.net, (s.hertz, s.edge_s)))
            .collect()
    }

    /// Whether a net still reaches its levels with edges that take so long.
    fn edge(&mut self, net: &str, seconds: f64) {
        let Some(&(hertz, was)) = self.signals().get(net) else {
            self.not_checked.push(format!(
                "Whether {net} still reaches its levels in time: how fast it switches is not known"
            ));
            return;
        };
        let will = was.hypot(seconds);
        let share = |s: f64| s * 2.0 * hertz;
        let verdict = |s: f64| {
            if share(s) >= EDGE_SHARE[1] {
                LoopVerdict::Bad
            } else if share(s) >= EDGE_SHARE[0] {
                LoopVerdict::Risky
            } else {
                LoopVerdict::Good
            }
        };
        let say = |s: f64| {
            format!(
                "{:.1} ns edge, {:.0} % of a half period",
                s * 1e9,
                share(s) * 100.0
            )
        };
        self.compare(
            "Rise time",
            net,
            [verdict(was), verdict(will)],
            [say(was), say(will)],
            0.0,
        );
        let doc = self.of.doc;
        let is_on = |n: NetId| doc.nets.get(n.0 as usize).is_some_and(|n| n.name == net);
        if let Some(stage) = stages(doc).iter().find(|s| is_on(s.switch)) {
            self.not_checked.push(format!(
                "Losses of {}, which rise with the time that its edges take",
                stage.name
            ));
        }
    }

    // --------------------------------------------------------------------------- Loops, values

    fn loops_with(&mut self, adds: &[AddedCapacitor]) -> Result<(), String> {
        let nets: Vec<&str> = adds.iter().map(|a| a.net.as_str()).collect();
        let points = loops_on(self.of.doc, &nets);
        let mut then = self.of.opts.clone();
        then.added_capacitors.extend(adds.iter().cloned());
        self.loops(&points, &then)
    }

    /// Phase margins as they are and with other options.
    fn loops(&mut self, points: &[LoopBreakPoint], then: &DeckOptions) -> Result<(), String> {
        if points.is_empty() {
            return Ok(());
        }
        self.tell("Measuring the loop gain…")?;
        let of = self.of;
        let jobs: Vec<(&LoopBreakPoint, &DeckOptions)> = points
            .iter()
            .take(MOST)
            .flat_map(|p| [(p, of.opts), (p, then)])
            .collect();
        let answers = match self.pool() {
            Err(e) => vec![Err(e); jobs.len()],
            Ok(pool) => pool
                .execute_batch(
                    &jobs,
                    of.cancel,
                    |worker, _, (point, opts), cancel| {
                        let given = ConverterGiven::default();
                        let ran = run_loop_gain(
                            worker,
                            of.doc,
                            opts,
                            point.component,
                            &point.pin,
                            &given,
                            (10.0, 1e8),
                            Some(cancel),
                        );
                        Ok::<_, WorkerError>(ran.map(|r| margin(&r)))
                    },
                    |_, _, _| {},
                )
                .map_err(|e| match e {
                    WorkerError::Cancelled => STOPPED.to_string(),
                    e => e.to_string(),
                })?,
        };
        for (p, two) in points.iter().zip(answers.chunks_exact(2)) {
            let what = &p.reference;
            let (a, b) = match two {
                [Ok(a), Ok(b)] => (*a, *b),
                [Err(e), _] | [_, Err(e)] => {
                    let why = e.trim_end_matches('.');
                    self.not_checked.push(format!("Loop gain of {what}: {why}"));
                    continue;
                }
                _ => continue,
            };
            let verdict = |m: Option<f64>| match m {
                Some(m) if m < MARGIN_DEG[1] => LoopVerdict::Bad,
                Some(m) if m < MARGIN_DEG[0] => LoopVerdict::Risky,
                _ => LoopVerdict::Good,
            };
            let say = |m: Option<f64>| {
                m.map_or("Never above 0 dB".to_string(), |m| {
                    format!("{m:.0}° of phase margin")
                })
            };
            let grew = (a.unwrap_or(90.0).min(90.0) - b.unwrap_or(90.0).min(90.0)) / 90.0;
            self.compare(
                "Loop gain",
                what,
                [verdict(a), verdict(b)],
                [say(a), say(b)],
                grew,
            );
        }
        self.left_out(
            "Loop gain",
            points.iter().skip(MOST).map(|p| p.reference.as_str()),
        );
        Ok(())
    }

    fn pool(&mut self) -> Result<&WarmWorkerPool, String> {
        if self.pool.is_none() {
            self.pool = Some((self.of.pool)()?);
        }
        self.pool.as_ref().ok_or_else(|| "no worker".to_string())
    }

    fn values(&mut self, changes: &[ValueChange]) -> Result<(), String> {
        let of = self.of;
        let mut then = of.opts.clone();
        then.inject_ammeters = true;
        let now = then.clone();
        let mut doc = of.doc.clone();
        for c in changes {
            let parts = of.doc.components.iter().enumerate();
            for (i, part) in parts.filter(|(_, p)| p.part == c.part || p.reference == c.part) {
                then.value_overrides.insert(part.id, c.value.clone());
                doc.components[i].value.clone_from(&c.value);
            }
        }
        self.tell("Running the circuit with and without it…")?;
        let cases = [now, then];
        self.pool()?;
        let Some(pool) = self.pool.as_ref() else {
            return Ok(());
        };
        let bench = Bench {
            doc: of.doc,
            opts: of.opts,
            analysis: of.analysis,
            pool,
            cancel: of.cancel,
        };
        let mut runs = bench.run_cases(&cases)?.into_iter();
        match (runs.next(), runs.next()) {
            (Some(Ok(a)), Some(Ok(b))) => {
                let (old, new) = (a.check(of.doc, &cases[0]), b.check(of.doc, &cases[1]));
                self.checked.insert("Checks");
                for f in new.findings.iter().filter(|f| f.severity != "INFO") {
                    let same = |g: &&crate::CircuitLintFinding| {
                        g.rule == f.rule && g.reference == f.reference
                    };
                    let was = old.findings.iter().find(same);
                    let is_new =
                        was.map_or(true, |w| w.severity != "ERROR" && f.severity == "ERROR");
                    if is_new {
                        let before = was.map_or("Passed".to_string(), |w| w.headline.clone());
                        self.cost(
                            "Checks",
                            &f.reference,
                            [before, f.headline.clone()],
                            f.severity == "ERROR",
                        );
                    }
                }
                for l in of.limits.iter().filter(|l| applies_to(l, &a.plot)) {
                    let [was, will] =
                        [&a, &b].map(|s| check_spec(l, &s.plot, &s.deck.ammeter_branches));
                    self.checked.insert("Limits");
                    if was.pass && !will.pass {
                        let say = [was.measured_text(), will.measured_text()];
                        self.cost("Limits", &l.name, say, true);
                    }
                }
            }
            (Some(Ok(_)), Some(Err(_))) => {
                let say = ["Runs".to_string(), "Has no solution".to_string()];
                self.cost("Simulation", "the circuit", say, true);
            }
            (Some(Err(e)), _) => self
                .not_checked
                .push(format!("The present circuit does not run: {e}")),
            _ => {}
        }

        // Loops and supplies the parts belong to.
        let mut nets: BTreeSet<NetId> = BTreeSet::new();
        let mut on_supply = false;
        for c in changes {
            for part in &of.doc.components {
                if part.part != c.part && part.reference != c.part {
                    continue;
                }
                on_supply |= ComponentClass::classify(part) == ComponentClass::Capacitor;
                let pins = part
                    .pins
                    .iter()
                    .filter_map(|p| of.doc.pins.get(p.0 as usize));
                nets.extend(pins.filter_map(|p| p.net));
            }
        }
        let names: Vec<&str> = nets
            .iter()
            .filter_map(|n| of.doc.nets.get(n.0 as usize))
            .filter(|n| !n.is_ground)
            .map(|n| n.name.as_str())
            .collect();
        self.loops(&loops_on(of.doc, &names), &cases[1])?;
        if let Some(copper) = of.copper.filter(|_| on_supply) {
            for load in loads(of.doc)
                .iter()
                .filter(|l| names.contains(&l.net.as_str()))
                .take(MOST)
            {
                let what = format!("{} on {}", load.part, load.net);
                if let Some(volts) = load.volts {
                    self.supply(&what, load, volts, [(of.doc, copper), (&doc, copper)])?;
                }
            }
        }
        Ok(())
    }
}

/// The least phase margin in all cases. None if the loop gain never reaches 0 dB.
fn margin(r: &LoopGainResult) -> Option<f64> {
    if r.mag_db.iter().all(|m| *m <= 0.0) {
        return None;
    }
    let least = r.converter.as_ref().and_then(|c| c.margin_deg);
    Some(
        least
            .map(|m| m[0])
            .or(r.stability.phase_margin_deg)
            .unwrap_or(0.0),
    )
}

/// Feedback loops that something on one of these nets is part of: at the output of an amplifier or a
/// converter, or in the network that leads back from it.
fn loops_on(doc: &SchematicDocument, nets: &[&str]) -> Vec<LoopBreakPoint> {
    let mut seen = BTreeSet::new();
    let mut found = loop_break_points(doc);
    found.retain(|p| {
        let Some(part) = doc.components.iter().find(|c| c.id == p.component) else {
            return false;
        };
        if ComponentClass::classify(part) == ComponentClass::OpAmp || p.converter.is_some() {
            let name = |n: NetId| doc.nets.get(n.0 as usize).map(|n| n.name.as_str());
            let mut own: Vec<&str> = part
                .pins
                .iter()
                .filter_map(|p| doc.pins.get(p.0 as usize))
                .filter(|p| p.kind == PinKind::Output)
                .filter_map(|p| name(p.net?))
                .collect();
            own.push(&p.net);
            if p.converter.is_some() {
                let design = feedback_design(doc, part, &HashMap::new());
                own.extend(design.and_then(|d| name(d.output)));
            }
            // An amplifier has a loop for each of its inputs, and both see the same output.
            own.iter().any(|n| nets.contains(n)) && seen.insert(p.component)
        } else {
            false
        }
    });
    found
}

fn copper_of(layout: &BoardLayout, patch: &Patch) -> Vec<Changed> {
    let of = |t: &Track, width: f64| Changed {
        net: t.net,
        layer: t.layer,
        ends: [t.from, t.to],
        half: width / 2.0,
    };
    let wider = patch
        .widths
        .iter()
        .filter_map(|&(i, w)| layout.tracks.get(i).map(|t| of(t, w)));
    wider
        .chain(patch.tracks.iter().map(|t| of(t, t.width)))
        .collect()
}

fn dot(net: usize, layer: usize, at: Point, width: f64) -> Track {
    Track {
        net,
        layer,
        from: at,
        to: at,
        width,
        source: usize::MAX,
    }
}

fn frame(outline: &[Point]) -> [Point; 2] {
    let mut out = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
    for p in outline {
        for k in 0..2 {
            out[0][k] = out[0][k].min(p[k]);
            out[1][k] = out[1][k].max(p[k]);
        }
    }
    out
}
