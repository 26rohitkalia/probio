//! What a board goes through on a bad day: a supply connected backwards, a short, plugging in while
//! the supply is on, and static. The parts are simple models, so this finds what clearly breaks and
//! cannot promise that anything survives.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use probio_core::NetId;
use probio_kicad::{ComponentClass, SchematicComponent};
use serde::{Deserialize, Serialize};

use super::copper::is_entry;
use super::{list, volts, Board, Supply, SupplyFrom};
use crate::bench::{loads_of, Bench, Solved};
use crate::checks::stress_reports;
use crate::deck::{
    AnalysisConfig, DeckOptions, ModelNote, NodeFaultMode, SupplyCase, VirtualBenchElement,
};
use crate::regulators::far_side;

/// Contact discharge of the usual test for things people touch (IEC 61000-4-2, level 4).
const STATIC_V: f64 = 8000.0;
/// A clamp or a capacitor that does its job keeps static well under this.
const CAUGHT_V: f64 = 60.0;
/// So many connector pins at most, each a run of its own.
const MOST_PINS: usize = 12;
/// Below ground by this much, the diode inside a chip carries over a tenth of an amp.
const CLAMP_V: f64 = 0.9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Abuse {
    Reversed,
    PluggedIn,
    Shorted,
    Static,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Something gets more than it takes.
    Hurt,
    /// Nothing that could be judged gets more than it takes.
    Fine,
    /// The simulation found no answer.
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbuseResult {
    pub test: Abuse,
    /// The net it was done to.
    pub net: String,
    pub outcome: Outcome,
    pub headline: String,
    /// A line for each part that suffers, or for what else is worth knowing.
    pub details: Vec<(Option<String>, String)>,
}

/// Peaks at every supply pin of every chip that are out of line with normal use.
fn chips_hurt(now: &Board, normal: &Board) -> Vec<(Option<String>, String)> {
    let mut out: Vec<(Option<String>, String)> = Vec::new();
    for chip in &now.chips {
        let mut seen: Vec<NetId> = Vec::new();
        for pin in chip.pins(now.doc).filter(|p| now.is_supply_pin(p)) {
            let Some(net) = pin.net.filter(|n| !seen.contains(n)) else {
                continue;
            };
            seen.push(net);
            let (Some(is), Some(was)) = (now.raw_level(net), normal.raw_level(net)) else {
                continue;
            };
            let name = now.describe(net);
            // The diode every chip has from ground takes a leak of reversed current without harm.
            if is.min < -CLAMP_V && was.min > -0.1 {
                let text = format!("gets {} on {name}", volts(is.min));
                out.push((Some(chip.part.to_string()), text));
            } else if was.max > 0.5 && is.max > was.max * 1.2 + 0.3 {
                let text = format!(
                    "gets {} on {name}, which is normally at {}",
                    volts(is.max),
                    volts(was.max)
                );
                out.push((Some(chip.part.to_string()), text));
            }
        }
    }
    out
}

/// What the checks object to in this run that they did not in normal use.
fn new_findings(
    now: &[super::CircuitLintFinding],
    normal: &[super::CircuitLintFinding],
    rules: &[&str],
    only_volts: bool,
) -> Vec<(Option<String>, String)> {
    now.iter()
        .filter(|f| f.severity == super::PROBLEM && rules.contains(&&f.rule[..]))
        .filter(|f| !only_volts || f.rule != "stress" || f.headline.contains("voltage"))
        .filter(|f| {
            let same = |o: &&super::CircuitLintFinding| {
                o.rule == f.rule && o.reference == f.reference && o.severity == f.severity
            };
            !normal.iter().any(|o| same(&o))
        })
        .map(|f| {
            (
                Some(f.reference.clone()),
                format!("is {}", lower_first(&f.headline)),
            )
        })
        .collect()
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The diode from ground to each supply that chips have inside, which conducts when it is reversed.
fn clamps(board: &Board, solved: &Solved) -> String {
    let nets: BTreeSet<&str> = board
        .chips
        .iter()
        .flat_map(|c| c.pins(board.doc))
        .filter(|p| board.is_supply_pin(p))
        .filter_map(|p| solved.deck.net_map.get(board.net_name(p.net?)))
        .map(String::as_str)
        .collect();
    let mut out = ".model CHIPCLAMP D(is=1e-14 rs=1)".to_string();
    for (i, node) in nets.iter().enumerate() {
        let _ = write!(out, "\nD_CLAMP_{i} 0 {node} CHIPCLAMP");
    }
    out
}

/// The largest current a source gives.
fn peak_from(run: &Solved, supply: &Supply) -> Option<f64> {
    let node = run.deck.net_map.get(&supply.net)?;
    let branch = supply
        .part
        .as_ref()
        .and_then(|p| run.deck.ammeter_branches.get(p).cloned())
        .unwrap_or_else(|| format!("v_pwr_{node}#branch"));
    let ys = run.plot.find_trace(&branch)?.values.as_real();
    Some(ys.iter().fold(0.0, |m: f64, a| m.max(a.abs())))
}

/// Surge protectors on a net. They are left out of the simulation, so they must be taken at their word.
fn protectors<'a>(board: &Board<'a>, net: NetId) -> Vec<&'a str> {
    let mut found: Vec<&str> = board
        .fitted_pins_on(net)
        .map(|p| &board.doc.components[p.component.0 as usize])
        .filter(|c| {
            let name = format!("{} {} {}", c.reference, c.value, c.lib_id).to_ascii_uppercase();
            let left_out = |n: &ModelNote| n.reference == c.reference && n.left_out;
            [
                "TVS", "ESD", "SMAJ", "SMBJ", "SMCJ", "P6KE", "USBLC", "VARISTOR",
            ]
            .iter()
            .any(|k| name.contains(k))
                && board.input.model_notes.iter().any(left_out)
        })
        .map(|c| c.part.as_str())
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

fn trusts(part: &str) -> (Option<String>, String) {
    let text = "protects this net. Its clamping is not simulated";
    (Some(part.to_string()), text.to_string())
}

/// Nets a finger can reach: those of connectors, without supplies and ground.
fn touchable(board: &Board, supplies: &[Supply]) -> Vec<NetId> {
    let doc = board.doc;
    let mut nets: Vec<NetId> = doc
        .components
        .iter()
        .enumerate()
        .filter(|(i, c)| board.fitted[*i] && is_connector(c, board.class[*i]))
        .flat_map(|(_, c)| super::pins_of(doc, c))
        .filter_map(|p| p.net)
        .filter(|n| !super::is_ground(doc, *n))
        .filter(|n| doc.nets[n.0 as usize].pins.len() > 1)
        .filter(|n| supplies.iter().all(|s| s.net != board.net_name(*n)))
        .collect();
    nets.sort_by_key(|n| n.0);
    nets.dedup();
    nets
}

fn is_connector(comp: &SchematicComponent, class: ComponentClass) -> bool {
    is_entry(comp)
        && matches!(
            class,
            ComponentClass::DnpMechanical | ComponentClass::Subcircuit
        )
}

impl Bench<'_> {
    /// Put the board through each test. Every result stands for one run on one net.
    pub fn abuse(&self, progress: impl Fn(usize, usize)) -> Result<Vec<AbuseResult>, String> {
        let mut usual = self.opts.clone();
        usual.inject_ammeters = true;
        let normal = self.run_cases(std::slice::from_ref(&usual))?.remove(0)?;
        let loads = loads_of(&usual);
        let stress = stress_reports(self.doc, &normal.plot, &normal.deck.ammeter_branches);
        let normal_input = normal.input(self.doc, &usual, &loads, &stress);
        let normal_board = Board::new(&normal_input);
        let normal_report = normal.check(self.doc, &usual);
        let supplies = &normal_report.power;

        let inputs: Vec<&Supply> = supplies
            .iter()
            .filter(|s| s.is_input())
            .filter(|s| s.from == SupplyFrom::Source || self.enters(&normal_board, &s.net))
            .collect();
        let made: Vec<&Supply> = supplies
            .iter()
            .filter(|s| s.from == SupplyFrom::Regulator)
            .collect();
        let mut touch = touchable(&normal_board, supplies);
        touch.truncate(MOST_PINS);
        let total = 2 * inputs.len() + made.len() + touch.len();
        let clamps = clamps(&normal_board, &normal);
        let case = |case: SupplyCase| {
            let mut opts = usual.clone();
            opts.supply_case = case;
            opts.extra_models.push(clamps.clone());
            opts
        };
        let mut results = Vec::new();

        // Backwards: long enough for every capacitor to follow.
        let cases: Vec<_> = inputs
            .iter()
            .map(|s| case(SupplyCase::Reversed { net: s.net.clone() }))
            .collect();
        for ((s, opts), run) in inputs.iter().zip(&cases).zip(self.run_cases(&cases)?) {
            let hurt = run.as_ref().ok().map(|run| {
                let (mut hurt, report) = self.compare(run, opts, &normal_board);
                let rules = ["stress", "polarity", "gate-voltage"];
                hurt.extend(new_findings(
                    &report,
                    &normal_report.findings,
                    &rules,
                    false,
                ));
                hurt
            });
            let mut notes = Vec::new();
            if let Some(peak) = run.as_ref().ok().and_then(|r| peak_from(r, s)) {
                if peak > 1.0 + 5.0 * s.amps {
                    let text = "Reverse current in amperes flows through them. A fuse would open";
                    notes.push((None, text.to_string()));
                }
            }
            let name = format!("{} backwards", s.net);
            results.push(judge(Abuse::Reversed, &s.net, &name, hurt, notes));
            progress(results.len(), total);
        }

        // Plugged in while on: over within microseconds.
        let quick = AnalysisConfig::Transient {
            step_s: 2e-8,
            stop_s: 2e-4,
            start_s: 0.0,
            max_step_s: Some(1e-7),
            uic: false,
        };
        let plug = Bench {
            analysis: &quick,
            ..*self
        };
        let cases: Vec<_> = inputs
            .iter()
            .map(|s| case(SupplyCase::PluggedIn { net: s.net.clone() }))
            .collect();
        for ((s, opts), run) in inputs.iter().zip(&cases).zip(plug.run_cases(&cases)?) {
            let mut notes = Vec::new();
            let hurt = run.as_ref().ok().map(|run| {
                let (mut hurt, report) = self.compare(run, opts, &normal_board);
                let rules = ["stress", "gate-voltage"];
                hurt.extend(new_findings(&report, &normal_report.findings, &rules, true));
                let node = run.deck.net_map.get(&s.net);
                if let Some(t) = node.and_then(|n| run.plot.find_trace(n)) {
                    let peak = t.values.as_real().iter().fold(0.0, |m: f64, v| m.max(*v));
                    if peak > 1.05 * s.volts {
                        notes.push((None, format!("{} rings up to {}", s.net, volts(peak))));
                    } else {
                        notes.push((None, format!("{} does not overshoot", s.net)));
                    }
                }
                hurt
            });
            let guards = self.net(&s.net).map(|n| protectors(&normal_board, n));
            let guards = guards.unwrap_or_default();
            let hurt = hurt.map(|h| if guards.is_empty() { h } else { Vec::new() });
            notes.extend(guards.iter().map(|g| trusts(g)));
            let name = format!("{} plugged in while on", s.net);
            results.push(judge(Abuse::PluggedIn, &s.net, &name, hurt, notes));
            progress(results.len(), total);
        }

        // Shorts, on each supply made on the board.
        let cases: Vec<_> = made
            .iter()
            .map(|s| {
                let mut opts = usual.clone();
                opts.virtual_bench
                    .push(VirtualBenchElement::NodeFaultSwitch {
                        net_name: s.net.clone(),
                        mode: NodeFaultMode::ShortToGnd,
                    });
                opts
            })
            .collect();
        for ((s, opts), run) in made.iter().zip(&cases).zip(self.run_cases(&cases)?) {
            let mut notes = Vec::new();
            let hurt = run.as_ref().ok().map(|run| {
                let (_, report) = self.compare(run, opts, &normal_board);
                let fallen: Vec<&str> = supplies
                    .iter()
                    .filter(|o| o.net != s.net && o.named && o.volts > 0.5)
                    .filter(|o| {
                        let node = run.deck.net_map.get(&o.net);
                        let trace = node.and_then(|n| run.plot.find_trace(n));
                        let last = trace.and_then(|t| t.values.as_real().last().copied());
                        last.is_some_and(|v| v < 0.8 * o.volts)
                    })
                    .map(|o| &o.net[..])
                    .collect();
                notes.push((
                    None,
                    if fallen.is_empty() {
                        "The other supplies stay up".to_string()
                    } else {
                        format!("Takes down {}", list(&fallen))
                    },
                ));
                if let Some(part) = &s.part {
                    let text = "has no current limit in this simulation. Check the datasheet for internal protection";
                    notes.push((Some(part.clone()), text.to_string()));
                }
                let mut hurt = new_findings(&report, &normal_report.findings, &["stress"], false);
                // The regulator itself is the note above: what it gives here is not real.
                hurt.retain(|(p, _)| p.as_ref() != s.part.as_ref());
                hurt
            });
            let name = format!("{} shorted to ground", s.net);
            results.push(judge(Abuse::Shorted, &s.net, &name, hurt, notes));
            progress(results.len(), total);
        }

        // Static, into each connector pin.
        let spark = |uic| AnalysisConfig::Transient {
            step_s: 1e-9,
            stop_s: 1e-6,
            start_s: 0.0,
            max_step_s: Some(2e-9),
            uic,
        };
        let zap = |uic, cases: &[DeckOptions]| {
            Bench {
                analysis: &spark(uic),
                ..*self
            }
            .run_cases(cases)
        };
        let node_of = |net: &NetId| {
            normal
                .deck
                .net_map
                .get(normal_board.net_name(*net))
                .cloned()
        };
        let cases: Vec<_> = touch
            .iter()
            .map(|net| {
                let mut opts = usual.clone();
                if let Some(node) = node_of(net) {
                    // 150 pF charged to the test voltage and let go through 330 ohms.
                    opts.extra_models.push(format!(
                        "V_ESD esd_gun 0 dc 0 PWL(0 0 10n 0 11n {STATIC_V:e})\n\
                         C_ESD esd_gun esd_tip 150p\nR_ESD esd_tip {node} 330"
                    ));
                }
                opts
            })
            .collect();
        let mut runs = zap(false, &cases)?;
        // Some boards only solve in steps this small from cold. For static that makes no difference.
        let stuck: Vec<usize> = (0..runs.len()).filter(|&i| runs[i].is_err()).collect();
        let again: Vec<DeckOptions> = stuck.iter().map(|&i| cases[i].clone()).collect();
        if !again.is_empty() {
            for (i, run) in stuck.into_iter().zip(zap(true, &again)?) {
                runs[i] = run;
            }
        }
        for (net, run) in touch.iter().zip(runs) {
            let name = normal_board.describe(*net).into_owned();
            let peak = run.ok().and_then(|run| {
                let ys = run
                    .plot
                    .find_trace(&node_of(net)?)?
                    .values
                    .as_real()
                    .into_owned();
                Some(ys.iter().fold(0.0, |m: f64, v| m.max(v.abs())))
            });
            let on_it: Vec<&str> = normal_board
                .chips
                .iter()
                .filter(|c| c.pins(self.doc).any(|p| p.net == Some(*net)))
                .map(|c| c.part)
                .collect();
            let guards = protectors(&normal_board, *net);
            let hurt = peak.map(|peak| {
                if peak < CAUGHT_V || !guards.is_empty() {
                    return Vec::new();
                }
                let text = format!("sees {}", volts(peak));
                if on_it.is_empty() {
                    return vec![(None, format!("The net {text}"))];
                }
                on_it
                    .iter()
                    .map(|c| (Some((*c).to_string()), text.clone()))
                    .collect()
            });
            let mut notes: Vec<_> = guards.iter().map(|g| trusts(g)).collect();
            let seen = peak.filter(|_| guards.is_empty()).map(|p| {
                let text = if p < 0.5 {
                    "Absorbed: no significant voltage change".to_string()
                } else if p < CAUGHT_V {
                    format!("Held to {}", volts(p))
                } else {
                    "No protection on the net except the internal structures of the chips"
                        .to_string()
                };
                (None, text)
            });
            notes.extend(seen);
            results.push(judge(
                Abuse::Static,
                normal_board.net_name(*net),
                &format!("Static on {name}"),
                hurt,
                notes,
            ));
            progress(results.len(), total);
        }
        Ok(results)
    }

    /// The supply comes in through a connector, directly or behind a fuse, a diode or a switch.
    fn enters(&self, board: &Board, name: &str) -> bool {
        let Some(net) = self.net(name) else {
            return false;
        };
        let on = |net: NetId| {
            board
                .fitted_pins_on(net)
                .map(|p| p.component.0 as usize)
                .collect::<Vec<_>>()
        };
        let entry = |net: NetId| on(net).iter().any(|&k| is_entry(&self.doc.components[k]));
        entry(net)
            || on(net)
                .into_iter()
                .filter(|&k| {
                    matches!(
                        board.class[k],
                        ComponentClass::Diode | ComponentClass::Inductor | ComponentClass::Switch
                    ) || self.doc.components[k].reference.starts_with('F')
                })
                .filter_map(|k| far_side(self.doc, &self.doc.components[k], net))
                .any(|far| !super::is_ground(self.doc, far) && entry(far))
    }

    fn net(&self, name: &str) -> Option<NetId> {
        self.doc.nets.iter().find(|n| n.name == name).map(|n| n.id)
    }

    /// Chips that get a wrong voltage in this run, and everything the checks say about it.
    fn compare(
        &self,
        run: &Solved,
        opts: &DeckOptions,
        normal: &Board,
    ) -> (
        Vec<(Option<String>, String)>,
        Vec<super::CircuitLintFinding>,
    ) {
        let loads = loads_of(opts);
        let input = run.input(self.doc, opts, &loads, &[]);
        let board = Board::new(&input);
        (
            chips_hurt(&board, normal),
            run.check(self.doc, opts).findings,
        )
    }
}

fn judge(
    test: Abuse,
    net: &str,
    what: &str,
    hurt: Option<Vec<(Option<String>, String)>>,
    notes: Vec<(Option<String>, String)>,
) -> AbuseResult {
    let (outcome, headline, mut details) = match hurt {
        None => (Outcome::Unknown, format!("{what}: no solution"), Vec::new()),
        Some(hurt) if hurt.is_empty() => (Outcome::Fine, what.to_string(), hurt),
        Some(hurt) => (Outcome::Hurt, what.to_string(), hurt),
    };
    details.dedup();
    details.extend(notes);
    AbuseResult {
        test,
        net: net.to_string(),
        outcome,
        headline,
        details,
    }
}
