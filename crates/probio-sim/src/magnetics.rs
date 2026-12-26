//! What an inductor on a ferrite core does with the current of a simulation: how near it comes to
//! saturation, what the core and the winding lose, and how warm that makes it.
//!
//! Losses of a material come from what its maker measured with sine waves. For the waveform of the
//! circuit they are worked out with the improved generalised Steinmetz equation (Venkatachalam et
//! al., 2002), each small loop within a large one on its own. The sources and what was checked are
//! in `docs/BOARD_PHYSICS.md`.

use std::collections::HashMap;
use std::f64::consts::PI;
use std::hash::BuildHasher;

use probio_core::signal::PlotData;
use probio_core::value::{format_engineering, parse_kicad_component_value};
use probio_core::Unit;
use probio_kicad::part_data::written_ratings;
use probio_kicad::{ComponentClass, SchematicDocument};
use serde::{Deserialize, Serialize};

use crate::copper::switching::LoopVerdict;
use crate::instruments::extract_real_component_vi;

const MU0: f64 = 4e-7 * PI;
/// Permeability of the closed core, about that of every material here at work.
const MU_CORE: f64 = 1700.0;
/// How much of the window is copper, next to the bobbin, insulation and the gaps between round wires.
const FILL: f64 = 0.3;
/// Share of the saturation flux from which a core loses its inductance: makers promise 320 mT of
/// 390 mT at 250 A/m.
const KNEE: f64 = 0.8;
/// Ohm metres of copper at 20 °C, and its rise for each °C.
const COPPER: (f64, f64) = (1.724e-8, 0.00393);
const MOST_TURNS: u32 = 300;
/// Less than this is the leakage of the models.
const NOTHING_A: f64 = 20e-6;
/// Makers measure up to about this, and what a core loses beyond it is only told as so much.
const MEASURED_C: f64 = 140.0;
/// Losses that grow with the warmth they make have no end. This is where it is called too hot.
const TOO_HOT_C: f64 = 250.0;

/// A pair of ferrite halves with its bobbin.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Core {
    pub name: &'static str,
    /// Effective area in mm² and length in mm.
    pub area: f64,
    pub length: f64,
    /// Room for the winding in mm², and the length of a turn in the middle of it in mm.
    pub window: f64,
    pub turn: f64,
    /// Kelvin for each watt in still air.
    pub rth: f64,
}

const fn core(
    name: &'static str,
    area: f64,
    length: f64,
    window: f64,
    turn: f64,
    rth: f64,
) -> Core {
    Core {
        name,
        area,
        length,
        window,
        turn,
        rth,
    }
}

/// From small to large. Sizes from the datasheets of Ferroxcube, thermal resistance from TDK.
pub const CORES: [Core; 16] = [
    core("RM4", 11.0, 21.3, 14.2, 18.6, 120.0),
    core("E13/7/4", 12.4, 29.7, 23.4, 23.0, 94.0),
    core("RM5", 21.2, 21.4, 16.7, 23.7, 100.0),
    core("E16/8/5", 20.1, 37.6, 37.6, 29.2, 65.0),
    core("RM6", 31.0, 27.3, 24.0, 29.5, 80.0),
    core("E20/10/6", 32.0, 46.0, 57.4, 36.5, 46.0),
    core("RM8", 52.0, 35.5, 45.6, 40.1, 57.0),
    core("PQ20/16", 61.9, 37.6, 47.4, 42.1, 51.0),
    core("PQ20/20", 62.6, 45.7, 65.8, 42.1, 46.0),
    core("E25/13/7", 52.0, 58.0, 87.0, 45.7, 40.0),
    core("EFD25/13/9", 58.0, 57.0, 67.9, 44.7, 30.0),
    core("ETD29/16/10", 76.0, 72.0, 134.2, 50.0, 28.0),
    core("PQ26/20", 121.0, 45.0, 60.4, 54.2, 32.0),
    core("E32/16/9", 83.0, 74.0, 147.8, 58.7, 22.0),
    core("PQ26/25", 120.0, 54.3, 84.5, 54.2, 29.0),
    core("PQ32/20", 169.0, 55.9, 80.5, 64.4, 27.0),
];

impl Core {
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        CORES
            .into_iter()
            .find(|c| c.name.eq_ignore_ascii_case(name.trim()))
    }

    fn volume_m3(&self) -> f64 {
        self.area * self.length * 1e-9
    }
}

/// Loss in kW/m³ against frequency in kHz, for one flux density in mT.
type Curve = (f64, &'static [(f64, f64)]);

#[derive(Debug)]
enum Loss {
    /// Read from the curves of the maker, at 25 and at 100 °C.
    Measured([&'static [Curve]; 2]),
    /// The fit of the maker: up to so many kHz, factor, powers of frequency and flux density, and
    /// the three coefficients for temperature.
    Fitted(&'static [(f64, [f64; 3])], [f64; 3]),
}

#[derive(Debug)]
pub struct Material {
    pub name: &'static str,
    pub maker: &'static str,
    /// Where it saturates in tesla, at 25 and at 100 °C.
    saturates: [f64; 2],
    loss: Loss,
    /// Frequencies in hertz that its maker measured.
    pub known: [f64; 2],
}

#[rustfmt::skip]
pub static MATERIALS: [Material; 4] = [
    Material {
        name: "N87",
        maker: "TDK",
        saturates: [0.49, 0.39],
        loss: Loss::Measured([
            &[
                (25.0, &[(100.0, 4.35), (200.0, 10.4), (300.0, 18.9), (500.0, 44.5)]),
                (50.0, &[(25.0, 5.21), (50.0, 11.2), (100.0, 25.4), (200.0, 62.2), (300.0, 113.0), (500.0, 249.0)]),
                (100.0, &[(25.0, 25.6), (50.0, 54.5), (100.0, 129.0), (200.0, 335.0), (300.0, 595.0), (500.0, 1450.0)]),
                (200.0, &[(25.0, 122.0), (50.0, 262.0), (100.0, 620.0), (200.0, 1650.0), (300.0, 2960.0)]),
            ],
            &[
                (25.0, &[(100.0, 1.29), (200.0, 5.54), (300.0, 14.9), (470.0, 42.6)]),
                (50.0, &[(25.0, 1.22), (50.0, 2.70), (100.0, 7.47), (200.0, 29.0), (300.0, 71.1), (470.0, 194.0)]),
                (100.0, &[(25.0, 7.51), (50.0, 17.8), (100.0, 49.8), (200.0, 169.0), (300.0, 375.0), (470.0, 963.0)]),
                (200.0, &[(25.0, 59.8), (50.0, 144.0), (100.0, 376.0), (200.0, 1140.0), (300.0, 2440.0)]),
            ],
        ]),
        known: [25e3, 500e3],
    },
    Material {
        name: "N97",
        maker: "TDK",
        saturates: [0.51, 0.41],
        loss: Loss::Measured([
            &[
                (25.0, &[(100.0, 4.64), (200.0, 10.8), (300.0, 19.0), (500.0, 45.4), (700.0, 93.7), (1000.0, 249.0)]),
                (50.0, &[(25.0, 5.38), (50.0, 11.7), (100.0, 26.8), (200.0, 65.3), (300.0, 115.0), (500.0, 268.0), (700.0, 516.0), (1000.0, 1080.0)]),
                (100.0, &[(25.0, 26.1), (50.0, 56.2), (100.0, 130.0), (200.0, 325.0), (300.0, 594.0), (500.0, 1400.0), (670.0, 2350.0)]),
                (200.0, &[(25.0, 115.0), (50.0, 253.0), (100.0, 620.0), (200.0, 1540.0), (300.0, 2930.0)]),
            ],
            &[
                (25.0, &[(100.0, 1.25), (200.0, 5.18), (300.0, 13.9), (500.0, 45.4), (700.0, 94.6), (1000.0, 246.0)]),
                (50.0, &[(25.0, 1.04), (50.0, 2.49), (100.0, 6.96), (200.0, 26.3), (300.0, 64.5), (500.0, 201.0), (700.0, 417.0), (1000.0, 878.0)]),
                (100.0, &[(25.0, 6.32), (50.0, 15.5), (100.0, 42.3), (200.0, 144.0), (300.0, 336.0), (500.0, 980.0), (670.0, 1810.0)]),
                (200.0, &[(25.0, 43.4), (50.0, 108.0), (100.0, 294.0), (200.0, 924.0), (300.0, 1970.0)]),
            ],
        ]),
        known: [25e3, 1e6],
    },
    Material {
        name: "3C90",
        maker: "Ferroxcube",
        saturates: [0.47, 0.38],
        loss: Loss::Fitted(&[(200.0, [3.2e-3, 1.46, 2.75])], [2.45, 3.1e-2, 1.65e-4]),
        known: [20e3, 200e3],
    },
    Material {
        name: "3C94",
        maker: "Ferroxcube",
        saturates: [0.47, 0.38],
        loss: Loss::Fitted(
            &[(200.0, [2.37e-3, 1.46, 2.75]), (400.0, [2e-9, 2.6, 2.75])],
            [2.45, 3.1e-2, 1.65e-4],
        ),
        known: [20e3, 400e3],
    },
];

/// The value at `x` on a line through points, both on logarithmic scales. The first and the last
/// piece go on beyond the ends.
fn on_logs(points: &[(f64, f64)], x: f64) -> f64 {
    let k = points.iter().skip(1).take_while(|p| p.0 < x).count();
    let k = k.min(points.len() - 2);
    let ((x0, y0), (x1, y1)) = (points[k], points[k + 1]);
    y0 * (y1 / y0).powf((x / x0).ln() / (x1 / x0).ln())
}

impl Material {
    #[must_use]
    pub fn named(name: &str) -> Option<&'static Self> {
        MATERIALS
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Loss in W/m³ with a sine wave of this frequency and amplitude.
    #[must_use]
    pub fn sine_loss(&self, hertz: f64, tesla: f64, temp_c: f64) -> f64 {
        let temp_c = temp_c.min(MEASURED_C);
        let (khz, mt) = (hertz.max(1.0) / 1e3, tesla.max(1e-6) * 1e3);
        match &self.loss {
            Loss::Measured(at) => {
                let [cold, warm] = at.map(|curves| {
                    let here: Vec<(f64, f64)> =
                        curves.iter().map(|(b, c)| (*b, on_logs(c, khz))).collect();
                    on_logs(&here, mt)
                });
                // The shape between and beyond follows the curves at 100 kHz.
                let shape = if temp_c < 100.0 {
                    (cold / warm).powf(((100.0 - temp_c) / 75.0).powf(1.3))
                } else {
                    (0.47 * ((temp_c - 100.0) / 40.0).powi(2)).exp()
                };
                1e3 * warm * shape
            }
            Loss::Fitted(ranges, [c0, c1, c2]) => {
                let (_, [k, x, y]) = ranges
                    .iter()
                    .find(|r| khz <= r.0)
                    .unwrap_or(&ranges[ranges.len() - 1]);
                let ct = c0 - c1 * temp_c + c2 * temp_c * temp_c;
                1e3 * k * hertz.max(1.0).powf(*x) * tesla.max(1e-6).powf(*y) * ct
            }
        }
    }

    /// Tesla at which nothing is left of the inductance.
    #[must_use]
    pub fn saturation(&self, temp_c: f64) -> f64 {
        let [cold, warm] = self.saturates;
        (cold + (warm - cold) * (temp_c - 25.0) / 75.0).max(0.05)
    }

    /// Joules for each m³ that one closed loop of flux takes, given its pieces as (tesla, seconds).
    fn loop_energy(&self, pieces: &[(f64, f64)], swing: f64, temp_c: f64) -> f64 {
        let square: f64 = pieces.iter().map(|(b, t)| b * b / t).sum();
        // The sine with as much rate of change stands in for it where the curves are read.
        let hertz = 2.0 * square / (swing * PI).powi(2);
        let half = swing / 2.0;
        let loss = |f: f64, b: f64| self.sine_loss(f, b, temp_c);
        let here = loss(hertz, half);
        let slope = |up: f64, down: f64| (up / down).ln() / (1.05_f64 / 0.95).ln();
        let alpha = slope(loss(hertz * 1.05, half), loss(hertz * 0.95, half)).clamp(1.0, 3.5);
        let beta = slope(loss(hertz, half * 1.05), loss(hertz, half * 0.95)).clamp(1.5, 3.5);
        let k = here / (hertz.powf(alpha) * half.powf(beta));
        let steps = 200_u32;
        let turn: f64 = (0..steps)
            .map(|i| {
                let at = 2.0 * PI * (f64::from(i) + 0.5) / f64::from(steps);
                at.cos().abs().powf(alpha)
            })
            .sum::<f64>()
            * 2.0
            * PI
            / f64::from(steps);
        let ki = k / ((2.0 * PI).powf(alpha - 1.0) * turn * 2_f64.powf(beta - alpha));
        let rate: f64 = pieces
            .iter()
            .map(|(b, t)| (b.abs() / t).powf(alpha) * t)
            .sum();
        ki * rate * swing.powf(beta - alpha)
    }

    /// Loss in W/m³ of one cycle of flux, as (seconds, tesla) with the end where it began.
    #[must_use]
    pub fn cycle_loss(&self, cycle: &[(f64, f64)], temp_c: f64) -> f64 {
        let Some((first, last)) = cycle.first().zip(cycle.last()) else {
            return 0.0;
        };
        let period = last.0 - first.0;
        let low = (0..cycle.len())
            .min_by(|a, b| cycle[*a].1.total_cmp(&cycle[*b].1))
            .unwrap_or(0);
        let mut path: Vec<(f64, f64)> = cycle[low..].to_vec();
        path.extend(cycle[1..=low].iter().map(|(t, b)| (t + period, *b)));
        // What the simulation leaves open is closed, or it would count as half a loop.
        if let Some(end) = path.last_mut() {
            end.1 = cycle[low].1;
        }
        let swing = path.iter().map(|p| p.1).fold(f64::MIN, f64::max) - cycle[low].1;
        if period <= 0.0 || swing <= 1e-9 {
            return 0.0;
        }
        let mut loops = Vec::new();
        split_loops(&path, swing * 0.005, &mut loops);
        let energy: f64 = loops
            .iter()
            .map(|(pieces, swing)| self.loop_energy(pieces, *swing, temp_c))
            .sum();
        energy / period
    }
}

/// Pieces of a loop as (tesla, seconds), and from its lowest to its highest.
type FluxLoop = (Vec<(f64, f64)>, f64);

/// Take a path from its lowest point and back apart into one large loop and the small ones on its
/// way. Those smaller than `least` are left out.
fn split_loops(path: &[(f64, f64)], least: f64, out: &mut Vec<FluxLoop>) {
    // Loops within loops wait here instead of on the stack.
    let mut waiting = vec![path.to_vec()];
    while let Some(path) = waiting.pop() {
        let top = (0..path.len())
            .max_by(|a, b| path[*a].1.total_cmp(&path[*b].1))
            .unwrap_or(0);
        let swing = path[top].1 - path[0].1;
        if swing < least {
            continue;
        }
        let mut pieces = Vec::new();
        climb(&path[..=top], &mut pieces, &mut waiting);
        climb(&turned(&path[top..]), &mut pieces, &mut waiting);
        out.push((pieces, swing));
    }
}

fn turned(path: &[(f64, f64)]) -> Vec<(f64, f64)> {
    path.iter().map(|(t, b)| (*t, -b)).collect()
}

/// Go up a path. Where it turns back before its top, that is a loop of its own.
fn climb(path: &[(f64, f64)], pieces: &mut Vec<(f64, f64)>, loops: &mut Vec<Vec<(f64, f64)>>) {
    let Some(&(mut at)) = path.first() else {
        return;
    };
    let mut i = 1;
    while i < path.len() {
        let next = path[i];
        if next.1 >= at.1 {
            if next.0 > at.0 {
                pieces.push((next.1 - at.1, next.0 - at.0));
            }
            at = next;
            i += 1;
            continue;
        }
        let mut small = vec![at];
        while i < path.len() && path[i].1 < at.1 {
            small.push(path[i]);
            i += 1;
        }
        let Some(&back) = path.get(i) else {
            return;
        };
        let from = small[small.len() - 1];
        let share = (at.1 - from.1) / (back.1 - from.1);
        at = (from.0 + share * (back.0 - from.0), at.1);
        small.push(at);
        loops.push(turned(&small));
    }
}

/// The last whole cycle of a waveform, from where it rises through its middle to where it does so
/// again. None if it does not repeat.
#[must_use]
pub fn last_cycle(t: &[f64], y: &[f64]) -> Option<Vec<(f64, f64)>> {
    let n = t.len().min(y.len());
    let end = *t.get(n.checked_sub(1)?)?;
    // A slow start is left behind by looking at less and less of the run.
    for (share, least) in [(0.5, 3), (0.25, 3), (0.1, 3), (0.04, 3), (0.5, 2), (1.0, 2)] {
        let from = t[..n].partition_point(|x| *x < end - share * (end - t[0]));
        let part = &y[from..n];
        let (low, high) = part
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
        let (middle, room) = (0.5 * (low + high), 0.15 * (high - low));
        if !(high - low).is_finite() || high <= low {
            return None;
        }
        let (mut is_low, mut ups) = (false, Vec::new());
        for i in from.max(1)..n {
            is_low |= y[i] < middle - room;
            if is_low && y[i - 1] < middle && y[i] >= middle {
                ups.push(i);
                is_low = false;
            }
        }
        if let [.., a, b] = ups[..] {
            if ups.len() < least {
                continue;
            }
            let cross = |i: usize| {
                let s = (middle - y[i - 1]) / (y[i] - y[i - 1]);
                (t[i - 1] + s * (t[i] - t[i - 1]), middle)
            };
            let mut cycle = vec![cross(a)];
            cycle.extend((a..b).map(|i| (t[i], y[i])));
            cycle.push(cross(b));
            return Some(cycle);
        }
    }
    None
}

/// What the current of an inductor asks for.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Demand {
    pub henry: f64,
    /// The most in the whole run, the start included, in amperes.
    pub peak_a: f64,
    /// Over one cycle.
    pub rms_a: f64,
    pub ripple_a: f64,
    /// Zero if it does not repeat.
    pub hertz: f64,
    /// One cycle as (seconds, amperes).
    #[serde(skip)]
    pub cycle: Vec<(f64, f64)>,
    /// It neither repeats nor stays the same, so its losses can't be told.
    pub is_unsettled: bool,
}

impl Demand {
    #[must_use]
    pub fn of(henry: f64, t: &[f64], amps: &[f64]) -> Option<Self> {
        let n = t.len().min(amps.len());
        if n < 2 || !(henry.is_finite() && henry > 0.0) || !amps[..n].iter().all(|a| a.is_finite())
        {
            return None;
        }
        let peak_a = amps[..n].iter().fold(0.0_f64, |m, a| m.max(a.abs()));
        let range = |p: &[(f64, f64)]| {
            let high = p.iter().map(|q| q.1).fold(f64::MIN, f64::max);
            high - p.iter().map(|q| q.1).fold(f64::MAX, f64::min)
        };
        let half = t[..n]
            .partition_point(|x| *x < 0.5 * (t[0] + t[n - 1]))
            .min(n - 2);
        let rest: Vec<(f64, f64)> = (half..n).map(|i| (t[i], amps[i])).collect();
        // Less ripple than this is the solver, or it does not matter.
        let is_flat = range(&rest) <= 1e-3 * peak_a;
        let cycle = if is_flat { None } else { last_cycle(t, amps) };
        let over = cycle.as_ref().unwrap_or(&rest);
        let time = over[over.len() - 1].0 - over[0].0;
        let square: f64 = over
            .windows(2)
            .map(|w| (w[0].1.powi(2) + w[0].1 * w[1].1 + w[1].1.powi(2)) / 3.0 * (w[1].0 - w[0].0))
            .sum();
        Some(Self {
            henry,
            peak_a,
            rms_a: (square / time.max(1e-30)).sqrt(),
            ripple_a: cycle.as_deref().map_or(0.0, range),
            hertz: if cycle.is_some() && time > 0.0 {
                1.0 / time
            } else {
                0.0
            },
            is_unsettled: cycle.is_none() && !is_flat,
            cycle: cycle.unwrap_or_default(),
        })
    }
}

/// An inductor of the sheet with what the last run sends through it.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub part: String,
    pub demand: Demand,
    /// The current written beside its value, if there is one.
    pub rated_a: Option<f64>,
}

/// The inductors of a sheet, the hardest worked first. Ferrite beads are none.
#[must_use]
pub fn loaded_inductors<S: BuildHasher>(
    doc: &SchematicDocument,
    plot: &PlotData,
    ammeters: &HashMap<String, String, S>,
) -> Vec<Loaded> {
    let mut found: Vec<Loaded> = doc
        .components
        .iter()
        .filter(|c| !c.exclude_from_sim && ComponentClass::classify(c) == ComponentClass::Inductor)
        .filter(|c| !c.reference.to_ascii_uppercase().starts_with("FB"))
        .filter_map(|c| {
            let value = parse_kicad_component_value(&c.value, false).ok()?;
            if value.unit == Some(Unit::Ohm) {
                return None;
            }
            let (_, amps) = extract_real_component_vi(doc, c, plot, ammeters);
            Some(Loaded {
                part: c.reference.clone(),
                demand: Demand::of(value.value, &plot.x, &amps)?,
                rated_a: written_ratings(c).amps,
            })
        })
        .collect();
    let energy = |l: &Loaded| l.demand.henry * l.demand.peak_a * l.demand.peak_a;
    found.sort_by(|a, b| energy(b).total_cmp(&energy(a)));
    found
}

/// What somebody wants to know, in words that come from outside.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Question {
    pub part: Option<String>,
    /// Without a core it is a finished inductor.
    pub core: Option<String>,
    pub material: Option<String>,
    pub turns: Option<u32>,
    pub saturates_a: Option<f64>,
    pub ohm: Option<f64>,
    pub air_c: Option<f64>,
    pub limit_c: Option<f64>,
}

impl Question {
    /// Answer it for one of these inductors, or for the hardest worked if none is named.
    ///
    /// # Errors
    /// If there is no such inductor, core or material, or a number can't be.
    pub fn answer(&self, found: &[Loaded]) -> Result<CoreReport, String> {
        let one = match self.part.as_deref().filter(|p| !p.is_empty()) {
            Some(name) => found
                .iter()
                .find(|l| l.part.eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("{name} is no inductor that was simulated"))?,
            None => found.first().ok_or("no inductor was simulated")?,
        };
        let usual = Conditions::default();
        let around = Conditions {
            air_c: self.air_c.unwrap_or(usual.air_c),
            limit_c: self.limit_c.unwrap_or(usual.limit_c),
            ohm: self.ohm,
        }
        .checked()?;
        if self
            .saturates_a
            .is_some_and(|a| !(a > 0.0 && a.is_finite()))
        {
            return Err("the saturation current must be above zero".into());
        }
        if self.turns.is_some_and(|n| !(1..=MOST_TURNS).contains(&n)) {
            return Err(format!("the turns must be from 1 to {MOST_TURNS}"));
        }
        let material = match self.material.as_deref() {
            Some(name) => {
                Material::named(name).ok_or_else(|| format!("no data for the material {name}"))?
            }
            None => &MATERIALS[1],
        };
        let kind = match self.core.as_deref().filter(|c| !c.is_empty()) {
            Some(name) => Kind::Wound {
                core: Core::named(name).ok_or_else(|| format!("no data for the core {name}"))?,
                material,
                turns: self.turns,
            },
            None => Kind::Bought {
                saturates_a: self.saturates_a.or(one.rated_a),
                material,
            },
        };
        Ok(judge(&one.part, one.demand.clone(), kind, around))
    }
}

/// An inductor wound on a core, with what the current does to it.
#[derive(Debug, Clone, Serialize)]
pub struct Winding {
    pub core: &'static str,
    pub material: &'static str,
    pub turns: u32,
    /// Length of the gap in mm, with the field that spreads around it.
    pub gap_mm: f64,
    /// The most in tesla, and where the core starts to lose its inductance when warm.
    pub peak_t: f64,
    pub limit_t: f64,
    pub core_w: f64,
    pub winding_w: f64,
    pub ohm: f64,
    /// The thickest wire that fits, in mm.
    pub wire_mm: f64,
    pub temp_c: f64,
    pub verdict: LoopVerdict,
}

/// What surrounds the inductor and what it may do.
#[derive(Debug, Clone, Copy)]
pub struct Conditions {
    pub air_c: f64,
    pub limit_c: f64,
    /// Resistance of the winding, if it is known. Else the window is filled.
    pub ohm: Option<f64>,
}

impl Default for Conditions {
    fn default() -> Self {
        Self {
            air_c: 25.0,
            limit_c: 100.0,
            ohm: None,
        }
    }
}

impl Conditions {
    /// # Errors
    /// If a number can't be.
    pub fn checked(self) -> Result<Self, String> {
        if !(-60.0..=150.0).contains(&self.air_c) {
            return Err("the air must be between -60 and 150 °C".into());
        }
        if !(self.limit_c > self.air_c && self.limit_c <= 200.0) {
            return Err("the core must be allowed to get warmer than the air, up to 200 °C".into());
        }
        if self.ohm.is_some_and(|r| !(r >= 0.0 && r.is_finite())) {
            return Err("the winding resistance can't be negative".into());
        }
        Ok(self)
    }
}

/// The gap in mm that brings this many turns to an inductance. None if there are too few turns, or
/// if so large a gap that most of the field would go around it.
fn gap_mm(core: &Core, henry: f64, turns: u32) -> Option<f64> {
    let area = core.area * 1e-6;
    let whole = f64::from(turns).powi(2) / henry;
    let k = MU0 * (whole - core.length * 1e-3 / (MU0 * MU_CORE * area));
    if k < 0.0 {
        return None;
    }
    // The field widens by about the length of the gap: gap = k · (side + gap)².
    let side = area.sqrt();
    let root = 1.0 - 4.0 * k * side;
    if root < 0.0 || k * side > 0.2 {
        return None;
    }
    Some(1e3 * 2.0 * k * side * side / (1.0 - 2.0 * k * side + root.sqrt()))
}

/// Put so many turns on a core. None if they can't give the inductance.
#[must_use]
pub fn wind(
    core: &Core,
    material: &Material,
    demand: &Demand,
    turns: u32,
    around: Conditions,
) -> Option<Winding> {
    if turns == 0 {
        return None;
    }
    let gap = gap_mm(core, demand.henry, turns)?;
    let n = f64::from(turns);
    let tesla = demand.henry / (n * core.area * 1e-6);
    let peak_t = tesla * demand.peak_a;
    let flux: Vec<(f64, f64)> = demand.cycle.iter().map(|(t, a)| (*t, a * tesla)).collect();
    let wire_mm2 = FILL * core.window / n;
    let cold = COPPER.0 * n * core.turn * 1e-3 / (wire_mm2 * 1e-6);
    let lost = |temp: f64| {
        let ohm = around.ohm.unwrap_or(cold) * (1.0 + COPPER.1 * (temp - 20.0));
        let core_w = material.cycle_loss(&flux, temp) * core.volume_m3();
        (core_w, ohm * demand.rms_a.powi(2), ohm)
    };
    // It is as warm as its losses make it, and they depend on how warm it is.
    let mut temp = around.air_c;
    for _ in 0..40 {
        let (a, b, _) = lost(temp);
        let next = (around.air_c + core.rth * (a + b)).min(TOO_HOT_C);
        if (next - temp).abs() < 0.05 {
            temp = next;
            break;
        }
        temp += 0.6 * (next - temp);
    }
    let (core_w, winding_w, ohm) = lost(temp);
    // It has to hold when it is as warm as it may get.
    let limit_t = KNEE * material.saturation(around.limit_c);
    let warming = (temp - around.air_c) / (around.limit_c - around.air_c);
    let verdict = if peak_t > limit_t / KNEE || warming > 1.0 {
        LoopVerdict::Bad
    } else if peak_t > limit_t || warming > 0.85 {
        LoopVerdict::Risky
    } else {
        LoopVerdict::Good
    };
    Some(Winding {
        core: core.name,
        material: material.name,
        turns,
        gap_mm: gap,
        peak_t,
        limit_t,
        core_w,
        winding_w,
        ohm,
        wire_mm: (4.0 * wire_mm2 / PI).sqrt(),
        temp_c: temp,
        verdict,
    })
}

/// The number of turns that loses least on a core without coming near saturation. If none does,
/// the one that comes closest to it.
#[must_use]
pub fn best_on(
    core: &Core,
    material: &Material,
    demand: &Demand,
    around: Conditions,
) -> Option<Winding> {
    let rank = |w: &Winding| match w.verdict {
        LoopVerdict::Good => 0,
        LoopVerdict::Risky => 1,
        _ => 2,
    };
    // Below this it saturates even when cold.
    let least = demand.henry * demand.peak_a / (core.area * 1e-6 * material.saturation(25.0));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let first = least.clamp(1.0, f64::from(MOST_TURNS)) as u32;
    let mut best: Option<Winding> = None;
    let mut since = 0;
    for turns in first..=MOST_TURNS {
        let Some(w) = wind(core, material, demand, turns, around) else {
            // Too few turns at first, too large a gap in the end.
            if best.is_some() {
                break;
            }
            continue;
        };
        let is_better = best.as_ref().map_or(true, |b: &Winding| {
            let (new, old) = (rank(&w), rank(b));
            new < old || (new == old && w.temp_c < b.temp_c)
        });
        since = if is_better { 0 } else { since + 1 };
        if is_better {
            best = Some(w);
        } else if since > 12 {
            break;
        }
    }
    best
}

/// What to look at.
#[derive(Debug, Clone, Copy)]
pub enum Kind {
    /// A finished inductor, with the current at which its maker says it saturates.
    /// The cores for one that is wound instead are of this material.
    Bought {
        saturates_a: Option<f64>,
        material: &'static Material,
    },
    /// Wound on a core. Without a number of turns, the best is found.
    Wound {
        core: Core,
        material: &'static Material,
        turns: Option<u32>,
    },
}

/// The whole answer about one inductor.
#[derive(Debug, Clone, Serialize)]
pub struct CoreReport {
    pub part: String,
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    pub demand: Demand,
    /// The saturation current to look for in a shop.
    pub look_for_a: f64,
    pub winding: Option<Winding>,
    /// Flux in tesla over one cycle, against seconds.
    pub flux: [Vec<f64>; 2],
    /// The smallest cores that do, each with its best number of turns.
    pub choices: Vec<Winding>,
    pub notes: Vec<String>,
}

/// A number with two or three digits that count.
fn short(v: f64) -> String {
    let digits = if v.abs() >= 99.95 {
        0
    } else if v.abs() >= 9.995 {
        1
    } else {
        2
    };
    format!("{v:.digits$}")
}

fn turns_of(n: u32) -> String {
    format!("{n} turn{}", if n == 1 { "" } else { "s" })
}

fn warmth(temp_c: f64) -> String {
    if temp_c >= TOO_HOT_C {
        format!("more than {TOO_HOT_C:.0} °C")
    } else {
        format!("about {temp_c:.0} °C")
    }
}

fn in_amps(v: f64) -> String {
    format_engineering(v, Unit::Ampere)
}

fn in_watts(v: f64) -> String {
    format_engineering(v, Unit::Watt)
}

/// Judge an inductor by its current, and find cores for it.
#[must_use]
pub fn judge(part: &str, demand: Demand, kind: Kind, around: Conditions) -> CoreReport {
    let look_for_a = demand.peak_a / KNEE;
    let mut notes = Vec::new();
    let material = match kind {
        Kind::Wound { material, .. } | Kind::Bought { material, .. } => material,
    };
    let mut choices: Vec<Winding> = Vec::new();
    if !demand.is_unsettled && demand.peak_a >= NOTHING_A {
        for core in &CORES {
            choices.extend(
                best_on(core, material, &demand, around).filter(|w| w.verdict == LoopVerdict::Good),
            );
            if choices.len() == 3 {
                break;
            }
        }
    }
    let mut winding = None;
    let peak = in_amps(demand.peak_a);
    let (verdict, headline, because, todo);
    match kind {
        _ if demand.peak_a < NOTHING_A => {
            verdict = LoopVerdict::Open;
            headline = format!("{part} carries almost no current");
            because =
                "It can be evaluated once its load draws current in the simulation.".to_string();
            todo = String::new();
        }
        Kind::Bought {
            saturates_a: None, ..
        } => {
            verdict = LoopVerdict::Open;
            headline = format!("{part} has to take {peak}");
            because = format!(
                "That is its highest current in this run, with {} over time.",
                in_amps(demand.rms_a)
            );
            todo = format!(
                "Choose one that saturates above {}, or enter the datasheet value.",
                in_amps(look_for_a)
            );
        }
        Kind::Bought {
            saturates_a: Some(most),
            ..
        } => {
            let share = demand.peak_a / most;
            verdict = if share > 1.0 {
                LoopVerdict::Bad
            } else if share > KNEE {
                LoopVerdict::Risky
            } else {
                LoopVerdict::Good
            };
            headline = match verdict {
                LoopVerdict::Bad => format!("{part} saturates"),
                LoopVerdict::Risky => format!("{part} is close to saturation"),
                _ => format!("{part} keeps its inductance"),
            };
            because = format!(
                "Its current goes up to {peak}, which is {:.0} % of its rating of {}.",
                share * 100.0,
                in_amps(most)
            );
            todo = if verdict == LoopVerdict::Good {
                String::new()
            } else {
                format!("Choose one that saturates above {}.", in_amps(look_for_a))
            };
        }
        Kind::Wound {
            core,
            material,
            turns,
        } => {
            winding = match turns {
                Some(n) => wind(&core, material, &demand, n, around),
                None => best_on(&core, material, &demand, around),
            };
            let smallest = choices.first().map(|w| {
                format!(
                    "{} with {} and a gap of {} mm is suitable.",
                    w.core,
                    turns_of(w.turns),
                    short(w.gap_mm)
                )
            });
            if let Some(w) = &winding {
                let warm = w.temp_c > around.air_c + 0.85 * (around.limit_c - around.air_c);
                let full = w.peak_t > w.limit_t;
                verdict = if demand.is_unsettled && w.verdict == LoopVerdict::Good {
                    LoopVerdict::Open
                } else {
                    w.verdict
                };
                headline = match (verdict, full) {
                    (LoopVerdict::Bad, true) if w.peak_t > w.limit_t / KNEE => {
                        format!("The core of {part} saturates")
                    }
                    (LoopVerdict::Bad, _) => {
                        format!("{part} reaches {}", warmth(w.temp_c))
                    }
                    (LoopVerdict::Risky, true) => {
                        format!("The core of {part} is close to saturation")
                    }
                    (LoopVerdict::Risky, false) => {
                        format!("{part} approaches its temperature limit")
                    }
                    (LoopVerdict::Open, _) => format!("{part} does not saturate"),
                    _ => format!("{part} does not saturate and keeps its margin"),
                };
                because = if demand.is_unsettled {
                    format!(
                        "At {peak} the flux is {:.0} mT, and the core saturates at {:.0} mT. Its current has not settled in this run, so its losses are not known.",
                        w.peak_t * 1e3,
                        w.limit_t * 1e3
                    )
                } else {
                    format!("At {peak} the flux is {:.0} mT, and the core saturates at {:.0} mT. It loses {} in the core and {} in the winding, and reaches {}.",
                        w.peak_t * 1e3,
                        w.limit_t * 1e3,
                        in_watts(w.core_w),
                        in_watts(w.winding_w),
                        warmth(w.temp_c)
                    )
                };
                todo = match verdict {
                    LoopVerdict::Good => String::new(),
                    LoopVerdict::Open => "Simulate for longer.".to_string(),
                    _ if full && !warm && turns.is_some() => {
                        "More turns with a longer gap lower the flux.".to_string()
                    }
                    _ => smallest.unwrap_or_default(),
                };
            } else {
                verdict = LoopVerdict::Bad;
                headline = format!("{} can't be wound to this inductance", core.name);
                because = turns.map_or_else(
                    || "Every number of turns needs an impractical gap.".to_string(),
                    |n| {
                        format!(
                            "With {} it gives less, or needs an impractical gap.",
                            turns_of(n)
                        )
                    },
                );
                todo = smallest.unwrap_or_default();
            }
            if demand.hertz > 0.0
                && !(material.known[0]..=material.known[1]).contains(&demand.hertz)
            {
                notes.push(format!(
                    "{} was measured from {:.0} to {:.0} kHz. The core loss at {} kHz is an extrapolation.",
                    material.name,
                    material.known[0] / 1e3,
                    material.known[1] / 1e3,
                    short(demand.hertz / 1e3)
                ));
            }
        }
    }
    let flux = winding.as_ref().map_or([Vec::new(), Vec::new()], |w| {
        let start = demand.cycle.first().map_or(0.0, |p| p.0);
        [
            demand.cycle.iter().map(|p| p.0 - start).collect(),
            demand
                .cycle
                .iter()
                .map(|p| p.1 * w.peak_t / demand.peak_a)
                .collect(),
        ]
    });
    CoreReport {
        part: part.to_string(),
        verdict,
        headline,
        because,
        todo,
        look_for_a,
        winding,
        flux,
        choices,
        notes,
        demand,
    }
}
