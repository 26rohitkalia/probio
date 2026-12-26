//! Yield of a real circuit: which parts vary and by how much, what is measured, and the
//! simulations that `yield_odds` asks for.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use probio_core::dsp::measure_waveform;
use probio_core::signal::PlotData;
use probio_core::ComponentId;
use serde::{Deserialize, Serialize};

use crate::analyses::{harvest_toleranced_parts, TolerancedPart};
use crate::bench::Bench;
use crate::deck::{node_names, AnalysisConfig};
use crate::yield_odds::{study, Limits, Study};

/// Points of each curve that is drawn, and how many curves.
const DRAWN: [usize; 2] = [240, 24];

/// The number a run is judged by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Measure {
    #[default]
    Rms,
    Avg,
    Vpp,
    Max,
    Min,
}

impl Measure {
    /// # Errors
    /// If there are too few points to measure.
    pub fn of(self, x: &[f64], y: &[f64]) -> Result<f64, String> {
        let m = measure_waveform(x, y).map_err(|e| e.to_string())?;
        Ok(match self {
            Self::Rms => m.rms,
            Self::Avg => m.mean,
            Self::Vpp => m.vpp,
            Self::Max => m.max,
            Self::Min => m.min,
        })
    }
}

/// What is asked about a circuit.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YieldQuestion {
    pub net: String,
    #[serde(default)]
    pub measure: Measure,
    /// How far from the nominal result still passes, in percent. For a limit that is not given.
    pub allow_pct: Option<f64>,
    pub low: Option<f64>,
    pub high: Option<f64>,
    pub runs: Option<usize>,
    pub seed: Option<u64>,
    /// Other tolerances to try, in percent, by reference.
    #[serde(default)]
    pub tolerances: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct YieldReport {
    #[serde(flatten)]
    pub study: Study,
    pub net: String,
    pub measure: Measure,
    /// The net in some of the runs, at the same times in each.
    pub waves_x: Vec<f64>,
    pub waves: Vec<Vec<f64>>,
    /// Parts whose tolerance the schematic does not say.
    pub assumed: Vec<String>,
    pub notes: Vec<String>,
}

/// One run that is done.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct YieldStep {
    pub completed: usize,
    pub total: usize,
    /// Its result if it is a board as production makes them. None if it is one near the limits.
    pub sample: Option<f64>,
}

/// The curve at evenly spaced times: runs choose their own.
fn evenly(x: &[f64], y: &[f64], stop: f64) -> Vec<f64> {
    let mut at = 0;
    (0..DRAWN[0])
        .map(|i| {
            let t = grid(i, stop);
            while at + 2 < x.len() && x[at + 1] < t {
                at += 1;
            }
            let (Some(x1), Some(y1)) = (x.get(at + 1), y.get(at + 1)) else {
                return y.first().copied().unwrap_or(0.0);
            };
            let along = ((t - x[at]) / (x1 - x[at]).max(1e-30)).clamp(0.0, 1.0);
            y[at] + along * (y1 - y[at])
        })
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn grid(i: usize, stop: f64) -> f64 {
    stop * i as f64 / (DRAWN[0] - 1) as f64
}

fn limits_of(q: &YieldQuestion, nominal: f64) -> Result<Limits, String> {
    if nominal.abs() < 1e-9 && q.low.is_none() && q.high.is_none() {
        return Err(format!(
            "{} measures 0 V with every part at its value, so a percentage limit is not possible. Enter the lowest or highest voltage that passes",
            q.net
        ));
    }
    let band = nominal.abs() * q.allow_pct.unwrap_or(10.0) / 100.0;
    // With one limit given, the other side is free unless a share is asked for too.
    let is_free = q.allow_pct.is_none() && (q.low.is_some() || q.high.is_some());
    let side = |given: Option<f64>, sign: f64| {
        given.unwrap_or(if is_free {
            sign * f64::MAX
        } else {
            nominal + sign * band
        })
    };
    Ok(Limits {
        low: side(q.low, -1.0),
        high: side(q.high, 1.0),
    })
}

impl Bench<'_> {
    /// How often a net misses its limits, which parts are to blame and what would help.
    ///
    /// # Errors
    /// If the question makes no sense for this circuit, or it can't be solved.
    pub fn yield_of(
        &self,
        q: &YieldQuestion,
        progress: impl Fn(YieldStep) + Sync,
    ) -> Result<YieldReport, String> {
        if q.allow_pct.is_some_and(|p| !(p > 0.0 && p.is_finite())) {
            return Err("The allowed change has to be more than 0 %".into());
        }
        if [q.low, q.high].iter().flatten().any(|v| !v.is_finite())
            || matches!((q.low, q.high), (Some(a), Some(b)) if a >= b)
        {
            return Err("The lowest value allowed has to be below the highest".into());
        }
        let node = node_names(self.doc)
            .remove(&q.net)
            .ok_or_else(|| format!("There is no net called {}", q.net))?;
        let (parts, assumed) = self.varied(&q.tolerances)?;
        let runs = q.runs.unwrap_or(60);
        let base = AtomicUsize::new(0);
        let mut batch = 0;
        let mut waves: Vec<Vec<f64>> = Vec::new();
        let mut waves_x: Vec<f64> = Vec::new();
        let mut last_error = String::new();
        let stop = match self.analysis {
            AnalysisConfig::Transient { stop_s, .. } => *stop_s,
            _ => return Err("Yield is evaluated over time".into()),
        };
        let mut run = |points: &[Vec<f64>]| -> Result<Vec<Option<f64>>, String> {
            let tries: Vec<Vec<(ComponentId, f64)>> = points
                .iter()
                .map(|p| {
                    p.iter()
                        .zip(&parts)
                        .map(|(factor, part)| (part.id, part.nominal * factor))
                        .collect()
                })
                .collect();
            let is_production = batch == 1;
            let measured = |plot: &PlotData| -> Result<(f64, Vec<f64>), String> {
                let trace = plot
                    .find_trace(&node)
                    .ok_or_else(|| format!("{} was not simulated", q.net))?;
                let y = trace.values.as_real();
                let value = q.measure.of(&plot.x, &y)?;
                let wave = if is_production {
                    evenly(&plot.x, &y, stop)
                } else {
                    Vec::new()
                };
                Ok((value, wave))
            };
            let before = base.load(Ordering::Relaxed);
            let step = |sample: Option<f64>| {
                let completed = base.fetch_add(1, Ordering::Relaxed) + 1;
                progress(YieldStep {
                    completed,
                    total: runs.max(completed),
                    sample: sample.filter(|_| is_production),
                });
            };
            let found = self.try_each(
                &tries,
                |plot, _| {
                    let found = measured(plot);
                    step(found.as_ref().ok().map(|f| f.0));
                    found
                },
                |_| {},
            )?;
            // Runs that failed to solve never got to be measured.
            base.store(before + points.len(), Ordering::Relaxed);
            batch += 1;
            Ok(found
                .into_iter()
                .map(|r| match r {
                    Ok((value, wave)) => {
                        if !wave.is_empty() && waves.len() < DRAWN[1] {
                            waves.push(wave);
                        }
                        Some(value)
                    }
                    Err(e) => {
                        last_error = e;
                        None
                    }
                })
                .collect())
        };
        let found = study(
            &parts,
            |nominal| limits_of(q, nominal),
            runs,
            q.seed.unwrap_or(42),
            &mut run,
        );
        let study = match found {
            Ok(s) => s,
            Err(e) if last_error.is_empty() => return Err(e),
            Err(e) => return Err(format!("{e}: {last_error}")),
        };
        if !waves.is_empty() {
            waves_x = (0..DRAWN[0]).map(|i| grid(i, stop)).collect();
        }
        let mut notes = vec![
            "Resistors, capacitors and inductors vary, independently of each other. Chips, diodes, transistors and supplies are not varied.".to_string(),
        ];
        if !assumed.is_empty() {
            notes.push("Where the schematic gives no tolerance, 1 % is assumed for resistors, 10 % for capacitors and 5 % for inductors.".into());
        }
        if study.unsolved > 0 {
            notes.push(format!(
                "{} runs could not be solved and count as failures.",
                study.unsolved
            ));
        }
        Ok(YieldReport {
            study,
            net: q.net.clone(),
            measure: q.measure,
            waves_x,
            waves,
            assumed,
            notes,
        })
    }

    /// The parts that vary, each once, and those whose tolerance is assumed.
    fn varied(
        &self,
        other: &BTreeMap<String, f64>,
    ) -> Result<(Vec<TolerancedPart>, Vec<String>), String> {
        let mut parts = harvest_toleranced_parts(&self.doc.components);
        if let Some(name) = other
            .keys()
            .find(|k| !parts.iter().any(|p| p.reference == **k))
        {
            return Err(format!("{name} is not a part with a tolerance here"));
        }
        let mut assumed = Vec::new();
        for p in &mut parts {
            if let Some(pct) = other.get(&p.reference) {
                if !(0.0..=90.0).contains(pct) {
                    return Err(format!(
                        "The tolerance of {} has to be from 0 to 90 %",
                        p.reference
                    ));
                }
                p.tolerance_frac = pct / 100.0;
            } else if p.is_assumed {
                assumed.push(p.reference.clone());
            }
        }
        Ok((parts, assumed))
    }
}
