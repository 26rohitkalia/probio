//! Another part in the place of one: the same circuit run with each, and what that changes.

use probio_kicad::{harvest_ratings, ComponentClass, SchematicDocument, SpecAssertion};
use probio_sim::checks::stress_reports;
use probio_sim::{applies_to, check_spec, name_traces, Bench, BoardReport, Solved, SpecResult};
use serde::{Deserialize, Serialize};

use crate::changes::{Changes, Run, Version};

/// What the shop says about the other part. What is not given stays unknown: the ratings of the
/// part it replaces are not its own.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Substitute {
    pub part: String,
    /// Value or part number.
    pub value: String,
    pub volts: Option<f64>,
    pub amps: Option<f64>,
    pub watts: Option<f64>,
    /// Series resistance of a capacitor or a coil.
    pub ohms: Option<f64>,
}

/// How hard a part is driven, and what it takes.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Load {
    pub volts: f64,
    pub amps: f64,
    /// Average for a resistor and peak for others, which is what their limits are about.
    pub watts: f64,
    pub most_volts: Option<f64>,
    pub most_amps: Option<f64>,
    pub most_watts: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubstituteReport {
    pub changes: Changes,
    pub before: Load,
    /// None if the circuit can't be solved with it.
    pub after: Option<Load>,
    /// Why the simulation of the other part is not about that part itself.
    pub stand_in: Option<String>,
    /// Why there is no solution with it.
    pub failed: Option<String>,
}

const RATINGS: [&str; 9] = [
    "Tolerance",
    "Tol",
    "Power_Rating",
    "Power",
    "Wattage",
    "Voltage_Rating",
    "Max_Voltage",
    "Voltage",
    "Current_Rating",
];
/// Settings that say which model a part has, which another part number does not share.
const MODEL: [&str; 5] = [
    "Sim.Name",
    "Sim.Library",
    "Sim.Pins",
    "Sim.Params",
    "Sim.Type",
];

/// The circuit with the other part in it.
pub fn fit(doc: &SchematicDocument, new: &Substitute) -> Result<SchematicDocument, String> {
    let value = new.value.trim();
    if value.is_empty() {
        return Err("Enter the value or part number of the other part.".into());
    }
    let mut doc = doc.clone();
    let mut found = false;
    for comp in &mut doc.components {
        if comp.part != new.part && comp.reference != new.part {
            continue;
        }
        found = true;
        let is_passive = matches!(
            ComponentClass::classify(comp),
            ComponentClass::Resistor | ComponentClass::Capacitor | ComponentClass::Inductor
        );
        for key in RATINGS.iter().chain(&["Max_Current"]) {
            comp.properties.remove(*key);
        }
        if is_passive {
            comp.set_value(value);
        } else if comp.value != value {
            for key in MODEL {
                comp.properties.remove(key);
            }
            comp.value = value.to_string();
        }
        for (key, limit) in [
            ("Voltage_Rating", new.volts),
            ("Current_Rating", new.amps),
            ("Power_Rating", new.watts),
        ] {
            if let Some(v) = limit {
                comp.properties.insert(key.to_string(), format!("{v:e}"));
            }
        }
        // Parasitics of the old part go, those of the new one come.
        let own = |k: &str| {
            ["esr", "dcr", "rser", "vmax", "imax", "pmax"]
                .iter()
                .any(|o| k.eq_ignore_ascii_case(o))
        };
        let mut params: Vec<String> = comp
            .prop("Sim.Params")
            .unwrap_or_default()
            .split_whitespace()
            .filter(|t| !t.split_once('=').is_some_and(|(k, _)| own(k)))
            .map(String::from)
            .collect();
        if let (true, Some(ohms)) = (is_passive, new.ohms) {
            params.push(format!("rser={ohms:e}"));
        }
        if params.is_empty() {
            comp.properties.remove("Sim.Params");
        } else {
            comp.properties
                .insert("Sim.Params".to_string(), params.join(" "));
        }
    }
    if found {
        Ok(doc)
    } else {
        Err(format!("{} is not in this circuit.", new.part))
    }
}

struct Tried {
    solved: Solved,
    checks: BoardReport,
    limits: Vec<SpecResult>,
}

impl Tried {
    fn run(&self) -> Run<'_> {
        Run {
            plot: &self.solved.plot,
            checks: &self.checks,
            limits: &self.limits,
        }
    }
}

fn solve(bench: &Bench, limits: &[SpecAssertion]) -> Result<Tried, String> {
    let mut opts = bench.opts.clone();
    opts.inject_ammeters = true;
    let mut solved = bench.run_cases(std::slice::from_ref(&opts))?.remove(0)?;
    let checks = solved.check(bench.doc, &opts);
    let limits = limits
        .iter()
        .filter(|l| applies_to(l, &solved.plot))
        .map(|l| check_spec(l, &solved.plot, &solved.deck.ammeter_branches))
        .collect();
    name_traces(bench.doc, &mut solved.plot);
    Ok(Tried {
        solved,
        checks,
        limits,
    })
}

fn load_of(doc: &SchematicDocument, solved: &Solved, part: &str) -> Load {
    let mut load = Load::default();
    for comp in doc
        .components
        .iter()
        .filter(|c| c.part == part || c.reference == part)
    {
        let limits = harvest_ratings(comp);
        load.most_volts = load.most_volts.or(limits.v_max_v);
        load.most_amps = load.most_amps.or(limits.i_max_a);
        load.most_watts = load.most_watts.or(limits.p_max_w);
        let by_average = ComponentClass::classify(comp) == ComponentClass::Resistor;
        for r in stress_reports(doc, &solved.plot, &solved.deck.ammeter_branches)
            .iter()
            .filter(|r| r.reference == comp.reference)
        {
            load.volts = load.volts.max(r.peak_v);
            load.amps = load.amps.max(r.peak_i);
            load.watts = load
                .watts
                .max(if by_average { r.mean_p_w } else { r.peak_p_w });
        }
    }
    load
}

/// Run the circuit as it is and with the other part.
pub fn try_substitute(
    bench: &Bench,
    new: &Substitute,
    limits: &[SpecAssertion],
) -> Result<SubstituteReport, String> {
    let doc = fit(bench.doc, new)?;
    let old =
        solve(bench, limits).map_err(|e| format!("The circuit as it is can’t be solved: {e}"))?;
    let with_new = Bench {
        doc: &doc,
        ..*bench
    };
    let (tried, failed) = match solve(&with_new, limits) {
        Ok(t) => (Some(t), None),
        Err(e) => (None, Some(e)),
    };
    if bench.cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Stopped".into());
    }
    let before = Version {
        doc: bench.doc,
        run: Some(old.run()),
    };
    let after = Version {
        doc: &doc,
        run: tried.as_ref().map(Tried::run),
    };
    let mut changes = Changes::between(before, after);
    changes.broke = tried.is_none();
    let stand_in = tried.as_ref().and_then(|t| {
        t.solved
            .deck
            .model_notes
            .iter()
            .find(|n| {
                doc.components.iter().any(|c| {
                    c.reference == n.reference && (c.part == new.part || c.reference == new.part)
                })
            })
            .map(|n| n.reason.clone())
    });
    Ok(SubstituteReport {
        before: load_of(bench.doc, &old.solved, &new.part),
        after: tried.as_ref().map(|t| load_of(&doc, &t.solved, &new.part)),
        changes,
        stand_in,
        failed,
    })
}
