//! What happens in the first moments: when each supply comes up, in which order, and what that takes.

use serde::Serialize;

use crate::bench::Bench;
use crate::checks::SupplyFrom;
use crate::deck::{sanitize_node_name, SupplyCase};

#[derive(Debug, Clone, Serialize)]
pub struct RisingSupply {
    pub net: String,
    pub from: SupplyFrom,
    pub part: Option<String>,
    /// Where it ends up.
    pub volts: f64,
    /// When it is at 90 % of that for good. None if it is still on its way at the end.
    pub ready_s: Option<f64>,
    /// How far it goes past where it ends up, as a share of it.
    pub over: f64,
    /// The most its source gives on the way, for supplies that come from outside.
    pub peak_amps: Option<f64>,
    pub ys: Vec<f64>,
}

/// A chip with more than one supply, and the order in which it gets them.
#[derive(Debug, Clone, Serialize)]
pub struct ChipOrder {
    pub part: String,
    pub nets: Vec<String>,
    /// Time between the first and the last.
    pub apart_s: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PowerUp {
    /// First to be ready comes first.
    pub supplies: Vec<RisingSupply>,
    pub chips: Vec<ChipOrder>,
    pub x: Vec<f64>,
}

impl Bench<'_> {
    /// Let every supply from outside rise together, in `rise_s`. The bench's analysis says how long
    /// to watch.
    pub fn power_up(&self, rise_s: f64, points: usize) -> Result<PowerUp, String> {
        if !(rise_s > 0.0 && rise_s.is_finite()) {
            return Err("The rise time must be above zero".to_string());
        }
        let mut opts = self.opts.clone();
        opts.inject_ammeters = true;
        let mut rising = opts.clone();
        rising.supply_case = SupplyCase::Rising { rise_s };
        let mut runs = self.run_cases(&[opts.clone(), rising])?;
        let run = runs.remove(1)?;
        // What the supplies are is read from normal use, where they stand still.
        let report = runs.remove(0)?.check(self.doc, &opts);
        let time = &run.plot.x;
        let n = time.len();
        if n < 2 {
            return Err("The run gave no waveforms".to_string());
        }
        let every = (n / points.max(2)).max(1);
        let mut supplies: Vec<RisingSupply> = Vec::new();
        // Chips can also take their supply from a net that only a resistor or a filter makes.
        let listed = report
            .power
            .iter()
            .filter(|s| s.named && s.from != SupplyFrom::Unknown)
            .map(|s| {
                let held = s.parent.is_none();
                (&s.net, s.from, s.part.clone(), held)
            });
        let others = report
            .supplies
            .iter()
            .filter(|c| {
                report
                    .power
                    .iter()
                    .all(|s| s.net != c.net || s.from == SupplyFrom::Unknown)
            })
            .map(|c| (&c.net, SupplyFrom::Unknown, None, false));
        let mut nets: Vec<(&String, SupplyFrom, Option<String>, bool)> = Vec::new();
        for one in listed.chain(others) {
            if nets.iter().all(|n| n.0 != one.0) {
                nets.push(one);
            }
        }
        for (net, from, part, held) in nets {
            let node = run.deck.net_map.get(net).cloned();
            let node = node.unwrap_or_else(|| sanitize_node_name(net));
            let Some(trace) = run.plot.find_trace(&node) else {
                continue;
            };
            let ys = trace.values.as_real();
            // The last tenth, averaged, so that ripple doesn't count as the end value.
            let tail = &ys[n - (n / 10).max(1)..];
            #[allow(clippy::cast_precision_loss)]
            let volts = tail.iter().sum::<f64>() / tail.len() as f64;
            if volts.abs() < 0.05 {
                continue;
            }
            let share = |y: f64| y / volts;
            let last_low = ys.iter().rposition(|y| share(*y) < 0.9);
            let still_rising = share(ys[n - n / 10 - 1]) < 0.98;
            let ready_s = match last_low {
                _ if still_rising => None,
                None => Some(0.0),
                Some(i) => time.get(i + 1).copied(),
            };
            let peak_amps = held
                .then(|| {
                    let names = [
                        part.as_ref()
                            .and_then(|p| run.deck.ammeter_branches.get(p))
                            .cloned(),
                        Some(format!("v_pwr_{node}#branch")),
                    ];
                    let i = names
                        .iter()
                        .flatten()
                        .find_map(|n| run.plot.find_trace(n))?;
                    Some(
                        i.values
                            .as_real()
                            .iter()
                            .fold(0.0, |m: f64, a| m.max(a.abs())),
                    )
                })
                .flatten();
            supplies.push(RisingSupply {
                net: net.clone(),
                from,
                part,
                volts,
                ready_s,
                over: ys.iter().fold(0.0, |m: f64, y| m.max(share(*y) - 1.0)),
                peak_amps,
                ys: ys.iter().step_by(every).copied().collect(),
            });
        }
        let late = |s: &RisingSupply| s.ready_s.unwrap_or(f64::INFINITY);
        supplies.sort_by(|a, b| late(a).total_cmp(&late(b)));
        let mut chips: Vec<ChipOrder> = Vec::new();
        for chip in &report.supplies {
            if chips.iter().any(|c| c.part == chip.part) {
                continue;
            }
            let own: Vec<&RisingSupply> = supplies
                .iter()
                .filter(|s| {
                    report
                        .supplies
                        .iter()
                        .any(|c| c.part == chip.part && c.net == s.net)
                })
                .collect();
            if let (Some(first), Some(last)) = (own.first(), own.last()) {
                if own.len() > 1 {
                    chips.push(ChipOrder {
                        part: chip.part.clone(),
                        nets: own.iter().map(|s| s.net.clone()).collect(),
                        apart_s: late(last) - late(first),
                    });
                }
            }
        }
        Ok(PowerUp {
            supplies,
            chips,
            x: time.iter().step_by(every).copied().collect(),
        })
    }
}
