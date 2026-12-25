//! How often a circuit misses its limits when its parts are not what is printed on them, which
//! parts are to blame, and which of them are worth buying with a tighter tolerance.
//!
//! The runs are spread evenly over what the parts can be (Latin hypercube). A model with only the
//! terms that matter is fitted to them (orthogonal matching pursuit, stopped by leave-one-out
//! error), and its variance is split among the parts. Rare failures are not guessed from it: it
//! only says where to look, and simulations there, weighted by how likely those parts are, give the
//! odds (importance sampling). What was checked is in `docs/BOARD_PHYSICS.md`.

use serde::Serialize;
use std::f64::consts::PI;

use crate::analyses::{DeterministicRng, TolerancedPart};
use crate::copper::switching::LoopVerdict;

/// The tolerance is this many standard deviations, and nothing lies beyond it.
const EDGE: f64 = 3.0;
/// The share of the spread the model has to explain, tested on runs it has not seen, before it may
/// say where the failures are.
const TRUST: f64 = 0.9;
/// Failing more often than this is bad, and less often than the second is good.
const OFTEN: [f64; 2] = [0.01, 0.001];
/// Points the model is asked for when a tolerance changes.
const GUESSES: usize = 20_000;
/// Results that differ by less than this share are as good as equal to the simulator.
const NOISE: f64 = 2e-3;
/// From here on a share is said in percent.
const OFTEN_WORDS: f64 = 0.095;

/// Where the result has to be.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Limits {
    #[serde(serialize_with = "or_none")]
    pub low: f64,
    #[serde(serialize_with = "or_none")]
    pub high: f64,
}

/// A side without a limit is a number no result reaches.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn or_none<S: serde::Serializer>(v: &f64, to: S) -> Result<S::Ok, S::Error> {
    Some(*v).filter(|v| v.abs() < f64::MAX).serialize(to)
}

impl Limits {
    fn holds(&self, y: f64) -> bool {
        y >= self.low && y <= self.high
    }
}

/// How often it fails: the best guess, and between what it lies with 95 % confidence.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Odds {
    pub likely: f64,
    pub low: f64,
    pub high: f64,
    /// From runs near the limit instead of counting.
    pub is_searched: bool,
}

/// What one part adds to the spread.
#[derive(Debug, Clone, Serialize)]
pub struct Blame {
    pub reference: String,
    pub tolerance: f64,
    /// Of the variance, from 0 to 1, with what it does together with others.
    pub share: f64,
    /// How the result moves from one end of the tolerance to the other.
    pub swing: f64,
}

/// Parts with other tolerances, and what that would give.
#[derive(Debug, Clone, Serialize)]
pub struct Tighter {
    pub text: String,
    /// The tolerance of each as a fraction.
    pub parts: Vec<(String, f64)>,
    /// Estimates of the model. Trying it simulates it.
    pub fails: f64,
    pub sigma: f64,
    pub verdict: LoopVerdict,
}

#[derive(Debug, Clone, Serialize)]
pub struct Study {
    pub verdict: LoopVerdict,
    pub headline: String,
    pub because: String,
    pub todo: String,
    pub nominal: f64,
    pub limits: Limits,
    pub mean: f64,
    pub sigma: f64,
    /// The lowest and highest result with every part at an end of its tolerance, both simulated.
    pub worst: [f64; 2],
    pub odds: Odds,
    pub blame: Vec<Blame>,
    /// How much of the spread the model explains.
    pub explained: f64,
    pub fixes: Vec<Tighter>,
    /// These could be bought with a wider tolerance without it showing.
    pub idle: Vec<String>,
    /// The results spread as they would in production.
    pub samples: Vec<f64>,
    pub runs: usize,
    /// Runs without a result. They count as failures.
    pub unsolved: usize,
}

/// Runs circuits with every part at so many times its value. One answer for each, None if the
/// circuit could not be solved.
pub type Runner<'a> = dyn FnMut(&[Vec<f64>]) -> Result<Vec<Option<f64>>, String> + 'a;

fn count(n: usize) -> f64 {
    u32::try_from(n).map_or(f64::from(u32::MAX), f64::from)
}

/// Error of the normal distribution, to a few parts in 10⁷ (Abramowitz and Stegun 7.1.26 has 10⁻⁷).
fn below(z: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * z.abs() / 2_f64.sqrt());
    let poly = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let tail = 0.5 * poly * (-z * z / 2.0).exp();
    if z > 0.0 {
        1.0 - tail
    } else {
        tail
    }
}

/// The normal distribution around `middle` between the ends of the tolerance, at a share `u`.
fn bell(u: f64, middle: f64) -> f64 {
    let (from, to) = (below(-EDGE - middle), below(EDGE - middle));
    let want = from + u * (to - from);
    let (mut a, mut b) = (-EDGE, EDGE);
    for _ in 0..50 {
        let m = 0.5 * (a + b);
        if below(m - middle) < want {
            a = m;
        } else {
            b = m;
        }
    }
    0.5 * (a + b)
}

/// Mean of a power of the bell, for scaling the terms of the model.
fn moment(power: i32) -> f64 {
    let steps = 2000_u32;
    let (mut sum, mut all) = (0.0, 0.0);
    for i in 0..steps {
        let z = -EDGE + 2.0 * EDGE * (f64::from(i) + 0.5) / f64::from(steps);
        let w = (-z * z / 2.0).exp();
        all += w;
        sum += w * z.powi(power);
    }
    sum / all
}

/// Points spread evenly: along each part, every equal slice of the bell is used once.
fn even_points(n: usize, parts: usize, rng: &mut DeterministicRng) -> Vec<Vec<f64>> {
    let mut points = vec![vec![0.0; parts]; n];
    for k in 0..parts {
        let mut order: Vec<usize> = (0..n).collect();
        for i in (1..n).rev() {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let j = (rng.next_f64() * count(i + 1)) as usize;
            order.swap(i, j.min(i));
        }
        for (point, slot) in points.iter_mut().zip(order) {
            point[k] = bell((count(slot) + rng.next_f64()) / count(n), 0.0);
        }
    }
    points
}

/// A term of the model: a part, the square of a part, or two parts together.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Term {
    One(usize),
    Square(usize),
    Both(usize, usize),
}

impl Term {
    fn has(self, part: usize) -> bool {
        match self {
            Self::One(a) | Self::Square(a) => a == part,
            Self::Both(a, b) => a == part || b == part,
        }
    }
}

/// The result as a sum of terms, each with a mean of zero and a variance of one.
#[derive(Debug, Clone)]
struct Model {
    middle: f64,
    terms: Vec<(Term, f64)>,
    /// Second moment of a part, and the deviation of its square.
    scale: [f64; 2],
    explained: f64,
    /// What it is off by, as a deviation.
    rest: f64,
}

/// Solve a symmetric system, and give the inverse too. None if its terms are not independent.
fn inverse(mut a: Vec<Vec<f64>>) -> Option<Vec<Vec<f64>>> {
    let n = a.len();
    let mut inv: Vec<Vec<f64>> = (0..n)
        .map(|i| (0..n).map(|j| f64::from(u8::from(i == j))).collect())
        .collect();
    for i in 0..n {
        let p = (i..n).max_by(|&x, &y| a[x][i].abs().total_cmp(&a[y][i].abs()))?;
        if a[p][i].abs() < 1e-9 {
            return None;
        }
        a.swap(i, p);
        inv.swap(i, p);
        let d = a[i][i];
        for j in 0..n {
            a[i][j] /= d;
            inv[i][j] /= d;
        }
        for r in (0..n).filter(|&r| r != i) {
            let f = a[r][i];
            if f == 0.0 {
                continue;
            }
            for j in 0..n {
                a[r][j] -= f * a[i][j];
                inv[r][j] -= f * inv[i][j];
            }
        }
    }
    Some(inv)
}

impl Model {
    fn value(scale: [f64; 2], term: Term, z: &[f64]) -> f64 {
        let [square, wide] = scale;
        match term {
            Term::One(a) => z[a] / square.sqrt(),
            Term::Square(a) => (z[a] * z[a] - square) / wide,
            Term::Both(a, b) => z[a] * z[b] / square,
        }
    }

    fn at(&self, z: &[f64]) -> f64 {
        self.middle
            + self
                .terms
                .iter()
                .map(|(t, c)| c * Self::value(self.scale, *t, z))
                .sum::<f64>()
    }

    fn fit(points: &[Vec<f64>], y: &[f64]) -> Self {
        let n = y.len();
        let parts = points.first().map_or(0, Vec::len);
        let square = moment(2);
        let scale = [square, (moment(4) - square * square).sqrt()];
        let mean = y.iter().sum::<f64>() / count(n.max(1));
        let spread: f64 = y.iter().map(|v| (v - mean).powi(2)).sum();
        let mut best = Self {
            middle: mean,
            terms: Vec::new(),
            scale,
            explained: 0.0,
            rest: (spread / count(n.max(2) - 1)).sqrt(),
        };
        if n < 8 || spread <= 1e-24 * mean * mean {
            return best;
        }
        let column =
            |t: Term| -> Vec<f64> { points.iter().map(|z| Self::value(scale, t, z)).collect() };
        let mut open: Vec<(Term, Vec<f64>)> = (0..parts)
            .flat_map(|k| [Term::One(k), Term::Square(k)])
            .map(|t| (t, column(t)))
            .collect();
        let mut used: Vec<(Term, Vec<f64>)> = Vec::new();
        let mut left: Vec<f64> = y.iter().map(|v| v - mean).collect();
        let mut least = f64::INFINITY;
        let mut since = 0;
        while used.len() < n / 3 && !open.is_empty() && since < 4 {
            let fits = |c: &[f64]| -> f64 {
                let along: f64 = c.iter().zip(&left).map(|(a, b)| a * b).sum();
                along * along / c.iter().map(|a| a * a).sum::<f64>().max(1e-12)
            };
            let next = (0..open.len())
                .max_by(|&a, &b| fits(&open[a].1).total_cmp(&fits(&open[b].1)))
                .unwrap_or(0);
            let (term, col) = open.swap_remove(next);
            // Two parts that matter may matter more together.
            if let Term::One(k) = term {
                for (other, _) in &used {
                    if let Term::One(j) = *other {
                        open.push((Term::Both(j, k), column(Term::Both(j, k))));
                    }
                }
            }
            used.push((term, col));
            let m = used.len() + 1;
            let x = |i: usize, k: usize| if k == 0 { 1.0 } else { used[k - 1].1[i] };
            let normal = (0..m)
                .map(|a| {
                    (0..m)
                        .map(|b| (0..n).map(|i| x(i, a) * x(i, b)).sum())
                        .collect()
                })
                .collect();
            let Some(inv) = inverse(normal) else {
                used.pop();
                continue;
            };
            let along: Vec<f64> = (0..m)
                .map(|a| (0..n).map(|i| x(i, a) * y[i]).sum())
                .collect();
            let c: Vec<f64> = inv
                .iter()
                .map(|r| r.iter().zip(&along).map(|(p, q)| p * q).sum())
                .collect();
            let mut unseen = 0.0;
            for i in 0..n {
                let row: Vec<f64> = (0..m).map(|k| x(i, k)).collect();
                left[i] = y[i] - row.iter().zip(&c).map(|(p, q)| p * q).sum::<f64>();
                let pull: f64 = (0..m)
                    .map(|a| row[a] * (0..m).map(|b| inv[a][b] * row[b]).sum::<f64>())
                    .sum();
                // How far off it would be if this run had been left out.
                unseen += (left[i] / (1.0 - pull).max(1e-3)).powi(2);
            }
            // Something has to be gained, or noise is fitted.
            if unseen < least * 0.98 {
                least = unseen;
                since = 0;
                best.middle = c[0];
                best.terms = used
                    .iter()
                    .map(|u| u.0)
                    .zip(c[1..].iter().copied())
                    .collect();
                best.explained = (1.0 - unseen / spread).max(0.0);
                best.rest = (unseen / count(n)).sqrt();
            } else {
                since += 1;
            }
            if unseen < 1e-14 * spread {
                break;
            }
        }
        best
    }

    /// Every part at the end of its tolerance that brings the result furthest up or down.
    fn worst(&self, parts: usize, up: f64) -> Vec<f64> {
        let mut z: Vec<f64> = (0..parts)
            .map(|k| {
                let along: f64 = self
                    .terms
                    .iter()
                    .filter(|t| t.0 == Term::One(k))
                    .map(|t| t.1)
                    .sum();
                EDGE * if along * up < 0.0 { -1.0 } else { 1.0 }
            })
            .collect();
        for _ in 0..4 {
            for k in 0..parts {
                let mut tries = [-EDGE, 0.0, EDGE].map(|v| {
                    z[k] = v;
                    (self.at(&z) * up, v)
                });
                tries.sort_by(|a, b| b.0.total_cmp(&a.0));
                z[k] = tries[0].1;
            }
        }
        z
    }

    /// The likeliest parts with which the result passes a limit. None if it can't within the
    /// tolerances.
    fn likeliest_failure(&self, parts: usize, limit: f64, up: f64) -> Option<Vec<f64>> {
        let past = |z: &[f64]| (self.at(z) - limit) * up;
        let far = self.worst(parts, up);
        if past(&far) <= 0.0 {
            return None;
        }
        // From the middle towards the worst, to the limit. Then along it to where it is nearest.
        let mut z = vec![0.0; parts];
        for _ in 0..60 {
            let slope: Vec<f64> = (0..parts)
                .map(|k| {
                    let h = 1e-3;
                    let old = z[k];
                    z[k] = old + h;
                    let more = past(&z);
                    z[k] = old - h;
                    let less = past(&z);
                    z[k] = old;
                    (more - less) / (2.0 * h)
                })
                .collect();
            let steep: f64 = slope.iter().map(|s| s * s).sum();
            if steep < 1e-30 {
                break;
            }
            let along: f64 = slope.iter().zip(&z).map(|(s, v)| s * v).sum();
            let reach = (along - past(&z)) / steep;
            for (v, s) in z.iter_mut().zip(&slope) {
                *v = (0.4 * *v + 0.6 * reach * s).clamp(-EDGE, EDGE);
            }
        }
        // At the edge of a tolerance that search can stop short. The way to the worst never does.
        if past(&z).abs() > 0.05 * self.rest.max((limit - self.middle).abs() * 0.02) {
            let (mut a, mut b) = (0.0, 1.0);
            for _ in 0..50 {
                let m = 0.5 * (a + b);
                let there: Vec<f64> = far.iter().map(|v| v * m).collect();
                if past(&there) > 0.0 {
                    b = m;
                } else {
                    a = m;
                }
            }
            z = far.iter().map(|v| v * b).collect();
        }
        Some(z)
    }

    fn share(&self, part: usize) -> f64 {
        let whole = self.terms.iter().map(|t| t.1 * t.1).sum::<f64>() + self.rest.powi(2);
        let own: f64 = self
            .terms
            .iter()
            .filter(|t| t.0.has(part))
            .map(|t| t.1 * t.1)
            .sum();
        // An empty sum is −0.
        own.max(0.0) / whole.max(1e-300)
    }

    /// How often it fails and its deviation if each part varied so many times as much.
    fn guess(&self, points: &[(Vec<f64>, f64)], wider: &[f64], limits: Limits) -> (f64, f64) {
        let (mut fails, mut sum, mut squares) = (0_usize, 0.0, 0.0);
        let mut z = vec![0.0; wider.len()];
        for (point, noise) in points {
            for ((to, v), w) in z.iter_mut().zip(point).zip(wider) {
                *to = v * w;
            }
            let y = self.at(&z) + noise * self.rest;
            fails += usize::from(!limits.holds(y));
            sum += y - self.middle;
            squares += (y - self.middle).powi(2);
        }
        let n = count(points.len().max(1));
        (
            count(fails) / n,
            (squares / n - (sum / n).powi(2)).max(0.0).sqrt(),
        )
    }
}

/// Between what a chance lies with 95 % confidence after so many failures (Clopper and Pearson).
#[must_use]
pub fn counted(fails: usize, runs: usize) -> [f64; 2] {
    if runs == 0 {
        return [0.0, 1.0];
    }
    // The chance of at most `k` failures.
    let at_most = |k: usize, p: f64| -> f64 {
        let (n, mut log, mut sum) = (count(runs), 0.0, 0.0);
        for i in 0..=k {
            if i > 0 {
                log += ((n - count(i) + 1.0) / count(i)).ln();
            }
            sum += (log + count(i) * p.ln() + (n - count(i)) * (1.0 - p).ln()).exp();
        }
        sum
    };
    let find = |k: usize, want: f64| {
        let (mut a, mut b) = (1e-12, 1.0 - 1e-12);
        for _ in 0..60 {
            let m = 0.5 * (a + b);
            if at_most(k, m) > want {
                a = m;
            } else {
                b = m;
            }
        }
        0.5 * (a + b)
    };
    // With none or all of them failing, one side is certain and the other gets all of the doubt.
    let low = match fails {
        0 => 0.0,
        k if k == runs => 0.05_f64.powf(1.0 / count(runs)),
        k => find(k - 1, 0.975),
    };
    let high = match fails {
        k if k == runs => 1.0,
        0 => 1.0 - 0.05_f64.powf(1.0 / count(runs)),
        k => find(k, 0.025),
    };
    [low, high]
}

/// Tolerances a kind of part is sold with.
fn grades(reference: &str) -> &'static [f64] {
    match reference.chars().next().map(|c| c.to_ascii_uppercase()) {
        Some('C') => &[0.01, 0.02, 0.05, 0.10, 0.20],
        Some('L') => &[0.02, 0.05, 0.10, 0.20, 0.30],
        _ => &[0.001, 0.005, 0.01, 0.05, 0.10],
    }
}

fn percent(v: f64) -> String {
    let p = v * 100.0;
    if p >= 9.95 {
        format!("{p:.0} %")
    } else if p >= 0.0995 {
        let text = format!("{p:.1}");
        format!("{} %", text.trim_end_matches(".0"))
    } else {
        format!("{} %", format!("{p:.3}").trim_end_matches('0'))
    }
}

/// `1 in 400`, or a share if it is often.
fn in_words(p: f64) -> String {
    if p >= OFTEN_WORDS {
        return percent(p);
    }
    let n = 1.0 / p.max(1e-9);
    let step = 10_f64.powf(n.log10().floor() - 1.0).max(1.0);
    let n = (n / step).round() * step;
    let mut digits = format!("{n:.0}");
    let mut at = digits.len();
    while at > 3 {
        at -= 3;
        digits.insert(at, '\u{202f}');
    }
    format!("1 in {digits}")
}

fn verdict_of(p: f64) -> LoopVerdict {
    if p > OFTEN[0] {
        LoopVerdict::Bad
    } else if p > OFTEN[1] {
        LoopVerdict::Risky
    } else {
        LoopVerdict::Good
    }
}

fn names(all: &[&str]) -> String {
    match all {
        [] => String::new(),
        [one] => (*one).to_string(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// Parts spread around a point that fails, instead of around their values.
fn around(from: &[f64], n: usize, rng: &mut DeterministicRng) -> Vec<Vec<f64>> {
    let mut points = even_points(n, from.len(), rng);
    for p in &mut points {
        for (z, m) in p.iter_mut().zip(from).filter(|(_, m)| **m != 0.0) {
            *z = bell(below_within(*z), *m);
        }
    }
    points
}

/// How much likelier these parts are in production than when they are spread around a point.
fn weight(z: &[f64], from: &[f64]) -> f64 {
    let whole = below(EDGE) - below(-EDGE);
    z.iter()
        .zip(from)
        .filter(|(_, m)| **m != 0.0)
        .map(|(z, m)| {
            let here = below(EDGE - m) - below(-EDGE - m);
            (m * m / 2.0 - z * m).exp() * here / whole
        })
        .product()
}

/// A limit that can be missed: where it is, on which side, and the likeliest parts that miss it.
#[derive(Debug, Clone)]
struct Side {
    limit: f64,
    up: f64,
    from: Vec<f64>,
    /// How often it is missed if the model is right.
    guess: f64,
}

impl Side {
    fn is_missed(&self, y: f64) -> bool {
        (y - self.limit) * self.up > 0.0
    }

    fn all(model: &Model, limits: Limits, parts: usize, rng: &mut DeterministicRng) -> Vec<Self> {
        let mut found: Vec<Self> = [(limits.low, -1.0), (limits.high, 1.0)]
            .into_iter()
            .filter_map(|(limit, up)| {
                let mut from = model.likeliest_failure(parts, limit, up)?;
                // Moving parts that do nothing would only blur the answer.
                for (k, v) in from.iter_mut().enumerate() {
                    if model.share(k) < 1e-4 {
                        *v = 0.0;
                    }
                }
                let mut side = Self {
                    limit,
                    up,
                    from,
                    guess: 0.0,
                };
                side.guess = side.by_model(model, rng);
                Some(side)
            })
            .collect();
        // One that is a thousand times rarer than the other is not worth a run.
        let most = found.iter().map(|s| s.guess).fold(0.0, f64::max);
        found.retain(|s| s.guess >= 1e-3 * most);
        found
    }

    fn by_model(&self, model: &Model, rng: &mut DeterministicRng) -> f64 {
        let busy: Vec<usize> = (0..self.from.len())
            .filter(|&k| model.terms.iter().any(|t| t.0.has(k)))
            .collect();
        let mut z = vec![0.0; self.from.len()];
        let mut sum = 0.0;
        for _ in 0..GUESSES {
            for &k in &busy {
                z[k] = loop {
                    let v = bell_fast(rng) + self.from[k];
                    if v.abs() <= EDGE {
                        break v;
                    }
                };
            }
            if self.is_missed(model.at(&z)) {
                sum += weight(&z, &self.from);
            }
        }
        sum / count(GUESSES)
    }

    /// Runs near the limit correct what the model says: the chance, and what it may be off by.
    fn settle(&self, model: &Model, points: &[Vec<f64>], found: &[Option<f64>]) -> [f64; 2] {
        let n = count(points.len().max(2));
        let off: Vec<f64> = points
            .iter()
            .zip(found)
            .map(|(z, y)| {
                let real = y.map_or(true, |y| self.is_missed(y));
                let said = self.is_missed(model.at(z));
                (f64::from(u8::from(real)) - f64::from(u8::from(said))) * weight(z, &self.from)
            })
            .collect();
        let mean = off.iter().sum::<f64>() / n;
        let error = (off.iter().map(|w| (w - mean).powi(2)).sum::<f64>() / (n - 1.0) / n).sqrt();
        let p = (self.guess + mean).max(0.0);
        // So few runs know their own error badly, and even if all agree with the model there is
        // room for some that would not.
        [p, (2.5 * error).max(10.0 / n * p.max(self.guess))]
    }
}

/// The share of the bell below a point in it.
fn below_within(z: f64) -> f64 {
    ((below(z) - below(-EDGE)) / (below(EDGE) - below(-EDGE))).clamp(1e-9, 1.0 - 1e-9)
}

/// Find out how often a circuit misses its limits, with about so many runs. `limits` are asked for
/// once the result with every part at its value is known.
///
/// # Errors
/// If there is no part to vary, the circuit can't be solved with every part at its value, or the
/// runner gives up.
#[allow(clippy::too_many_lines)]
pub fn study(
    parts: &[TolerancedPart],
    limits: impl FnOnce(f64) -> Result<Limits, String>,
    runs: usize,
    seed: u64,
    run: &mut Runner,
) -> Result<Study, String> {
    if parts.is_empty() {
        return Err("No part with a value and a tolerance was found".into());
    }
    let d = parts.len();
    let mut simulate = |points: &[Vec<f64>]| -> Result<Vec<Option<f64>>, String> {
        let factors: Vec<Vec<f64>> = points
            .iter()
            .map(|z| {
                z.iter()
                    .zip(parts)
                    .map(|(z, p)| (1.0 + z * p.tolerance_frac / EDGE).max(1e-3))
                    .collect()
            })
            .collect();
        let found = run(&factors)?;
        Ok(found
            .into_iter()
            .map(|y| y.filter(|v| v.is_finite()))
            .collect())
    };
    let runs = runs.clamp(20, 2000);
    let nominal = simulate(&[vec![0.0; d]])?
        .first()
        .copied()
        .flatten()
        .ok_or("The circuit could not be solved with every part at its value")?;
    let limits = limits(nominal)?;
    let mut rng = DeterministicRng::new(seed);
    let first = (runs * 6 / 10).max(16);
    let mut points = even_points(first, d, &mut rng);
    let mut found = simulate(&points)?;
    let mut done = 1 + first;

    let solved = |points: &[Vec<f64>], found: &[Option<f64>]| -> (Vec<Vec<f64>>, Vec<f64>) {
        points
            .iter()
            .zip(found)
            .filter_map(|(z, y)| Some((z.clone(), (*y)?)))
            .unzip()
    };
    let (z, y) = solved(&points, &found);
    let mut model = Model::fit(&z, &y);

    let corners = [model.worst(d, -1.0), model.worst(d, 1.0)];
    let ends = simulate(&corners)?;
    done += 2;
    let seen = |pick: fn(f64, f64) -> f64, start: f64| {
        found
            .iter()
            .chain(&ends)
            .flatten()
            .copied()
            .fold(start, pick)
    };
    let worst = [seen(f64::min, nominal), seen(f64::max, nominal)];

    let fails = |found: &[Option<f64>]| {
        found
            .iter()
            .filter(|y| !y.is_some_and(|v| limits.holds(v)))
            .count()
    };
    let rest = runs.saturating_sub(done).max(8);
    let mut unsolved = found.iter().chain(&ends).filter(|y| y.is_none()).count();
    let is_known = model.explained >= TRUST;
    let guessed_rare = fails(&found) < 5;
    let mut sides = Vec::new();
    let odds = if is_known && guessed_rare && unsolved == 0 && limits.holds(nominal) {
        // First around where the model puts the failures. What is found there corrects it, and the
        // second round is around the better place.
        sides = Side::all(&model, limits, d, &mut rng);
        let (mut near, mut there) = solved(&points, &found);
        for side in &sides {
            let more = around(&side.from, (rest / 2 / sides.len()).max(6), &mut rng);
            let also = simulate(&more)?;
            done += more.len();
            unsolved += also.iter().filter(|y| y.is_none()).count();
            let (z, y) = solved(&more, &also);
            near.extend(z);
            there.extend(y);
        }
        if !sides.is_empty() {
            model = Model::fit(&near, &there);
            sides = Side::all(&model, limits, d, &mut rng);
        }
        let mut sum = Odds {
            likely: 0.0,
            low: 0.0,
            high: 0.0,
            is_searched: true,
        };
        for side in &sides {
            let more = around(&side.from, (rest / 2 / sides.len()).max(10), &mut rng);
            let also = simulate(&more)?;
            done += more.len();
            unsolved += also.iter().filter(|y| y.is_none()).count();
            let [p, doubt] = side.settle(&model, &more, &also);
            sum.likely += p;
            sum.low += (p - doubt).max(0.0);
            sum.high += p + doubt;
        }
        // Counting is never wrong about what is common.
        let [_, most] = counted(fails(&found), found.len());
        sum.high = sum.high.min(most.max(sum.likely));
        sum
    } else {
        let more = even_points(rest, d, &mut rng);
        let also = simulate(&more)?;
        done += rest;
        unsolved += also.iter().filter(|y| y.is_none()).count();
        points.extend(more);
        found.extend(also);
        let (z, y) = solved(&points, &found);
        model = Model::fit(&z, &y);
        let (k, n) = (fails(&found), found.len());
        let [low, high] = counted(k, n);
        Odds {
            likely: count(k) / count(n),
            low,
            high,
            is_searched: false,
        }
    };

    let (_, y) = solved(&points, &found);
    let mean = y.iter().sum::<f64>() / count(y.len().max(1));
    let sigma =
        (y.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / count(y.len().max(2) - 1)).sqrt();

    let mut blame: Vec<Blame> = (0..d)
        .map(|k| {
            let mut z = vec![0.0; d];
            z[k] = EDGE;
            let up = model.at(&z);
            z[k] = -EDGE;
            Blame {
                reference: parts[k].reference.clone(),
                tolerance: parts[k].tolerance_frac,
                share: model.share(k),
                swing: up - model.at(&z),
            }
        })
        .collect();
    blame.sort_by(|a, b| b.share.total_cmp(&a.share));

    let is_spread = sigma > 1e-9 * nominal.abs().max(1e-12);
    // The simulator's own accuracy, far from any limit.
    let is_noise = is_spread
        && model.explained < 0.5
        && sigma < NOISE * nominal.abs()
        && fails(&found) == 0
        && (mean - limits.low).min(limits.high - mean) > 10.0 * sigma;
    let fixes = if is_spread && model.explained >= 0.5 && odds.likely > OFTEN[1] {
        tighten(&model, parts, &blame, limits, &mut rng)
    } else {
        Vec::new()
    };
    if is_noise || !is_spread {
        blame.clear();
    }
    let idle = if is_spread && model.explained >= TRUST {
        let quiet = |b: &&Blame| b.share < 1e-4;
        let least = |b: &&Blame| {
            grades(&b.reference)
                .last()
                .is_some_and(|g| b.tolerance < *g)
        };
        blame
            .iter()
            .filter(quiet)
            .filter(least)
            .map(|b| b.reference.clone())
            .collect()
    } else {
        Vec::new()
    };

    let runs = done;
    let counted_all = found.len();
    let k = fails(&found);
    let verdict = if !limits.holds(nominal) {
        LoopVerdict::Bad
    } else if (!is_spread || is_noise) && unsolved == 0 {
        LoopVerdict::Good
    } else if odds.low > OFTEN[0] || odds.likely > OFTEN[0] {
        LoopVerdict::Bad
    } else if odds.likely > OFTEN[1] {
        LoopVerdict::Risky
    } else if odds.high > OFTEN[0] {
        LoopVerdict::Open
    } else {
        LoopVerdict::Good
    };
    let headline = if !limits.holds(nominal) {
        "It misses the limits even with perfect parts".to_string()
    } else if odds.likely <= 0.0 && sides.is_empty() && odds.is_searched {
        "No board fails".to_string()
    } else if (verdict == LoopVerdict::Open || !is_spread || is_noise) && k == 0 {
        format!("All {counted_all} runs pass")
    } else if odds.likely < 1e-7 {
        "Next to no board fails".to_string()
    } else {
        let many = if odds.likely >= OFTEN_WORDS {
            "fail"
        } else {
            "fails"
        };
        format!("About {} {many}", in_words(odds.likely))
    };
    let ways = if !is_spread {
        String::new()
    } else if is_noise {
        "The results are the same to within the accuracy of the simulation, and far from the limits.".to_string()
    } else if odds.is_searched && sides.is_empty() {
        "Even with every part at the bad end of its tolerance it stays within the limits."
            .to_string()
    } else if odds.is_searched {
        format!(
            "At most {}, with 95 % confidence, from runs with the parts that bring it closest to the limits.",
            in_words(odds.high)
        )
    } else if k == 0 {
        format!(
            "That still allows up to {} to fail, with 95 % confidence.",
            in_words(odds.high)
        )
    } else {
        format!(
            "{k} of {counted_all} runs failed, so between {} and {} do, with 95 % confidence.",
            percent(odds.low),
            percent(odds.high)
        )
    };
    let top: Vec<&str> = {
        let mut sum = 0.0;
        blame
            .iter()
            .take_while(|b| {
                let more = sum < 0.8 && b.share > 0.02;
                sum += b.share;
                more
            })
            .take(4)
            .map(|b| b.reference.as_str())
            .collect()
    };
    let who = if !is_spread {
        "The parts make no difference to this result.".to_string()
    } else if is_noise {
        String::new()
    } else if top.is_empty() || model.explained < 0.5 {
        "No single part is to blame for the spread.".to_string()
    } else {
        let sum: f64 = blame.iter().take(top.len()).map(|b| b.share).sum();
        format!(
            "{:.0} % of the spread comes from {}.",
            (sum * 100.0).min(100.0),
            names(&top)
        )
    };
    let todo = match verdict {
        LoopVerdict::Open => "Take more runs to be surer.".to_string(),
        LoopVerdict::Good => String::new(),
        _ if !limits.holds(nominal) => "Change the values first. Tolerances come after that.".to_string(),
        _ => fixes.iter().find(|f| f.verdict == LoopVerdict::Good).map_or_else(
            || {
                if model.explained < 0.5 {
                    String::new()
                } else {
                    "Tighter parts alone are not enough. Move the value away from the limit, or widen the limits.".to_string()
                }
            },
            |f| format!("{} would do.", f.text),
        ),
    };
    Ok(Study {
        verdict,
        headline,
        because: format!("{ways} {who}").trim().to_string(),
        todo,
        nominal,
        limits,
        mean,
        sigma,
        worst,
        odds,
        blame,
        explained: model.explained,
        fixes,
        idle,
        samples: y,
        runs,
        unsolved,
    })
}

/// Tighter tolerances that help, the cheapest first: one step better for one part after the other,
/// always the one that helps most.
fn tighten(
    model: &Model,
    parts: &[TolerancedPart],
    blame: &[Blame],
    limits: Limits,
    rng: &mut DeterministicRng,
) -> Vec<Tighter> {
    let points: Vec<(Vec<f64>, f64)> = (0..GUESSES)
        .map(|_| {
            let z = parts.iter().map(|_| bell_fast(rng)).collect();
            (z, bell_fast(rng))
        })
        .collect();
    let mut wider = vec![1.0; parts.len()];
    let (mut fails, mut sigma) = model.guess(&points, &wider, limits);
    let able: Vec<usize> = blame
        .iter()
        .filter(|b| b.share > 0.01)
        .take(8)
        .filter_map(|b| parts.iter().position(|p| p.reference == b.reference))
        .collect();
    let mut out: Vec<Tighter> = Vec::new();
    for _ in 0..10 {
        let step = able
            .iter()
            .filter_map(|&k| {
                let now = parts[k].tolerance_frac * wider[k];
                let next = grades(&parts[k].reference)
                    .iter()
                    .rev()
                    .find(|g| **g < now * 0.95)?;
                let mut other = wider.clone();
                other[k] = next / parts[k].tolerance_frac;
                let (p, s) = model.guess(&points, &other, limits);
                Some((other, p, s))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)));
        let Some((next, p, s)) = step else { break };
        if p >= fails && s > 0.97 * sigma {
            break;
        }
        (wider, fails, sigma) = (next, p, s);
        let changed: Vec<(String, f64)> = parts
            .iter()
            .zip(&wider)
            .filter(|(_, w)| **w < 1.0)
            .map(|(p, w)| (p.reference.clone(), p.tolerance_frac * w))
            .collect();
        out.push(Tighter {
            text: describe(&changed),
            parts: changed,
            fails,
            sigma,
            verdict: verdict_of(fails),
        });
        if fails <= OFTEN[1] / 2.0 {
            break;
        }
    }
    // The way there does not matter much, its end and what is close to it do.
    let keep = out.len().saturating_sub(3);
    out.drain(..keep);
    out.reverse();
    out
}

/// `R1 and R2 at 0.1 %, C3 at 5 %`
fn describe(parts: &[(String, f64)]) -> String {
    let mut groups: Vec<(f64, Vec<&str>)> = Vec::new();
    for (name, t) in parts {
        match groups.iter_mut().find(|g| (g.0 - t).abs() < 1e-9) {
            Some(g) => g.1.push(name),
            None => groups.push((*t, vec![name])),
        }
    }
    groups
        .iter()
        .map(|(t, who)| format!("{} at {}", names(who), percent(*t)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A part from production, quickly.
fn bell_fast(rng: &mut DeterministicRng) -> f64 {
    loop {
        let z = (-2.0 * rng.next_f64().ln()).sqrt() * (2.0 * PI * rng.next_f64()).cos();
        if z.abs() <= EDGE {
            return z;
        }
    }
}
