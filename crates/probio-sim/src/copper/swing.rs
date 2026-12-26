//! Drivers and receivers at the ends of solved lines. The lines are linear and enter with their answer to an
//! edge of current at each port. The ends are not, and are solved step by step in time against it.

use super::channel::PORT_OHM;
use crate::ibis::Buffer;

/// What is at a port.
pub(super) enum End<'a> {
    /// Its edges in seconds, and where it stands before the first.
    Driver(&'a Buffer, Vec<f64>, bool),
    Receiver(&'a Buffer),
    /// To a fixed voltage.
    Resistor(f64, f64),
}

impl End<'_> {
    /// Current out of the lines and its slope.
    fn current(&self, volts: f64, seconds: f64) -> [f64; 2] {
        match self {
            Self::Driver(b, edges, high) => b.current(volts, edges, *high, seconds),
            Self::Receiver(b) => b.at_rest(volts, None),
            Self::Resistor(ohm, to) => [(volts - to) / ohm, 1.0 / ohm],
        }
    }
}

/// The lines as their ports see them: `answers[from][at]` for an edge of 1 A that lasts one step, at
/// the end of each step. The last value is where it stays.
pub(super) struct Lines {
    pub step_ns: f64,
    pub answers: Vec<Vec<Vec<f64>>>,
}

impl Lines {
    /// From answers with finer steps: `rows` are `[from][at]` in one row.
    pub fn new(step_ns: f64, dt: f64, rows: &[Vec<f64>], ports: usize) -> Option<Self> {
        let kept = rows.first()?.len().checked_sub(1)?;
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let count = (kept as f64 * dt / step_ns) as usize;
        let at = |v: &[f64], i: usize| {
            #[allow(clippy::cast_precision_loss)]
            let x = i as f64 * step_ns / dt;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let k = (x as usize).min(kept - 1);
            #[allow(clippy::cast_precision_loss)]
            let part = x - k as f64;
            (v[k + 1] - v[k]).mul_add(part, v[k])
        };
        let answers = rows
            .chunks(ports)
            .map(|of| {
                of.iter()
                    .map(|v| (1..=count).map(|i| at(v, i)).collect())
                    .collect()
            })
            .collect();
        (count > 1).then_some(Self { step_ns, answers })
    }

    /// Voltages at all ports over `steps` steps: `[port][step]`, from where they rest before the first.
    pub fn solve(&self, ends: &[End], steps: usize) -> Option<Vec<Vec<f64>>> {
        let n = ends.len();
        let kept = self.answers.first()?.first()?.len();
        let settled = |from: usize, at: usize| self.answers[from][at][kept - 1];
        let at_once = |from: usize, at: usize| self.answers[from][at][0];
        // Into the lines, with the resistor beside the port taken out again.
        let into = |k: usize, v: f64, seconds: f64| {
            let [i, slope] = ends[k].current(v, seconds);
            [v / PORT_OHM - i, 1.0 / PORT_OHM - slope]
        };
        // v = known + Z·(i(v) − from), by Newton.
        let balance = |v: &mut Vec<f64>,
                       seconds: f64,
                       known: &[f64],
                       z: &dyn Fn(usize, usize) -> f64,
                       from: &[f64]| {
            for _ in 0..80 {
                let now: Vec<[f64; 2]> = (0..n).map(|k| into(k, v[k], seconds)).collect();
                let mut rows: Vec<Vec<f64>> = (0..n)
                    .map(|at| {
                        let sum: f64 = (0..n).map(|k| z(k, at) * (now[k][0] - from[k])).sum();
                        let mut row: Vec<f64> = (0..n)
                            .map(|k| f64::from(u8::from(k == at)) - z(k, at) * now[k][1])
                            .collect();
                        row.push(known[at] + sum - v[at]);
                        row
                    })
                    .collect();
                let by = eliminate(&mut rows)?;
                let largest = by.iter().fold(0.0, |m: f64, b| m.max(b.abs()));
                // Tables bend, so no step is large.
                let scale = if largest > 0.5 { 0.5 / largest } else { 1.0 };
                for (v, b) in v.iter_mut().zip(&by) {
                    *v += b * scale;
                }
                if largest < 1e-7 {
                    return Some(());
                }
            }
            // A bend that it goes round in circles at is no more than a millivolt wide.
            Some(())
        };
        let mut v = vec![0.0; n];
        let zero = vec![0.0; n];
        balance(&mut v, 0.0, &zero, &settled, &zero)?;
        let start = v.clone();
        let mut last: Vec<f64> = (0..n).map(|k| into(k, v[k], 0.0)[0]).collect();
        // Changes of current that are still on their way, and the sum of those that have arrived.
        let mut changes: Vec<Vec<f64>> = vec![Vec::with_capacity(steps); n];
        let mut arrived = start;
        let mut out: Vec<Vec<f64>> = v.iter().map(|v| vec![*v]).collect();
        for step in 1..=steps {
            #[allow(clippy::cast_precision_loss)]
            let seconds = step as f64 * self.step_ns * 1e-9;
            // The change of step k has gone on for step − k + 1 steps.
            if let Some(old) = step.checked_sub(kept + 1) {
                for (at, a) in arrived.iter_mut().enumerate() {
                    *a += (0..n)
                        .map(|k| changes[k][old] * settled(k, at))
                        .sum::<f64>();
                }
            }
            let first = (step - 1).saturating_sub(kept - 1);
            let known: Vec<f64> = (0..n)
                .map(|at| {
                    let on_way: f64 = (0..n)
                        .map(|k| {
                            let answer = &self.answers[k][at][1..];
                            let recent = changes[k][first..].iter().rev();
                            recent.zip(answer).map(|(c, z)| c * z).sum::<f64>()
                        })
                        .sum();
                    arrived[at] + on_way
                })
                .collect();
            balance(&mut v, seconds, &known, &at_once, &last)?;
            for k in 0..n {
                let now = into(k, v[k], seconds)[0];
                changes[k].push(now - last[k]);
                last[k] = now;
                out[k].push(v[k]);
            }
            if v.iter().any(|v| !v.is_finite()) {
                return None;
            }
        }
        Some(out)
    }
}

/// Rows with their right side last.
fn eliminate(rows: &mut [Vec<f64>]) -> Option<Vec<f64>> {
    let n = rows.len();
    for k in 0..n {
        let best = (k..n).max_by(|&a, &b| rows[a][k].abs().total_cmp(&rows[b][k].abs()))?;
        rows.swap(k, best);
        if rows[k][k].abs() < 1e-14 {
            return None;
        }
        let (above, below) = rows.split_at_mut(k + 1);
        let pivot = &above[k];
        for row in below {
            let by = row[k] / pivot[k];
            for (x, p) in row.iter_mut().zip(pivot).skip(k) {
                *x -= by * p;
            }
        }
    }
    let mut x = vec![0.0; n];
    for k in (0..n).rev() {
        let known: f64 = (k + 1..n).map(|j| rows[k][j] * x[j]).sum();
        x[k] = (rows[k][n] - known) / rows[k][k];
    }
    Some(x)
}
