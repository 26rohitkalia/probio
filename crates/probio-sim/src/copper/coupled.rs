//! Two tracks as lines that couple where they run side by side, solved in time.
//!
//! Voltages sit in the middle of short cells and currents between them, each moved on by half a
//! step in turn. Nothing is assumed about how the lines are ended or where they come close.

use probio_field::lines::LIGHT_MM_NS;

/// A cell of a line: capacitance to everything else and inductance, for each mm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cell {
    /// pF/mm
    pub c: f64,
    /// nH/mm
    pub l: f64,
}

/// Where a cell of the quiet line runs beside one of the other: its index there, and what they share.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mate {
    pub index: usize,
    /// pF/mm, above zero.
    pub c: f64,
    /// nH/mm
    pub l: f64,
}

/// What a line starts and ends with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ends {
    /// Of what holds or drives its start.
    pub source_ohm: f64,
    /// At its end, in pF, and next to it. An input has no end to its resistance.
    pub load_pf: f64,
    pub load_ohm: f64,
}

#[derive(Debug, Clone)]
pub struct CoupledLines {
    /// Length of a cell in mm.
    pub pitch: f64,
    pub loud: Vec<Cell>,
    pub quiet: Vec<Cell>,
    /// For each cell of the quiet line.
    pub mates: Vec<Option<Mate>>,
    pub loud_ends: Ends,
    pub quiet_ends: Ends,
    /// Resistors in the way: after which cell, and their ohms.
    pub loud_series: Vec<(usize, f64)>,
    pub quiet_series: Vec<(usize, f64)>,
}

/// What a step of 1 V on the loud line leaves on the quiet one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Disturbance {
    /// Furthest from zero at the start and the end of the quiet line, with its sign.
    pub start: f64,
    pub end: f64,
    /// At the end of both: time in ns, the loud line, the quiet one.
    pub wave: Vec<[f64; 3]>,
}

/// Points kept of a wave.
const KEPT: usize = 240;

impl CoupledLines {
    /// Send an edge down the loud line. `edge_ns` is its rise time from 10 to 90 %.
    #[must_use]
    pub fn edge(&self, edge_ns: f64) -> Disturbance {
        self.edge_for(edge_ns, 0.0, KEPT)
    }

    /// Also at least so many ns long, and with this many points kept.
    #[must_use]
    pub fn edge_for(&self, edge_ns: f64, at_least_ns: f64, kept: usize) -> Disturbance {
        let (n, m) = (self.loud.len(), self.quiet.len());
        if n < 2 || m < 2 || self.mates.len() != m {
            return Disturbance::default();
        }
        let h = self.pitch;
        // A wave must not cross a cell in one step, and in air it is fastest.
        let fastest = self
            .loud
            .iter()
            .chain(&self.quiet)
            .map(|k| 1.0 / (k.l * k.c * 1e-3).sqrt())
            .fold(0.0, f64::max)
            .min(LIGHT_MM_NS);
        // Two coupled modes are a little faster than either line.
        let dt = 0.7 * h / fastest;
        let ramp = edge_ns / 0.59;
        #[allow(clippy::cast_precision_loss)]
        let flight = (n.max(m) as f64) * h / (0.5 * LIGHT_MM_NS);
        let until = (1.2 * ramp + 8.0 * flight + 0.5).max(at_least_ns);

        // Inverse of what cells hold, for a pair or on their own.
        let mut mate_of = vec![None; n];
        for (j, k) in self.mates.iter().enumerate() {
            if let Some(k) = k.filter(|k| k.index < n) {
                mate_of[k.index] = Some(j);
            }
        }
        // Each cell of the loud line has at most one of the other.
        let mate = |j: usize| self.mates[j].filter(|k| k.index < n && mate_of[k.index] == Some(j));
        let mut v = [vec![0.0; n], vec![0.0; m]];
        let mut i = [vec![0.0; n - 1], vec![0.0; m - 1]];
        // pF of each cell. What ends a line is taken halfway through the step, which adds to it.
        let held = |ohm: f64| 1e3 * dt / (2.0 * ohm.max(0.1));
        let farads = |line: &[Cell], ends: Ends| -> Vec<f64> {
            let mut c: Vec<f64> = line.iter().map(|k| k.c * h).collect();
            c[0] += held(ends.source_ohm);
            c[line.len() - 1] += ends.load_pf + held(ends.load_ohm);
            c
        };
        let c = [
            farads(&self.loud, self.loud_ends),
            farads(&self.quiet, self.quiet_ends),
        ];
        // nH between the middles of neighbours.
        let l: [Vec<f64>; 2] = [&self.loud, &self.quiet].map(|line| {
            line.windows(2)
                .map(|w| (w[0].l + w[1].l) / 2.0 * h)
                .collect()
        });
        // Currents that run side by side: index on the loud line, nH shared, with a sign for their direction.
        let mut pairs: Vec<Option<(usize, f64)>> = (0..m - 1)
            .map(|j| {
                let (a, b) = (mate(j)?, mate(j + 1)?);
                let shared = (a.l + b.l) / 2.0 * h;
                if b.index == a.index + 1 {
                    Some((a.index, shared))
                } else if a.index == b.index + 1 {
                    Some((b.index, -shared))
                } else {
                    None
                }
            })
            .collect();
        // A resistor between two cells slows the current through it, taken halfway through the step.
        let series = |at: &[(usize, f64)], cells: usize| -> Vec<f64> {
            let mut ohms = vec![0.0; cells - 1];
            for &(k, ohm) in at {
                if let Some(o) = ohms.get_mut(k) {
                    *o += ohm;
                }
            }
            ohms
        };
        let r = [series(&self.loud_series, n), series(&self.quiet_series, m)];
        for (j, p) in pairs.iter_mut().enumerate() {
            // Tracks don't run side by side through a resistor.
            if p.is_some_and(|p| r[0][p.0] > 0.0 || r[1][j] > 0.0) {
                *p = None;
            }
        }
        let mut has_pair = vec![false; n - 1];
        for p in pairs.iter().flatten() {
            has_pair[p.0] = true;
        }
        let alone = |i: &mut f64, volts: f64, l: f64, r: f64| {
            let half = dt * r / (2.0 * l);
            *i = (*i * (1.0 - half) + dt * volts / l) / (1.0 + half);
        };

        let mut out = Disturbance::default();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let steps = (until / dt).ceil() as usize;
        let every = steps.div_ceil(kept.max(2)).max(1);
        let mut dv = [vec![0.0; n], vec![0.0; m]];
        for step in 0..steps {
            #[allow(clippy::cast_precision_loss)]
            let t = step as f64 * dt;
            // ns times V over nH is A.
            for k in 0..n - 1 {
                if !has_pair[k] {
                    alone(&mut i[0][k], v[0][k] - v[0][k + 1], l[0][k], r[0][k]);
                }
            }
            for j in 0..m - 1 {
                let quiet = v[1][j] - v[1][j + 1];
                if let Some((k, shared)) = pairs[j] {
                    let loud = v[0][k] - v[0][k + 1];
                    let (a, b) = (l[0][k], l[1][j]);
                    let det = a * b - shared * shared;
                    i[0][k] += dt * (b * loud - shared * quiet) / det;
                    i[1][j] += dt * (a * quiet - shared * loud) / det;
                } else {
                    alone(&mut i[1][j], quiet, l[1][j], r[1][j]);
                }
            }
            // Charge that arrives, in pC: A times ns is nC.
            let drive = {
                let x = (t / ramp).min(1.0);
                0.5 - 0.5 * (std::f64::consts::PI * x).cos()
            };
            for (lead, ends) in [self.loud_ends, self.quiet_ends].into_iter().enumerate() {
                let last = v[lead].len() - 1;
                for k in 0..=last {
                    let from = if k == 0 {
                        let source = if lead == 0 { drive } else { 0.0 };
                        (source - v[lead][0]) / ends.source_ohm.max(0.1)
                    } else {
                        i[lead][k - 1]
                    };
                    let to = if k == last {
                        v[lead][k] / ends.load_ohm.max(0.1)
                    } else {
                        i[lead][k]
                    };
                    dv[lead][k] = 1e3 * dt * (from - to);
                }
            }
            for k in 0..n {
                if mate_of[k].map_or(true, |j| mate(j).is_none()) {
                    v[0][k] += dv[0][k] / c[0][k];
                }
            }
            for j in 0..m {
                if let Some(k) = mate(j) {
                    // Shared capacitance pulls each along with the other.
                    let shared = k.c * h;
                    let (a, b) = (c[0][k.index], c[1][j]);
                    let det = a * b - shared * shared;
                    let (loud, quiet) = (dv[0][k.index], dv[1][j]);
                    v[0][k.index] += (b * loud + shared * quiet) / det;
                    v[1][j] += (a * quiet + shared * loud) / det;
                } else {
                    v[1][j] += dv[1][j] / c[1][j];
                }
            }
            let [start, end] = [v[1][0], v[1][m - 1]];
            if start.abs() > out.start.abs() {
                out.start = start;
            }
            if end.abs() > out.end.abs() {
                out.end = end;
            }
            if step % every == 0 {
                out.wave.push([t, v[0][n - 1], end]);
            }
        }
        out
    }
}
