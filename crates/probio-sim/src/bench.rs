//! The same circuit solved many times, with a few values different each time.

use std::sync::atomic::AtomicBool;

use probio_core::dsp::{measure_waveform, WaveformMeasurements};
use probio_core::signal::PlotData;
use probio_core::ComponentId;
use probio_kicad::{ChipLoad, SchematicDocument};
use probio_mcu::McuTelemetry;
use serde::Serialize;

use crate::analyses::{harvest_toleranced_parts, SoaComponentReport, TolerancedPart, TornadoBar};
use crate::checks::{check_board, stress_reports, BoardReport, CheckInput};
use crate::deck::{
    build_spice_deck, sanitize_node_name, AnalysisConfig, DeckOptions, GeneratedDeck,
    VirtualBenchElement,
};
use crate::worker_client::WorkerError;
use crate::worker_pool::WarmWorkerPool;

/// What every run has in common.
#[derive(Debug, Clone, Copy)]
pub struct Bench<'a> {
    pub doc: &'a SchematicDocument,
    pub opts: &'a DeckOptions,
    pub analysis: &'a AnalysisConfig,
    pub pool: &'a WarmWorkerPool,
    pub cancel: &'a AtomicBool,
}

/// How much each part's tolerance moves a net.
#[derive(Debug, Clone, Serialize)]
pub struct PartsThatMatter {
    pub net: String,
    /// `average` or `peak to peak`: whichever the net is about.
    pub measure: &'static str,
    pub nominal: f64,
    /// Biggest effect first.
    pub parts: Vec<PartEffect>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PartEffect {
    #[serde(flatten)]
    pub bar: TornadoBar,
    pub tolerance_pct: f64,
}

/// One run and the netlist it came from.
#[derive(Debug, Clone)]
pub struct Solved {
    pub plot: PlotData,
    pub deck: GeneratedDeck,
    pub mcus: Vec<McuTelemetry>,
}

impl Solved {
    /// Run the board checks on it.
    #[must_use]
    pub fn check(&self, doc: &SchematicDocument, opts: &DeckOptions) -> BoardReport {
        let loads = loads_of(opts);
        let stress = stress_reports(doc, &self.plot, &self.deck.ammeter_branches);
        check_board(&self.input(doc, opts, &loads, &stress))
    }

    pub(crate) fn input<'a>(
        &'a self,
        doc: &'a SchematicDocument,
        opts: &'a DeckOptions,
        loads: &'a [ChipLoad],
        stress: &'a [SoaComponentReport],
    ) -> CheckInput<'a> {
        CheckInput {
            doc,
            edits: &opts.value_overrides,
            plot: Some(&self.plot),
            ammeter_branches: &self.deck.ammeter_branches,
            model_notes: &self.deck.model_notes,
            rails: &self.deck.rails,
            stress,
            mcu_specs: &self.deck.mcu_specs,
            mcus: &self.mcus,
            loads,
            copper: None,
        }
    }
}

/// What chips draw in these options.
pub(crate) fn loads_of(opts: &DeckOptions) -> Vec<ChipLoad> {
    opts.virtual_bench
        .iter()
        .filter_map(|e| match e {
            VirtualBenchElement::ChipLoad(load) => Some(load.clone()),
            _ => None,
        })
        .collect()
}

impl Bench<'_> {
    /// Solve once for each set of values. What goes wrong with one try is that try's answer; only
    /// being cancelled ends them all.
    pub fn try_each<T: Send>(
        &self,
        tries: &[Vec<(ComponentId, f64)>],
        measure: impl Fn(&PlotData, &GeneratedDeck) -> Result<T, String> + Sync,
        progress: impl Fn(usize) + Sync,
    ) -> Result<Vec<Result<T, String>>, String> {
        let decks = tries
            .iter()
            .map(|values| {
                let mut opts = self.opts.clone();
                for (part, value) in values {
                    for unit in self.doc.units_of(*part) {
                        opts.value_overrides.insert(unit, format!("{value:e}"));
                    }
                }
                build_spice_deck(self.doc, self.analysis, &opts).map_err(|e| e.to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.batch(&decks, |plot, deck, _| measure(plot, deck), progress)
    }

    /// Solve the circuit once with each set of options.
    pub fn run_cases(&self, cases: &[DeckOptions]) -> Result<Vec<Result<Solved, String>>, String> {
        let decks = cases
            .iter()
            .map(|opts| build_spice_deck(self.doc, self.analysis, opts).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let runs = self.batch(
            &decks,
            |plot, _, mcus| Ok((plot.clone(), mcus.to_vec())),
            |_| {},
        )?;
        Ok(runs
            .into_iter()
            .zip(decks)
            .map(|(run, deck)| run.map(|(plot, mcus)| Solved { plot, deck, mcus }))
            .collect())
    }

    fn batch<T: Send>(
        &self,
        decks: &[GeneratedDeck],
        measure: impl Fn(&PlotData, &GeneratedDeck, &[McuTelemetry]) -> Result<T, String> + Sync,
        progress: impl Fn(usize) + Sync,
    ) -> Result<Vec<Result<T, String>>, String> {
        self.pool
            .execute_batch(
                decks,
                self.cancel,
                |worker, _, gen, cancel| {
                    let ran = worker.run_deck_with_mcus_cancellable(
                        &gen.spice_deck,
                        &gen.mcu_specs,
                        "bench",
                        Some(cancel),
                    );
                    Ok(match ran {
                        Err(WorkerError::Cancelled) => return Err(WorkerError::Cancelled),
                        Err(e) => Err(e.to_string()),
                        Ok((db, _, _, mcus)) => match db.plots.first() {
                            Some(plot) => measure(plot, gen, &mcus),
                            None => Err("no result".to_string()),
                        },
                    })
                },
                |_, done, _| progress(done),
            )
            .map_err(|e| e.to_string())
    }

    /// As [`Self::try_each`], where every try has to work.
    pub fn run_each<T: Send>(
        &self,
        tries: &[Vec<(ComponentId, f64)>],
        measure: impl Fn(&PlotData) -> Result<T, String> + Sync,
        progress: impl Fn(usize) + Sync,
    ) -> Result<Vec<T>, String> {
        self.try_each(tries, |plot, _| measure(plot), progress)?
            .into_iter()
            .collect()
    }

    /// Move each part to both ends of its tolerance, the others staying where they are. Biggest
    /// effect first.
    pub fn one_at_a_time(
        &self,
        parts: &[TolerancedPart],
        measure: impl Fn(&PlotData) -> Result<f64, String> + Sync,
        progress: impl Fn(usize) + Sync,
    ) -> Result<Vec<TornadoBar>, String> {
        let tries: Vec<_> = parts
            .iter()
            .flat_map(|p| {
                [-1.0, 1.0].map(|side| vec![(p.id, p.nominal * (1.0 + side * p.tolerance_frac))])
            })
            .collect();
        let results = self.run_each(&tries, measure, progress)?;
        let mut bars: Vec<TornadoBar> = parts
            .iter()
            .zip(results.chunks_exact(2))
            .map(|(p, ends)| TornadoBar {
                reference: p.reference.clone(),
                metric_at_low: ends[0],
                metric_at_high: ends[1],
                span: (ends[1] - ends[0]).abs(),
            })
            .collect();
        bars.sort_by(|a, b| b.span.total_cmp(&a.span));
        Ok(bars)
    }

    /// Which parts a net depends on most, within what their tolerances allow.
    pub fn parts_that_matter(
        &self,
        net: &str,
        progress: impl Fn(usize) + Sync,
    ) -> Result<PartsThatMatter, String> {
        let parts = harvest_toleranced_parts(&self.doc.components);
        if parts.is_empty() {
            return Err("There are no resistors, capacitors or coils to compare".to_string());
        }
        let measured = |plot: &PlotData| {
            let trace = plot
                .find_trace(net)
                .or_else(|| plot.find_trace(&sanitize_node_name(net)))
                .ok_or_else(|| format!("{net} was not simulated"))?;
            measure_waveform(&plot.x, &trace.values.as_real()).map_err(|e| e.to_string())
        };
        let nominal = self.run_each(&[Vec::new()], measured, |_| {})?.remove(0);
        // A net that swings is about its swing. A supply is about its level, ripple or not.
        let swings = nominal.vpp > 0.3 * nominal.max.abs().max(nominal.min.abs());
        let pick = |m: &WaveformMeasurements| if swings { m.vpp } else { m.mean };
        let bars = self.one_at_a_time(&parts, |plot| measured(plot).map(|m| pick(&m)), progress)?;
        Ok(PartsThatMatter {
            net: net.to_string(),
            measure: if swings { "peak to peak" } else { "average" },
            nominal: pick(&nominal),
            parts: bars
                .into_iter()
                .map(|bar| PartEffect {
                    tolerance_pct: parts
                        .iter()
                        .find(|p| p.reference == bar.reference)
                        .map_or(0.0, |p| p.tolerance_frac * 100.0),
                    bar,
                })
                .collect(),
        })
    }
}
