//! How long a battery lasts, from what the board takes in each of the modes it goes through.

use probio_kicad::part_data::own_amps_of;
use probio_kicad::{ChipLoad, ComponentClass, PowerMode};
use serde::Serialize;

use crate::bench::{loads_of, Bench};
use crate::checks::Supply;
use crate::deck::VirtualBenchElement;

#[derive(Debug, Clone, Serialize)]
pub struct ModeUse {
    pub name: String,
    pub seconds: f64,
    /// Average current from the battery.
    pub amps: f64,
    /// Part of the charge that goes here, 0 to 1.
    pub share: f64,
    /// Chips on any supply that nobody gave a current for.
    pub unknown: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatteryLife {
    /// The supply taken to be the battery, and the others it could be.
    pub net: String,
    pub inputs: Vec<String>,
    pub volts: f64,
    pub modes: Vec<ModeUse>,
    /// Average over a whole round of the modes, with what is always drawn.
    pub amps: f64,
    /// What each regulator is taken to use for itself. None: not known, and not counted.
    pub regulators: Vec<(String, Option<f64>)>,
    /// How long the battery lasts if all of its charge can be used.
    pub hours: f64,
}

impl Bench<'_> {
    fn regulators(&self) -> Vec<(String, Option<f64>)> {
        let doc = self.doc;
        doc.components
            .iter()
            .filter(|c| !c.dnp && ComponentClass::classify(c) == ComponentClass::Regulator)
            .map(|c| (c.part.clone(), own_amps_of(c)))
            .collect()
    }

    /// `net` is the supply that is the battery; without one, the input that gives most.
    pub fn battery_life(
        &self,
        modes: &[PowerMode],
        amp_hours: f64,
        always_amps: f64,
        net: Option<&str>,
    ) -> Result<BatteryLife, String> {
        let round: f64 = modes.iter().map(|m| m.seconds).sum();
        if modes.iter().any(|m| m.seconds < 0.0) || round <= 0.0 {
            return Err("Say how long each mode lasts".to_string());
        }
        if amp_hours <= 0.0 {
            return Err("The capacity of the battery must be above zero".to_string());
        }
        let usual = loads_of(self.opts);
        let cases: Vec<_> = modes
            .iter()
            .map(|mode| {
                // A chip the mode says nothing about draws what it always does.
                let is_set = |l: &ChipLoad| {
                    mode.loads
                        .iter()
                        .any(|m| m.part == l.part && m.net == l.net)
                };
                let mut opts = self.opts.clone();
                opts.inject_ammeters = true;
                opts.virtual_bench
                    .retain(|e| !matches!(e, VirtualBenchElement::ChipLoad(_)));
                opts.virtual_bench.extend(
                    usual
                        .iter()
                        .filter(|l| !is_set(l))
                        .chain(&mode.loads)
                        .cloned()
                        .map(VirtualBenchElement::ChipLoad),
                );
                opts
            })
            .collect();
        let mut trees: Vec<Vec<Supply>> = Vec::new();
        for ((run, opts), mode) in self.run_cases(&cases)?.into_iter().zip(&cases).zip(modes) {
            let run = run.map_err(|e| format!("{}: {e}", mode.name))?;
            trees.push(run.check(self.doc, opts).power);
        }
        let inputs = |tree: &[Supply]| -> Vec<Supply> {
            tree.iter().filter(|s| s.is_input()).cloned().collect()
        };
        let mut seen = inputs(&trees[0]);
        seen.sort_by(|a, b| b.amps.total_cmp(&a.amps));
        let battery = net
            .and_then(|n| seen.iter().find(|s| s.net == n))
            .or(seen.first())
            .ok_or("Nothing on this board is a supply")?
            .clone();
        let taken: Vec<f64> = trees
            .iter()
            .map(|t| {
                t.iter()
                    .find(|s| s.net == battery.net)
                    .map_or(0.0, |s| s.amps)
                    + always_amps
            })
            .collect();
        let charge: f64 = taken.iter().zip(modes).map(|(a, m)| a * m.seconds).sum();
        let amps = charge / round;
        Ok(BatteryLife {
            volts: battery.volts,
            inputs: seen.into_iter().map(|s| s.net).collect(),
            net: battery.net,
            modes: modes
                .iter()
                .zip(&taken)
                .zip(&trees)
                .map(|((m, amps), tree)| {
                    let mut unknown: Vec<String> = tree
                        .iter()
                        .flat_map(|s| s.unknown.iter().cloned())
                        .collect();
                    unknown.sort();
                    unknown.dedup();
                    ModeUse {
                        name: m.name.clone(),
                        seconds: m.seconds,
                        amps: *amps,
                        share: if charge > 0.0 {
                            amps * m.seconds / charge
                        } else {
                            0.0
                        },
                        unknown,
                    }
                })
                .collect(),
            amps,
            regulators: self.regulators(),
            hours: if amps > 0.0 {
                amp_hours / amps
            } else {
                f64::INFINITY
            },
        })
    }
}
