//! A driver from its tables. The currents of its upper and lower transistor are scaled by two functions of
//! time, found from the edges in the file (Tehrani, Chen, Fang: "Extraction of transient behavioral model of digital
//! I/O buffers from IBIS", 1996).

use super::{Curve, Model, Recording, Role, Three};

/// Which column of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    #[default]
    Typical = 0,
    /// Low supply and weak transistors.
    Slow = 1,
    Fast = 2,
}

impl Corner {
    pub const ALL: [Self; 3] = [Self::Typical, Self::Slow, Self::Fast];
}

/// A table in one corner.
#[derive(Debug, Clone, Default)]
struct Table(Vec<[f64; 2]>);

impl Table {
    fn new(curve: &Curve, corner: Corner) -> Self {
        let mut points: Vec<[f64; 2]> = Vec::with_capacity(curve.volts.len());
        for (v, a) in curve.volts.iter().zip(&curve.amps) {
            let a = a[corner as usize];
            // Two lines for one voltage are a step, which has no slope.
            if points.last().map_or(true, |p| *v - p[0] > 1e-9) {
                points.push([*v, a]);
            }
        }
        Self(points)
    }

    /// Current and its slope. Past its ends a table goes on as it was.
    fn at(&self, volts: f64) -> [f64; 2] {
        let p = &self.0;
        if p.len() < 2 {
            return [0.0; 2];
        }
        let i = p.partition_point(|q| q[0] <= volts).clamp(1, p.len() - 1);
        let ([x, y], [u, v]) = (p[i - 1], p[i]);
        let slope = (v - y) / (u - x);
        [y + slope * (volts - x), slope]
    }
}

/// How much of the upper and the lower transistor conducts, over the time since the edge began.
#[derive(Debug, Clone)]
struct Shape {
    seconds: Vec<f64>,
    /// Upper, lower.
    on: Vec<[f64; 2]>,
}

impl Shape {
    fn at(&self, seconds: f64) -> [f64; 2] {
        let last = self.on.len() - 1;
        let i = self.seconds.partition_point(|t| *t <= seconds);
        if i == 0 || i > last {
            return self.on[i.min(last)];
        }
        let (a, b) = (self.on[i - 1], self.on[i]);
        let (t, u) = (self.seconds[i - 1], self.seconds[i]);
        let part = (seconds - t) / (u - t).max(1e-18);
        [0, 1].map(|k| (b[k] - a[k]).mul_add(part, a[k]))
    }
}

/// How a driver was found to switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Drive {
    /// Edges on two loads: both functions follow.
    TwoEdges,
    /// One load: the lower transistor is assumed to close as the upper opens.
    OneEdge,
    /// Only its rise and fall time.
    Ramp,
    /// It does not drive.
    None,
}

/// A resistor to a voltage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fixture {
    pub ohm: f64,
    pub volts: f64,
}

#[derive(Debug, Clone)]
pub struct Buffer {
    pub farad: f64,
    pub supply: f64,
    pub drive: Drive,
    pub thresholds: Option<[f64; 2]>,
    pull_up: Table,
    pull_down: Table,
    power_clamp: Table,
    ground_clamp: Table,
    /// Of the four tables above.
    at: [f64; 4],
    /// Siemens to ground and supply.
    resistors: [f64; 2],
    /// Rising, falling.
    edges: Option<[Shape; 2]>,
}

/// Parts that the time between two points of a recording is divided into.
const PARTS: usize = 6;
/// Below this share of the larger one two loads say the same.
const DISTINCT: f64 = 0.02;

/// The value of a recording at any time.
fn volts_at(r: &Recording, corner: Corner, seconds: f64) -> f64 {
    let n = r.seconds.len();
    let i = r.seconds.partition_point(|t| *t <= seconds);
    let v = |i: usize| r.volts[i][corner as usize];
    if i == 0 || i >= n {
        return v(i.min(n - 1));
    }
    let (a, b) = (r.seconds[i - 1], r.seconds[i]);
    (v(i) - v(i - 1)).mul_add((seconds - a) / (b - a).max(1e-18), v(i - 1))
}

/// When a recording first leaves its start.
fn begins(r: &Recording, corner: Corner) -> f64 {
    let v = |i: usize| r.volts[i][corner as usize];
    let n = r.volts.len();
    let swing = (0..n).map(|i| (v(i) - v(0)).abs()).fold(0.0, f64::max);
    let first = (0..n).find(|&i| (v(i) - v(0)).abs() > 0.01 * swing);
    first.map_or(0.0, |i| r.seconds[i.saturating_sub(1)])
}

impl Buffer {
    /// # Errors
    /// If the model can't be used.
    pub fn new(model: &Model, corner: Corner) -> Result<Self, String> {
        if let Some(why) = &model.refused {
            return Err(format!("{}: {why}", model.name));
        }
        let of = |v: Three| v[corner as usize];
        // The columns of the capacitance are its smallest and largest, and a slow corner has the largest.
        let farad = model.farad[[0, 2, 1][corner as usize]];
        let siemens = |v: Option<Three>| v.map_or(0.0, |r| 1.0 / of(r).max(1e-3));
        let mut out = Self {
            farad: farad.max(0.0),
            supply: of(model.supply),
            drive: Drive::None,
            thresholds: model.thresholds,
            pull_up: Table::new(&model.pull_up, corner),
            pull_down: Table::new(&model.pull_down, corner),
            power_clamp: Table::new(&model.power_clamp, corner),
            ground_clamp: Table::new(&model.ground_clamp, corner),
            at: [
                of(model.pull_up_at),
                of(model.pull_down_at),
                of(model.power_clamp_at),
                of(model.ground_clamp_at),
            ],
            resistors: [siemens(model.to_ground_ohm), siemens(model.to_power_ohm)],
            edges: None,
        };
        if !model.drives() {
            return Ok(out);
        }
        // What the pins were loaded with beside a resistor is not known at the die.
        let plain = |all: &[Recording]| -> Vec<Recording> {
            all.iter().filter(|r| !r.has_parasitics).cloned().collect()
        };
        let (rising, falling) = (plain(&model.rising), plain(&model.falling));
        let from = rising
            .iter()
            .chain(&falling)
            .map(|r| begins(r, corner))
            .fold(f64::INFINITY, f64::min);
        let found = [(&rising, true), (&falling, false)].map(|(all, is_rising)| {
            out.shape(all, from, corner, is_rising, model.role)
                .or_else(|| {
                    let ramp = if is_rising { model.rises } else { model.falls }?;
                    // From 20 to 80 %, so all of it takes longer.
                    let seconds = of(ramp[1]) / 0.6;
                    (seconds > 0.0).then(|| (ramped(seconds, is_rising, model.role), Drive::Ramp))
                })
        });
        let [Some(rise), Some(fall)] = found else {
            return Err(format!("{}: it has neither edges nor a ramp", model.name));
        };
        // The less that is known of either edge counts.
        out.drive = if rise.1 as u8 > fall.1 as u8 {
            rise.1
        } else {
            fall.1
        };
        out.edges = Some([rise.0, fall.0]);
        Ok(out)
    }

    /// A driver of which only the resistance and the rise time from 10 to 90 % are known.
    #[must_use]
    pub fn plain(supply: f64, ohm: f64, rise_s: f64) -> Self {
        let through = |siemens: f64| Table(vec![[0.0, 0.0], [1.0, siemens]]);
        let edge = |up| ramped(rise_s / 0.8, up, Role::PushPull);
        Self {
            supply,
            drive: Drive::Ramp,
            pull_up: through(-1.0 / ohm),
            pull_down: through(1.0 / ohm),
            edges: Some([edge(true), edge(false)]),
            ..Self::input(supply, 0.0)
        }
    }

    /// An input of which only the capacitance is known.
    #[must_use]
    pub fn input(supply: f64, farad: f64) -> Self {
        let none = || Table(Vec::new());
        Self {
            farad,
            supply,
            drive: Drive::None,
            thresholds: None,
            pull_up: none(),
            pull_down: none(),
            power_clamp: none(),
            ground_clamp: none(),
            at: [supply, 0.0, supply, 0.0],
            resistors: [0.0; 2],
            edges: None,
        }
    }

    /// Until the slower of its edges is over, in seconds.
    #[must_use]
    pub fn lasts(&self) -> f64 {
        let long = |s: &Shape| s.seconds.last().copied().unwrap_or(0.0);
        self.edges
            .as_ref()
            .map_or(0.0, |e| long(&e[0]).max(long(&e[1])))
    }

    /// Resistance at half of its supply, to the supply and to ground. None where it does not pull.
    #[must_use]
    pub fn ohms(&self) -> [Option<f64>; 2] {
        let half = self.supply / 2.0;
        let [up, down, _] = self.currents(half);
        [up[0], down[0]].map(|a| (a.abs() > 1e-6).then(|| half / a.abs()))
    }

    /// When a rising edge passes half of the supply on 50 Ω to that voltage, in seconds. Delays count from there.
    #[must_use]
    pub fn middle(&self) -> f64 {
        const STEPS: usize = 2000;
        let half = self.supply / 2.0;
        let load = Fixture {
            ohm: 50.0,
            volts: half,
        };
        #[allow(clippy::cast_precision_loss)]
        let step = self.lasts() / STEPS as f64;
        if step <= 0.0 {
            return 0.0;
        }
        let v = self.on_fixture(load, true, step, STEPS);
        #[allow(clippy::cast_precision_loss)]
        let at = v.iter().position(|v| *v >= half).unwrap_or(0) as f64;
        at * step
    }

    /// Time from 20 to 80 % of an edge on 50 Ω to half of the supply, the faster of both, in seconds.
    #[must_use]
    pub fn rise(&self) -> f64 {
        const STEPS: usize = 2000;
        let load = Fixture {
            ohm: 50.0,
            volts: self.supply / 2.0,
        };
        #[allow(clippy::cast_precision_loss)]
        let step = self.lasts() / STEPS as f64;
        if step <= 0.0 {
            return 0.0;
        }
        let of = |up: bool| {
            let v = self.on_fixture(load, up, step, STEPS);
            let (from, to) = (v[0], v[STEPS]);
            let passes = |share: f64| {
                v.iter()
                    .position(|v| (v - from) / (to - from) >= share)
                    .unwrap_or(0)
            };
            #[allow(clippy::cast_precision_loss)]
            let steps = passes(0.8).saturating_sub(passes(0.2)).max(1) as f64;
            steps * step
        };
        of(true).min(of(false))
    }

    /// Currents into the pin with their slopes: upper transistor, lower one, and what always conducts.
    fn currents(&self, volts: f64) -> [[f64; 2]; 3] {
        // The upper tables count downwards from the supply.
        let down = |t: &Table, at: f64| {
            let [a, slope] = t.at(at - volts);
            [a, -slope]
        };
        let clamp = down(&self.power_clamp, self.at[2]);
        let other = self.ground_clamp.at(volts - self.at[3]);
        let [ground, power] = self.resistors;
        [
            down(&self.pull_up, self.at[0]),
            self.pull_down.at(volts - self.at[1]),
            [
                power.mul_add(volts - self.supply, clamp[0] + other[0]) + ground * volts,
                clamp[1] + other[1] + ground + power,
            ],
        ]
    }

    /// The two functions of time from what was recorded.
    fn shape(
        &self,
        all: &[Recording],
        from: f64,
        corner: Corner,
        is_rising: bool,
        role: Role,
    ) -> Option<(Shape, Drive)> {
        // The two whose loads are furthest apart.
        let load = |r: &Recording| (r.volts_at[corner as usize], r.ohm);
        let mut pair: Vec<&Recording> = all.iter().collect();
        pair.sort_by(|a, b| load(a).0.total_cmp(&load(b).0));
        if pair.len() > 2 {
            pair = vec![pair[0], pair[pair.len() - 1]];
        }
        let until = pair
            .iter()
            .filter_map(|r| r.seconds.last().copied())
            .fold(0.0, f64::max);
        if pair.is_empty() || until <= from {
            return None;
        }
        // Every bend of either recording is a point, because its slope counts.
        let mut bends: Vec<f64> = pair
            .iter()
            .flat_map(|r| r.seconds.iter().copied())
            .filter(|t| *t > from)
            .collect();
        bends.push(from);
        bends.sort_by(f64::total_cmp);
        bends.dedup_by(|b, a| *b - *a < 1e-15);
        #[allow(clippy::cast_precision_loss)]
        let mut times: Vec<f64> = bends
            .windows(2)
            .flat_map(|w| (0..PARTS).map(|k| (w[1] - w[0]).mul_add(k as f64 / PARTS as f64, w[0])))
            .collect();
        times.push(until);
        // At rest: which one conducts before and after.
        let rest = |high: bool| match role {
            Role::OpenDrain => [0.0, f64::from(u8::from(!high))],
            Role::OpenSource => [f64::from(u8::from(high)), 0.0],
            _ => [f64::from(u8::from(high)), f64::from(u8::from(!high))],
        };
        let mut on: Vec<[f64; 2]> = Vec::with_capacity(times.len());
        let mut drive = if pair.len() > 1 {
            Drive::TwoEdges
        } else {
            Drive::OneEdge
        };
        for (i, &t) in times.iter().enumerate() {
            let before = i.checked_sub(1).map(|i| times[i]);
            // a·upper + b·lower = c, for each recording.
            let rows: Vec<[f64; 3]> = pair
                .iter()
                .map(|r| {
                    let v = volts_at(r, corner, t);
                    let slope = before.map_or(0.0, |b| (v - volts_at(r, corner, b)) / (t - b));
                    let [up, down, always] = self.currents(v);
                    let (at, ohm) = load(r);
                    [
                        up[0],
                        down[0],
                        -(self.farad * slope + always[0] + (v - at) / ohm),
                    ]
                })
                .collect();
            let last = on.last().copied().unwrap_or_else(|| rest(!is_rising));
            let one = |k: usize| {
                let (top, under) = rows.iter().fold((0.0, 0.0), |s, r| {
                    (r[k].mul_add(r[2], s.0), r[k].mul_add(r[k], s.1))
                });
                (under > 1e-12).then(|| top / under)
            };
            let next = match (role, &rows[..]) {
                (Role::OpenDrain, _) => [0.0, one(1).unwrap_or(last[1])],
                (Role::OpenSource, _) => [one(0).unwrap_or(last[0]), 0.0],
                (_, [p, q]) => {
                    let det = p[0].mul_add(q[1], -(q[0] * p[1]));
                    let size = p[0].hypot(p[1]) * q[0].hypot(q[1]);
                    if size > 1e-14 && det.abs() > DISTINCT * size {
                        [
                            p[2].mul_add(q[1], -(q[2] * p[1])) / det,
                            p[0].mul_add(q[2], -(q[0] * p[2])) / det,
                        ]
                    } else {
                        complement(&rows).unwrap_or(last)
                    }
                }
                _ => {
                    drive = Drive::OneEdge;
                    complement(&rows).unwrap_or(last)
                }
            };
            on.push(next.map(|k| k.clamp(-1.0, 3.0)));
        }
        let seconds = times.iter().map(|t| t - from).collect();
        Some((Shape { seconds, on }, drive))
    }

    #[must_use]
    pub const fn is_driver(&self) -> bool {
        self.edges.is_some()
    }

    /// Current into the pin and its slope while it stands at a level, or as an input if there is none.
    #[must_use]
    pub fn at_rest(&self, volts: f64, high: Option<bool>) -> [f64; 2] {
        let on = high.map_or([0.0; 2], |h| self.on(&[], h, 0.0));
        self.with(volts, on)
    }

    fn with(&self, volts: f64, on: [f64; 2]) -> [f64; 2] {
        let [up, down, always] = self.currents(volts);
        [0, 1].map(|k| on[0].mul_add(up[k], on[1].mul_add(down[k], always[k])))
    }

    /// How much conducts at a time, for edges at `edges` that begin with one away from `was_high`.
    fn on(&self, edges: &[f64], was_high: bool, seconds: f64) -> [f64; 2] {
        let Some(shapes) = &self.edges else {
            return [0.0; 2];
        };
        let shape = |to_high: bool| &shapes[usize::from(!to_high)];
        let mut now = shape(!was_high).on[0];
        let mut high = was_high;
        for (i, &t) in edges.iter().enumerate().take_while(|e| *e.1 <= seconds) {
            high = !high;
            let until = edges.get(i + 1).map_or(seconds, |n| n.min(seconds));
            let s = shape(high);
            let (first, last) = (s.on[0], s.on[s.on.len() - 1]);
            let value = s.at(until - t);
            // An edge that comes before the last one is over begins from where that is.
            now = [0, 1].map(|k| {
                let all = last[k] - first[k];
                let left = if all.abs() < 0.1 {
                    0.0
                } else {
                    (1.0 - (value[k] - first[k]) / all).clamp(0.0, 1.0)
                };
                (now[k] - first[k]).mul_add(left, value[k])
            });
        }
        now
    }

    /// Current into the pin and its slope, at a time and a voltage.
    #[must_use]
    pub fn current(&self, volts: f64, edges: &[f64], was_high: bool, seconds: f64) -> [f64; 2] {
        self.with(volts, self.on(edges, was_high, seconds))
    }

    /// The voltage across a resistor for an edge, at equal steps.
    #[must_use]
    pub fn on_fixture(&self, load: Fixture, is_rising: bool, step: f64, steps: usize) -> Vec<f64> {
        let balance = |v: f64, seconds: f64, held: Option<f64>| {
            let [mut i, mut slope] = self.current(v, &[0.0], !is_rising, seconds);
            i += (v - load.volts) / load.ohm;
            slope += 1.0 / load.ohm;
            if let Some(before) = held {
                i += self.farad / step * (v - before);
                slope += self.farad / step;
            }
            [i, slope]
        };
        let mut v = settle(load.volts, |v| balance(v, 0.0, None));
        let mut out = vec![v];
        #[allow(clippy::cast_precision_loss)]
        for i in 1..=steps {
            let before = v;
            v = settle(v, |v| balance(v, i as f64 * step, Some(before)));
            out.push(v);
        }
        out
    }

    /// Largest difference from the edges in the file, as a share of their swing.
    #[must_use]
    pub fn error(&self, model: &Model, corner: Corner) -> Option<f64> {
        self.edges.as_ref()?;
        let used = |all: &[Recording]| -> Vec<Recording> {
            all.iter().filter(|r| !r.has_parasitics).cloned().collect()
        };
        let (rising, falling) = (used(&model.rising), used(&model.falling));
        let from = rising
            .iter()
            .chain(&falling)
            .map(|r| begins(r, corner))
            .fold(f64::INFINITY, f64::min);
        let mut worst: Option<f64> = None;
        for (all, is_rising) in [(&rising, true), (&falling, false)] {
            for r in all {
                let until = r.seconds.last().copied().unwrap_or(0.0);
                // Not the steps that the functions were found with.
                let steps = 20_000;
                #[allow(clippy::cast_precision_loss)]
                let step = (until - from) / steps as f64;
                if step <= 0.0 {
                    continue;
                }
                let load = Fixture {
                    ohm: r.ohm,
                    volts: r.volts_at[corner as usize],
                };
                let got = self.on_fixture(load, is_rising, step, steps);
                let v = |i: usize| r.volts[i][corner as usize];
                let (low, high) = (0..r.volts.len())
                    .map(v)
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |s, v| {
                        (s.0.min(v), s.1.max(v))
                    });
                #[allow(clippy::cast_precision_loss)]
                let off = got
                    .iter()
                    .enumerate()
                    .map(|(i, g)| (g - volts_at(r, corner, step.mul_add(i as f64, from))).abs())
                    .fold(0.0, f64::max);
                let share = off / (high - low).max(1e-3);
                worst = Some(worst.map_or(share, |w| w.max(share)));
            }
        }
        worst
    }
}

/// With the lower one closing as the upper one opens.
fn complement(rows: &[[f64; 3]]) -> Option<[f64; 2]> {
    let (top, under) = rows.iter().fold((0.0, 0.0), |s, r| {
        let across = r[0] - r[1];
        (
            across.mul_add(r[2] - r[1], s.0),
            across.mul_add(across, s.1),
        )
    });
    (under > 1e-12).then(|| [top / under, 1.0 - top / under])
}

/// An edge of which only the length is known.
fn ramped(seconds: f64, is_rising: bool, role: Role) -> Shape {
    const N: usize = 64;
    #[allow(clippy::cast_precision_loss)]
    let part = |i: usize| i as f64 / N as f64;
    let on = (0..=N)
        .map(|i| {
            let x = part(i);
            let up = if is_rising { x } else { 1.0 - x };
            match role {
                Role::OpenDrain => [0.0, 1.0 - up],
                Role::OpenSource => [up, 0.0],
                _ => [up, 1.0 - up],
            }
        })
        .collect();
    let seconds = (0..=N).map(|i| seconds * part(i)).collect();
    Shape { seconds, on }
}

/// The voltage at which a current with this slope is zero.
pub(super) fn settle(from: f64, current: impl Fn(f64) -> [f64; 2]) -> f64 {
    let mut v = from;
    for _ in 0..60 {
        let [i, slope] = current(v);
        // Tables bend, so no step is large.
        let step = (-i / slope.max(1e-9)).clamp(-0.5, 0.5);
        v += step;
        if step.abs() < 1e-9 {
            break;
        }
    }
    v
}
