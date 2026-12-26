//! Design Review: every judgement of the layout that can be made without a question, worst first.
//! Each is the answer of the tool it names, without what the tool would try as a fix.

use std::sync::atomic::{AtomicUsize, Ordering};

use probio_core::signal::PlotData;
use probio_kicad::{Assumptions, SchematicDocument};
use serde::{Deserialize, Serialize};

use super::cooling::{BoardHeat, Surroundings};
use super::crosstalk::{self, CrosstalkQuestion};
use super::distances::Way;
use super::emission::{EmissionQuestion, EmissionStudy};
use super::insulation;
use super::pairs::{self, PairQuestion};
use super::supply::{
    loads, Need, SupplyCopper, SupplyVerdict, UP_TO_HZ, USUAL_SHARE, USUAL_STEP_A,
};
use super::switching::{inspect, rail_volts, stages, Given, LoopVerdict};
use super::BoardCopper;
use crate::checks::BoardFlows;

/// Chips whose supply is solved. The first are those with the most supply pins.
const SUPPLIES: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Switching,
    Supplies,
    Heat,
    Pairs,
    Crosstalk,
    Emissions,
    Distances,
}

impl Area {
    /// The quick ones first.
    pub const ALL: [Self; 7] = [
        Self::Distances,
        Self::Pairs,
        Self::Crosstalk,
        Self::Emissions,
        Self::Heat,
        Self::Switching,
        Self::Supplies,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Switching => "Switching Loop",
            Self::Supplies => "Supply Impedance",
            Self::Heat => "Board Temperature",
            Self::Pairs => "Differential Pairs",
            Self::Crosstalk => "Crosstalk",
            Self::Emissions => "Radiated Emissions",
            Self::Distances => "Creepage and Clearance",
        }
    }
}

/// One thing that was judged.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Judged {
    pub area: Area,
    pub part: Option<String>,
    pub net: Option<String>,
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    /// Where it is on the board, if it is a way over its surface.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub way: Option<Way>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AreaReview {
    pub area: Area,
    pub name: &'static str,
    pub judged: Vec<Judged>,
    /// What was not judged, and why.
    pub left_out: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Reviewed<'a> {
    pub doc: &'a SchematicDocument,
    pub copper: &'a BoardCopper,
    /// What a run sent through the board, if there was one.
    pub flows: Option<&'a BoardFlows>,
    pub plot: Option<&'a PlotData>,
    pub given: &'a Assumptions,
    /// Changes to the layout that are taken as made.
    pub tried: &'a Tried,
}

/// Changes to the layout, for the tools that can solve several at once.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct Tried {
    pub crosstalk: Vec<crosstalk::Change>,
    pub emissions: Vec<super::emission::Change>,
}

impl Tried {
    pub const NOTHING: &'static Self = &Self {
        crosstalk: Vec::new(),
        emissions: Vec::new(),
    };
}

/// The worst first. What can't be told comes before what is fine.
#[must_use]
pub fn rank(verdict: LoopVerdict) -> u8 {
    match verdict {
        LoopVerdict::Bad => 0,
        LoopVerdict::Risky => 1,
        LoopVerdict::Open => 2,
        LoopVerdict::Good => 3,
    }
}

/// Judge one area. None if `go_on` said to stop.
pub fn review(area: Area, of: Reviewed, go_on: &mut dyn FnMut() -> bool) -> Option<AreaReview> {
    let mut out = AreaReview {
        area,
        name: area.name(),
        judged: Vec::new(),
        left_out: Vec::new(),
    };
    if !go_on() {
        return None;
    }
    match area {
        Area::Switching => switching(of, &mut out, go_on)?,
        Area::Supplies => supplies(of, &mut out, go_on)?,
        Area::Heat => heat(of, &mut out),
        Area::Pairs => pairs_of(of, &mut out, go_on)?,
        Area::Crosstalk => crosstalk_of(of, &mut out, go_on)?,
        Area::Emissions => emissions(of, &mut out),
        Area::Distances => distances_of(of, &mut out, go_on)?,
    }
    out.judged.sort_by_key(|j| rank(j.verdict));
    Some(out)
}

/// Judge all areas, two at a time: each uses more than one core for only part of its work.
///
/// # Panics
/// If judging one of them did.
#[must_use]
pub fn review_all(of: Reviewed) -> Vec<AreaReview> {
    // The long ones are at the end of the list, and best begun first.
    let next = AtomicUsize::new(0);
    let work = || {
        let mut found = Vec::new();
        while let Some(&area) = Area::ALL
            .iter()
            .rev()
            .nth(next.fetch_add(1, Ordering::Relaxed))
        {
            found.extend(review(area, of, &mut || true));
        }
        found
    };
    let mut all = std::thread::scope(|s| {
        let other = s.spawn(work);
        let mut all = work();
        match other.join() {
            Ok(found) => all.extend(found),
            Err(panic) => std::panic::resume_unwind(panic),
        }
        all
    });
    all.sort_by_key(|a| Area::ALL.iter().position(|&k| k == a.area));
    all
}

fn switching(of: Reviewed, out: &mut AreaReview, go_on: &mut dyn FnMut() -> bool) -> Option<()> {
    let found = stages(of.doc);
    if found.is_empty() {
        out.left_out
            .push("No switching regulator or half bridge was found".into());
    }
    for stage in &found {
        let given = Given {
            rail_volts: rail_volts(of.doc, stage),
            ..Given::default()
        };
        let r = inspect(of.doc, Some(of.copper), stage, &given, &mut |_| go_on())?;
        out.judged.push(Judged {
            way: None,
            area: Area::Switching,
            part: Some(stage.name.clone()),
            net: None,
            verdict: r.verdict,
            headline: format!("{}: {}", stage.name, r.headline),
            because: r.because,
            todo: r.todo,
        });
    }
    Some(())
}

fn supplies(of: Reviewed, out: &mut AreaReview, go_on: &mut dyn FnMut() -> bool) -> Option<()> {
    let found = loads(of.doc);
    if found.is_empty() {
        out.left_out
            .push("No chip with a named supply was found".into());
    }
    let (known, unknown): (Vec<_>, Vec<_>) = found.iter().partition(|l| l.volts.is_some());
    let named = |l: &&super::supply::Load| format!("{} on {}", l.part, l.net);
    for load in known.iter().take(SUPPLIES) {
        let need = Need::asked(load.volts?, USUAL_SHARE, USUAL_STEP_A, UP_TO_HZ);
        let need = match need {
            Ok(need) => need,
            Err(e) => {
                out.left_out.push(format!("{}: {e}", named(load)));
                continue;
            }
        };
        let r = SupplyCopper::new(of.doc, Some(of.copper), load, load.volts, &mut |_| go_on())?
            .judge(need);
        out.judged.push(Judged {
            way: None,
            area: Area::Supplies,
            verdict: match r.verdict {
                SupplyVerdict::Good => LoopVerdict::Good,
                SupplyVerdict::Risky => LoopVerdict::Risky,
                SupplyVerdict::Bad => LoopVerdict::Bad,
                SupplyVerdict::Open => LoopVerdict::Open,
            },
            headline: format!("{} on {}: {}", r.part, r.net, r.headline),
            part: Some(r.part),
            net: Some(r.net),
            because: r.because,
            todo: r.todo,
        });
    }
    let mut say = |list: Vec<String>, why: &str| {
        if !list.is_empty() {
            out.left_out.push(format!("{}: {why}", list.join(", ")));
        }
    };
    say(
        known.iter().skip(SUPPLIES).map(named).collect(),
        "not solved here. Open the tool for them",
    );
    say(
        unknown.iter().map(named).collect(),
        "the voltage is not known",
    );
    Some(())
}

fn heat(of: Reviewed, out: &mut AreaReview) {
    let mut around = Surroundings::given(of.given);
    let parts = &of.copper.layout.footprints;
    around
        .watts
        .retain(|p, _| parts.iter().any(|f| f.reference == *p));
    if of.flows.is_none() && around.watts.is_empty() {
        out.left_out
            .push("No simulation, so the dissipation of the parts is not known".into());
        return;
    }
    let around = match around.checked() {
        Ok(around) => around,
        Err(e) => return out.left_out.push(e),
    };
    let still = BoardFlows::default();
    let r = BoardHeat::new(of.doc, of.copper, of.flows.unwrap_or(&still), around).report;
    if !r.unknown.is_empty() {
        out.left_out.push(format!(
            "{}: how much heat {} not known",
            r.unknown.join(", "),
            if r.unknown.len() == 1 {
                "it gives off is"
            } else {
                "they give off is"
            },
        ));
    }
    out.judged.push(Judged {
        way: None,
        area: Area::Heat,
        part: r.parts.first().map(|p| p.part.clone()),
        net: None,
        verdict: r.verdict,
        headline: r.headline,
        because: r.because,
        todo: r.todo,
    });
}

fn pairs_of(of: Reviewed, out: &mut AreaReview, go_on: &mut dyn FnMut() -> bool) -> Option<()> {
    let mut ask = |net: Option<String>| {
        let question = PairQuestion {
            in_3d: false,
            net,
            given: of.given.clone(),
            ..PairQuestion::default()
        };
        pairs::judge_while(of.doc, of.copper, &question, &mut |_| go_on())
    };
    let said = |row: pairs::PairRow, because: String, todo: String| Judged {
        way: None,
        area: Area::Pairs,
        part: None,
        net: Some(row.net),
        verdict: row.verdict,
        headline: row.headline,
        because,
        todo,
    };
    match ask(None) {
        Ok(first) => {
            // Each that is not fine gets its own reason.
            let more = first.pairs.iter().filter(|p| p.net != first.row.net);
            let more: Vec<pairs::PairRow> = more.cloned().collect();
            out.judged.push(said(first.row, first.because, first.todo));
            for row in more {
                let asked = (row.verdict != LoopVerdict::Good).then(|| ask(Some(row.net.clone())));
                out.judged.push(match asked {
                    Some(Ok(r)) => said(r.row, r.because, r.todo),
                    _ => said(row, String::new(), String::new()),
                });
            }
        }
        Err(e) => out.left_out.push(e),
    }
    go_on().then_some(())
}

/// Nets that get a line of their own besides the worst.
const MOST_NETS: usize = 3;

fn crosstalk_of(of: Reviewed, out: &mut AreaReview, go_on: &mut dyn FnMut() -> bool) -> Option<()> {
    let question = CrosstalkQuestion {
        given: of.given.clone(),
        tried: of.tried.crosstalk.clone(),
        ..CrosstalkQuestion::default()
    };
    match crosstalk::judge_while(of.doc, of.copper, of.plot, &question, &mut |_| go_on()) {
        Ok(r) => {
            let others = r.others.into_iter().filter(|o| {
                o.net != r.net && matches!(o.verdict, LoopVerdict::Bad | LoopVerdict::Risky)
            });
            let others: Vec<_> = others.collect();
            // Lines of a bus all disturb each other. The first few tell, and the tool lists the rest.
            let (first, rest) = others.split_at(others.len().min(MOST_NETS));
            let more = (!rest.is_empty()).then(|| {
                let volts = rest.iter().map(|o| o.volts.abs()).fold(0.0, f64::max);
                let is_bad = rest.iter().any(|o| o.verdict == LoopVerdict::Bad);
                Judged {
                    way: None,
                    area: Area::Crosstalk,
                    part: None,
                    net: None,
                    verdict: if is_bad {
                        LoopVerdict::Bad
                    } else {
                        LoopVerdict::Risky
                    },
                    headline: match rest.len() {
                        1 => "Coupling into another net".into(),
                        n => format!("Coupling into {n} more nets"),
                    },
                    because: format!("Up to {:.0} mV. Crosstalk lists each net.", volts * 1e3),
                    todo: String::new(),
                }
            });
            let others: Vec<Judged> = first
                .iter()
                .map(|o| Judged {
                    way: None,
                    area: Area::Crosstalk,
                    part: None,
                    verdict: o.verdict,
                    headline: format!("{} couples into {}", o.by, o.net),
                    because: format!("Up to {:.0} mV.", o.volts.abs() * 1e3),
                    net: Some(o.net.clone()),
                    todo: String::new(),
                })
                .collect();
            out.judged.push(Judged {
                way: None,
                area: Area::Crosstalk,
                part: None,
                net: Some(r.net),
                verdict: r.verdict,
                headline: r.headline,
                because: r.because,
                todo: r.todo,
            });
            out.judged.extend(others);
            out.judged.extend(more);
        }
        Err(e) => out.left_out.push(e),
    }
    go_on().then_some(())
}

fn distances_of(of: Reviewed, out: &mut AreaReview, go_on: &mut dyn FnMut() -> bool) -> Option<()> {
    let found = insulation::judge_while(of.doc, of.copper, of.plot, of.given, go_on)?;
    out.left_out.extend(found.left_out);
    out.judged.extend(found.gaps.into_iter().map(|g| {
        let [net, _] = g.nets;
        Judged {
            area: Area::Distances,
            part: g.across.first().cloned(),
            net: Some(net),
            verdict: g.verdict,
            headline: g.headline,
            because: g.because,
            todo: g.todo,
            way: g.creepage.or(g.clearance),
        }
    }));
    Some(())
}

fn emissions(of: Reviewed, out: &mut AreaReview) {
    let question = EmissionQuestion::default().with(of.given, of.doc);
    match EmissionStudy::new(of.doc, of.copper, of.plot, &question) {
        Ok(study) => {
            let r = study.report(&of.tried.emissions);
            if !r.unknown.is_empty() {
                out.left_out.push(format!(
                    "{}: how fast they switch is not known",
                    r.unknown.join(", ")
                ));
            }
            out.judged.push(Judged {
                way: None,
                area: Area::Emissions,
                part: None,
                net: r.nets.first().map(|n| n.signal.net.clone()),
                verdict: r.verdict,
                headline: r.headline,
                because: r.because,
                todo: r.todo,
            });
        }
        Err(e) => out.left_out.push(e),
    }
}
