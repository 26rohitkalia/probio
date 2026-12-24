//! Values that make a circuit meet its goals: a few parts, a few goals, and the choices there are.
//!
//! Every answer is a set of standard values that has been simulated as such. Changing one part and
//! changing all of them are searched separately, because the fewest changes and the closest match
//! are rarely the same answer.

use std::collections::HashSet;

use probio_core::signal::PlotData;
use probio_core::value::{parse_kicad_component_value, part_value_text, ESeries};
use probio_core::ComponentId;
use probio_kicad::{ComponentClass, SpecAssertion};
use serde::Serialize;

use crate::analyses::ValueChange;
use crate::bench::Bench;
use crate::deck::{AnalysisConfig, GeneratedDeck};
use crate::specs::{check_spec, required_analysis, SpecResult};

/// More than this and the search takes minutes and the answer says little.
pub const MOST_PARTS: usize = 4;
/// Values are looked for within this factor of the present one.
const REACH: f64 = 100.0;
const ROUNDS: usize = 8;

#[derive(Debug, Clone)]
pub struct FindValues<'a> {
    /// References of the resistors, capacitors and coils that may change.
    pub parts: &'a [String],
    pub goals: &'a [SpecAssertion],
    /// Take resistors from the 1 % series (E96) instead of the 5 % series (E24).
    pub fine_resistors: bool,
    /// For goals about the frequency response, if there are any.
    pub ac: &'a AnalysisConfig,
}

/// One set of standard values and what it does.
#[derive(Debug, Clone, Serialize)]
pub struct ValueChoice {
    /// Only the parts that differ from now.
    pub changes: Vec<ValueChange>,
    /// In the order of the goals.
    pub results: Vec<SpecResult>,
    pub meets: bool,
    /// How far the worst goal is from its middle, as a share of it.
    pub off: f64,
    /// Average power taken from the sources, if that could be measured.
    pub watts: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FoundValues {
    /// The circuit as it is.
    pub now: Option<ValueChoice>,
    /// Best first: what meets the goals, then with the fewest changes, then the closest.
    pub choices: Vec<ValueChoice>,
    pub runs: usize,
}

struct Knob {
    id: ComponentId,
    reference: String,
    now: f64,
    series: ESeries,
}

/// What one try did.
#[derive(Clone)]
struct Outcome {
    results: Vec<SpecResult>,
    misses: Vec<f64>,
    watts: Option<f64>,
}

/// The answer to each goal so far, and the power, of one try. None once anything failed.
type Partial = Option<(Vec<Option<SpecResult>>, Option<f64>)>;

impl Outcome {
    fn score(&self) -> f64 {
        self.misses.iter().map(|m| m * m).sum()
    }
}

/// A search from one starting point, in which only some of the parts may move.
struct Search {
    moves: Vec<usize>,
    /// Natural logarithm of each value.
    at: Vec<f64>,
    best: Option<Outcome>,
    damping: f64,
    done: bool,
}

/// How far a result is from its goal, signed, as a share of the goal. Zero if a one-sided goal is met.
fn miss(r: &SpecResult) -> Option<f64> {
    let m = r.measured?;
    let past = |limit: f64, by: f64| by / limit.abs().max(1e-9);
    Some(match (r.min, r.max) {
        (Some(lo), Some(hi)) if (m.max - m.min).abs() <= 1e-12 * m.max.abs() => {
            past(f64::max(lo.abs(), hi.abs()), m.max - (lo + hi) / 2.0)
        }
        (lo, hi) => {
            let under = lo.map_or(0.0, |lo| past(lo, (m.min - lo).min(0.0)));
            let over = hi.map_or(0.0, |hi| past(hi, (m.max - hi).max(0.0)));
            if over > -under {
                over
            } else {
                under
            }
        }
    })
}

/// Average power out of every source in the netlist.
fn source_watts(gen: &GeneratedDeck, plot: &PlotData) -> Option<f64> {
    if plot.is_complex || plot.x.len() < 2 {
        return None;
    }
    let mut total = 0.0;
    let mut inside = false;
    for line in gen.spice_deck.lines() {
        let words: Vec<&str> = line.split_whitespace().take(3).collect();
        let [name, plus, minus] = words[..] else {
            inside &= !line.to_ascii_lowercase().starts_with(".ends");
            continue;
        };
        let name = name.to_ascii_lowercase();
        inside |= name == ".subckt";
        let measures = ["v_am_", "v_reg_", "v_mcu_", "v_loop_"];
        if inside || !name.starts_with('v') || measures.iter().any(|m| name.starts_with(m)) {
            continue;
        }
        let volts = |node: &str| {
            (node != "0").then(|| {
                plot.find_trace(node)
                    .map(|t| t.values.as_real().into_owned())
            })
        };
        let current = plot.find_trace(&format!("{name}#branch"))?.values.as_real();
        let (plus, minus) = (volts(plus), volts(minus));
        let at = |side: &Option<Option<Vec<f64>>>, i: usize| match side {
            None => Some(0.0),
            Some(ys) => ys.as_ref()?.get(i).copied(),
        };
        let power: Vec<f64> = (0..plot.x.len().min(current.len()))
            .map(|i| Some(-current[i] * (at(&plus, i)? - at(&minus, i)?)))
            .collect::<Option<_>>()?;
        total += crate::checks::average(&plot.x, &power);
    }
    Some(total)
}

/// Solve `a · x = b`. None if there is no single answer.
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for col in 0..n {
        let top = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[top][col].abs() < 1e-30 {
            return None;
        }
        a.swap(col, top);
        b.swap(col, top);
        for row in col + 1..n {
            let by = a[row][col] / a[col][col];
            for k in col..n {
                a[row][k] -= by * a[col][k];
            }
            b[row] -= by * b[col];
        }
    }
    for col in (0..n).rev() {
        let known: f64 = (col + 1..n).map(|k| a[col][k] * b[k]).sum();
        b[col] = (b[col] - known) / a[col][col];
    }
    Some(b)
}

struct Finder<'a, 'b> {
    bench: Bench<'a>,
    ask: &'b FindValues<'b>,
    knobs: Vec<Knob>,
    /// Whether each goal is about the frequency response.
    in_ac: Vec<bool>,
    runs: usize,
}

impl Finder<'_, '_> {
    /// Simulate each set of values, given as logarithms. None where that gave no result.
    fn measure(&mut self, points: &[Vec<f64>]) -> Result<Vec<Option<Outcome>>, String> {
        let tries: Vec<Vec<(ComponentId, f64)>> = points
            .iter()
            .map(|p| {
                self.knobs
                    .iter()
                    .zip(p)
                    .map(|(k, x)| (k.id, x.exp()))
                    .collect()
            })
            .collect();
        let goals = self.ask.goals;
        let mut found: Vec<Partial> = vec![Some((vec![None; goals.len()], None)); points.len()];
        for ac in [false, true] {
            if !self.in_ac.contains(&ac) {
                continue;
            }
            let bench = Bench {
                analysis: if ac { self.ask.ac } else { self.bench.analysis },
                ..self.bench
            };
            let in_ac = &self.in_ac;
            let results = bench.try_each(
                &tries,
                |plot, gen| {
                    let results: Vec<_> = goals
                        .iter()
                        .zip(in_ac)
                        .map(|(g, is)| {
                            (*is == ac).then(|| check_spec(g, plot, &gen.ammeter_branches))
                        })
                        .collect();
                    Ok((results, source_watts(gen, plot)))
                },
                |_| {},
            )?;
            self.runs += tries.len();
            for (all, one) in found.iter_mut().zip(results) {
                *all = match (all.take(), one) {
                    (Some((mut results, watts)), Ok((more, more_watts))) => {
                        for (r, m) in results.iter_mut().zip(more) {
                            *r = m.or_else(|| r.take());
                        }
                        Some((results, watts.or(more_watts)))
                    }
                    _ => None,
                };
            }
        }
        Ok(found
            .into_iter()
            .map(|one| {
                let (results, watts) = one?;
                let results: Vec<SpecResult> = results.into_iter().collect::<Option<_>>()?;
                let misses = results.iter().map(miss).collect::<Option<_>>()?;
                Some(Outcome {
                    results,
                    misses,
                    watts,
                })
            })
            .collect())
    }

    fn bounded(&self, knob: usize, x: f64) -> f64 {
        let now = self.knobs[knob].now.ln();
        x.clamp(now - REACH.ln(), now + REACH.ln())
    }

    /// Take every search one step closer, all of them in the same two batches.
    fn step(&mut self, searches: &mut [Search]) -> Result<(), String> {
        const NUDGE: f64 = 0.02;
        const DAMPINGS: [f64; 3] = [0.1, 1.0, 10.0];
        let active: Vec<usize> = (0..searches.len()).filter(|&i| !searches[i].done).collect();
        let mut points = Vec::new();
        for &i in &active {
            for &k in &searches[i].moves {
                let mut p = searches[i].at.clone();
                p[k] += NUDGE;
                points.push(p);
            }
        }
        let mut nudged = self.measure(&points)?.into_iter();
        let mut points = Vec::new();
        let mut owner = Vec::new();
        for &i in &active {
            let s = &mut searches[i];
            let sides: Vec<Option<Outcome>> = s.moves.iter().map(|_| nudged.next()?).collect();
            let Some(here) = &s.best else { continue };
            // How each goal reacts to each part.
            let slope = |goal: usize, m: usize| {
                sides[m]
                    .as_ref()
                    .map_or(0.0, |o| (o.misses[goal] - here.misses[goal]) / NUDGE)
            };
            let n = s.moves.len();
            for by in DAMPINGS {
                let damping = s.damping * by;
                let goals = 0..here.misses.len();
                let mut a = vec![vec![0.0; n]; n];
                let mut b = vec![0.0; n];
                for r in 0..n {
                    for (c, cell) in a[r].iter_mut().enumerate() {
                        *cell = goals.clone().map(|g| slope(g, r) * slope(g, c)).sum();
                    }
                    a[r][r] += damping * (a[r][r] + 1e-6);
                    b[r] = -goals
                        .clone()
                        .map(|g| slope(g, r) * here.misses[g])
                        .sum::<f64>();
                }
                let Some(delta) = solve(a, b) else { continue };
                let mut p = s.at.clone();
                for (m, d) in s.moves.iter().zip(delta) {
                    p[*m] += d.clamp(-1.5, 1.5);
                }
                points.push(p);
                owner.push((i, damping));
            }
        }
        for p in &mut points {
            for (k, x) in p.iter_mut().enumerate() {
                *x = self.bounded(k, *x);
            }
        }
        let outcomes = self.measure(&points)?;
        for &i in &active {
            let before = searches[i]
                .best
                .as_ref()
                .map_or(f64::INFINITY, Outcome::score);
            let best = outcomes
                .iter()
                .enumerate()
                .filter(|(k, _)| owner[*k].0 == i)
                .filter_map(|(k, o)| Some((k, o.as_ref()?)))
                .min_by(|a, b| a.1.score().total_cmp(&b.1.score()));
            let s = &mut searches[i];
            match best {
                Some((k, o)) if o.score() < before => {
                    s.at.clone_from(&points[k]);
                    s.damping = (owner[k].1 * 0.3).max(1e-6);
                    // Closer than standard values can get, or as close as this will get.
                    s.done = o.score() < 1e-8 || o.score() > before * 0.999;
                    s.best = Some(o.clone());
                }
                _ => {
                    s.damping *= 30.0;
                    s.done = s.damping > 1e4;
                }
            }
        }
        Ok(())
    }

    /// Standard values on either side of a value, as logarithms, nearest first.
    fn standard_near(&self, knob: usize, x: f64, count: usize) -> Vec<f64> {
        let k = &self.knobs[knob];
        let nearest = k.series.snap(x.exp());
        let mut near: Vec<f64> = (-2..=2).map(|by| k.series.step(nearest, by).ln()).collect();
        near.sort_by(|a, b| (a - x).abs().total_cmp(&(b - x).abs()));
        near.truncate(count);
        near
    }

    fn choice(&self, at: &[f64], o: Outcome) -> ValueChoice {
        let changes = self
            .knobs
            .iter()
            .zip(at)
            .filter(|(k, x)| (*x - k.now.ln()).abs() > 1e-4)
            .map(|(k, x)| ValueChange {
                part: k.reference.clone(),
                value: part_value_text(x.exp()),
            })
            .collect();
        ValueChoice {
            changes,
            meets: o.results.iter().all(|r| r.pass),
            off: o.misses.iter().fold(0.0, |most: f64, m| most.max(m.abs())),
            results: o.results,
            watts: o.watts,
        }
    }
}

impl Bench<'_> {
    /// Look for standard values that meet every goal. `progress` gets the share done, 0 to 1.
    pub fn find_values(
        &self,
        ask: &FindValues,
        progress: impl Fn(f64),
    ) -> Result<FoundValues, String> {
        if ask.parts.is_empty() || ask.parts.len() > MOST_PARTS {
            return Err(format!("Pick one to {MOST_PARTS} parts that may change"));
        }
        if ask.goals.is_empty() {
            return Err("Say what the circuit should do".to_string());
        }
        let knobs = ask
            .parts
            .iter()
            .map(|reference| {
                let comp = self
                    .doc
                    .components
                    .iter()
                    .find(|c| c.reference == *reference)
                    .ok_or_else(|| format!("{reference} is not on the schematic"))?;
                let resistor = ComponentClass::classify(comp) == ComponentClass::Resistor;
                let text = self
                    .opts
                    .value_overrides
                    .get(&comp.id)
                    .unwrap_or(&comp.value);
                let now = parse_kicad_component_value(text, resistor)
                    .ok()
                    .map(|v| v.value)
                    .filter(|v| *v > 0.0)
                    .ok_or_else(|| format!("The value of {reference} is not a number"))?;
                Ok(Knob {
                    id: comp.id,
                    reference: reference.clone(),
                    now,
                    series: if resistor && ask.fine_resistors {
                        ESeries::E96
                    } else {
                        ESeries::E24
                    },
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let in_ac = ask
            .goals
            .iter()
            .map(|g| required_analysis(g).map(|a| a == Some("ac")))
            .collect::<Result<Vec<_>, _>>()?;
        let mut opts = self.opts.clone();
        opts.inject_ammeters = true;
        let n = knobs.len();
        let start: Vec<f64> = knobs.iter().map(|k| k.now.ln()).collect();
        let mut finder = Finder {
            bench: Bench {
                opts: &opts,
                ..*self
            },
            ask,
            knobs,
            in_ac,
            runs: 0,
        };

        // Each part alone over its whole range first: what it does may turn round on the way.
        let scan = [-4.0, -2.7, -1.6, -0.8, 0.0, 0.8, 1.6, 2.7, 4.0];
        let mut points = Vec::new();
        for k in 0..n {
            for by in scan {
                let mut p = start.clone();
                p[k] += by;
                points.push(p);
            }
        }
        let scanned = finder.measure(&points)?;
        let now = scanned[scan.len() / 2].clone();
        progress(0.2);
        let mut searches: Vec<Search> = Vec::new();
        for k in 0..n {
            let range = k * scan.len()..(k + 1) * scan.len();
            let best = range
                .filter_map(|i| Some((i, scanned[i].as_ref()?)))
                .min_by(|a, b| a.1.score().total_cmp(&b.1.score()));
            let Some((i, o)) = best else { continue };
            searches.push(Search {
                moves: vec![k],
                at: points[i].clone(),
                best: Some(o.clone()),
                damping: 0.01,
                done: false,
            });
        }
        if searches.is_empty() {
            let why = "None of the values tried gave a result for every goal";
            return Err(why.to_string());
        }
        if n > 1 {
            // All together, from low, present and high values: often many sets do, and they differ
            // in the power they take.
            let from: Vec<Vec<f64>> = [-1.6, 0.0, 1.6]
                .iter()
                .map(|by| start.iter().map(|x| x + by).collect())
                .collect();
            for (at, best) in from.iter().zip(finder.measure(&from)?) {
                searches.push(Search {
                    moves: (0..n).collect(),
                    at: at.clone(),
                    done: best.is_none(),
                    best,
                    damping: 0.01,
                });
            }
        }
        for round in 0..ROUNDS {
            if searches.iter().all(|s| s.done) {
                break;
            }
            finder.step(&mut searches)?;
            #[allow(clippy::cast_precision_loss)]
            progress(0.2 + 0.6 * (round + 1) as f64 / ROUNDS as f64);
        }

        // Standard values around each answer, in every combination.
        let mut points: Vec<Vec<f64>> = Vec::new();
        let mut owner = Vec::new();
        for (i, s) in searches.iter().enumerate() {
            let count = if s.moves.len() <= 2 { 4 } else { 2 };
            let mut sets = vec![s.at.clone()];
            for &k in &s.moves {
                let near = finder.standard_near(k, s.at[k], count);
                sets = sets
                    .iter()
                    .flat_map(|p| {
                        near.iter().map(move |x| {
                            let mut p = p.clone();
                            p[k] = *x;
                            p
                        })
                    })
                    .collect();
            }
            owner.extend(sets.iter().map(|_| i));
            points.extend(sets);
        }
        let outcomes = finder.measure(&points)?;
        progress(1.0);
        let mut choices: Vec<ValueChoice> = Vec::new();
        for i in 0..searches.len() {
            let best = (0..points.len())
                .filter(|&p| owner[p] == i)
                .filter_map(|p| Some((p, outcomes[p].as_ref()?)))
                .min_by(|a, b| {
                    let fails = |o: &Outcome| o.results.iter().any(|r| !r.pass);
                    (fails(a.1).cmp(&fails(b.1))).then(a.1.score().total_cmp(&b.1.score()))
                });
            if let Some((p, o)) = best {
                choices.push(finder.choice(&points[p], o.clone()));
            }
        }
        let mut seen = HashSet::new();
        choices.retain(|c| !c.changes.is_empty() && seen.insert(format!("{:?}", c.changes)));
        choices.sort_by(|a, b| {
            let changes = if a.meets {
                a.changes.len().cmp(&b.changes.len())
            } else {
                std::cmp::Ordering::Equal
            };
            b.meets
                .cmp(&a.meets)
                .then(changes)
                .then(a.off.total_cmp(&b.off))
        });
        // Those that miss are only worth showing if nothing meets the goals.
        if choices.first().is_some_and(|c| c.meets) {
            choices.retain(|c| c.meets);
        } else {
            choices.truncate(2);
        }
        Ok(FoundValues {
            now: now.map(|o| finder.choice(&start, o)),
            choices,
            runs: finder.runs,
        })
    }
}
