//! Pure `f64` DSP, standard waveform measurements, `.meas` evaluator with visual trigger pins,
//! Radix-2 FFT (THD/SFDR/SNR/ENOB), SMPS/Bode/PDN/Diff-Pair/UART/TDR/WAV/Scope-CSV analyzers,
//! and Manufacturing Yield / `Cp`/`Cpk` statistics.

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::signal::{compute_safe_y_bounds, resample_uniform};

#[derive(Debug, Error)]
pub enum DspError {
    #[error("insufficient samples for analysis (need at least {0})")]
    InsufficientSamples(usize),
    #[error("invalid `.meas` statement: {0}")]
    InvalidMeas(String),
    #[error("malformed WAV/CSV data: {0}")]
    MalformedMedia(String),
}

/// Core time-domain waveform measurements (`FR-DSP-02`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WaveformMeasurements {
    pub min: f64,
    pub max: f64,
    pub vpp: f64,
    pub mean: f64,
    pub rms: f64,
    pub freq_hz: Option<f64>,
    pub duty_cycle: Option<f64>,
    pub rise_time_s: Option<f64>,
    pub fall_time_s: Option<f64>,
    pub overshoot_pct: Option<f64>,
}

/// Compute comprehensive `f64` measurements over a `(t, y)` waveform slice.
pub fn measure_waveform(t: &[f64], y: &[f64]) -> Result<WaveformMeasurements, DspError> {
    let n = t.len().min(y.len());
    if n < 2 {
        return Err(DspError::InsufficientSamples(2));
    }
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut area = 0.0;
    let mut sq_area = 0.0;
    let mut total_dt = 0.0;

    for i in 0..n {
        let v = y[i];
        if v.is_finite() {
            if v < min {
                min = v;
            }
            if v > max {
                max = v;
            }
        }
        if i + 1 < n && y[i].is_finite() && y[i + 1].is_finite() {
            let dt = (t[i + 1] - t[i]).max(0.0);
            area += 0.5 * (y[i] + y[i + 1]) * dt;
            sq_area += (y[i] * y[i] + y[i] * y[i + 1] + y[i + 1] * y[i + 1]) / 3.0 * dt;
            total_dt += dt;
        }
    }
    if !min.is_finite() || !max.is_finite() {
        return Err(DspError::InsufficientSamples(2));
    }
    let vpp = max - min;
    let mean = if total_dt > 0.0 {
        area / total_dt
    } else {
        y[0]
    };
    let rms = if total_dt > 0.0 {
        (sq_area / total_dt).max(0.0).sqrt()
    } else {
        y[0].abs()
    };

    let (t, y) = (&t[..n], &y[..n]);
    let mut m = WaveformMeasurements {
        min,
        max,
        vpp,
        mean,
        rms,
        freq_hz: None,
        duty_cycle: None,
        rise_time_s: None,
        fall_time_s: None,
        overshoot_pct: None,
    };
    // A flat line has no edges, only rounding.
    if vpp < 1e-12 || vpp <= 1e-9 * min.abs().max(max.abs()) {
        return Ok(m);
    }

    let edges = find_edges(t, y, min + 0.1 * vpp, min + 0.9 * vpp);
    let first = |rising| edges.iter().find(|e| e.rising == rising);
    m.rise_time_s = first(true).map(|e| e.end - e.start);
    m.fall_time_s = first(false).map(|e| e.end - e.start);

    let cycles = find_edges(t, y, min + 0.4 * vpp, min + 0.6 * vpp);
    let first_rise = cycles.iter().position(|e| e.rising);
    let last_rise = cycles.iter().rposition(|e| e.rising);
    if let (Some(a), Some(b)) = (first_rise, last_rise) {
        let span = cycles[b].middle() - cycles[a].middle();
        if span > 0.0 {
            // Edges alternate, so every second one rises.
            m.freq_hz = u32::try_from((b - a) / 2).ok().map(|c| f64::from(c) / span);
            let high: f64 = cycles[a..b]
                .chunks_exact(2)
                .map(|pair| pair[1].middle() - pair[0].middle())
                .sum();
            m.duty_cycle = Some((high / span).clamp(0.0, 1.0));
        }
    }
    m.overshoot_pct = overshoot_pct(t, y, &m);
    Ok(m)
}

/// How far a step goes beyond the level it settles to, in percent of the step. `None` unless the
/// last quarter stays near one level, so a steady sine has none.
fn overshoot_pct(t: &[f64], y: &[f64], m: &WaveformMeasurements) -> Option<f64> {
    let (start, end) = (*t.first()?, *t.last()?);
    let tail = t.partition_point(|&x| x < end - (end - start) / 4.0);
    let (t_tail, y_tail) = (t.get(tail..)?, y.get(tail..)?);
    let lo = y_tail.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = y_tail.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = end - t_tail.first()?;
    if hi - lo >= 0.25 * m.vpp || span <= 0.0 {
        return None;
    }
    let area: f64 = t_tail
        .windows(2)
        .zip(y_tail.windows(2))
        .map(|(t, y)| 0.5 * (y[0] + y[1]) * (t[1] - t[0]))
        .sum();
    let settled = area / span;
    let step = (settled - y[0]).abs();
    let beyond = if settled >= y[0] {
        m.max - settled
    } else {
        settled - m.min
    };
    (step > 0.2 * m.vpp && beyond > 0.0).then_some(100.0 * beyond / step)
}

/// One full swing between two levels: when it left one and when it reached the other.
struct Edge {
    rising: bool,
    start: f64,
    end: f64,
}

impl Edge {
    fn middle(&self) -> f64 {
        self.start + (self.end - self.start) / 2.0
    }
}

/// Each time a signal goes all the way from below `low` to above `high`, or back. Noise that stays
/// between the two is not an edge.
fn find_edges(t: &[f64], y: &[f64], low: f64, high: f64) -> Vec<Edge> {
    let mut edges = Vec::new();
    let mut above: Option<bool> = None;
    let mut left = f64::NAN;
    for i in 0..y.len() {
        let crossing =
            |level: f64| t[i - 1] + (level - y[i - 1]) / (y[i] - y[i - 1]) * (t[i] - t[i - 1]);
        if i > 0 {
            if above == Some(false) && y[i - 1] <= low && y[i] > low {
                left = crossing(low);
            } else if above == Some(true) && y[i - 1] >= high && y[i] < high {
                left = crossing(high);
            }
        }
        let now = if y[i] >= high {
            true
        } else if y[i] <= low {
            false
        } else {
            continue;
        };
        if above == Some(!now) {
            edges.push(Edge {
                rising: now,
                start: left,
                end: crossing(if now { high } else { low }),
            });
        }
        above = Some(now);
    }
    edges
}

/// Spectral window functions for FFT (`FR-DSP-03`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowKind {
    Rectangular,
    Hann,
    BlackmanHarris,
    FlatTop,
}

/// Complete FFT spectrum & audio/ADC linearity metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FftResult {
    pub freqs_hz: Vec<f64>,
    pub mag_db: Vec<f64>,
    pub fundamental_hz: f64,
    pub fundamental_db: f64,
    /// Harmonics `(order, freq_hz, dbc)` for orders 2..=5.
    pub harmonics_dbc: Vec<(usize, f64, f64)>,
    pub thd_pct: f64,
    pub sfdr_db: f64,
    pub snr_db: f64,
    pub enob: f64,
    /// How many whole cycles were analysed, or `None` if the signal does not repeat within the
    /// recording. Without whole cycles the level of each line, and so THD, is only approximate.
    pub cycles: Option<u32>,
    /// The window applied. Fewer cycles than the requested one can separate means a narrower one.
    pub window: WindowKind,
}

impl WindowKind {
    /// How many bins a pure tone spreads to on each side when the record holds whole cycles.
    const fn spread_bins(self) -> usize {
        match self {
            Self::Rectangular => 0,
            Self::Hann => 1,
            Self::BlackmanHarris => 3,
            Self::FlatTop => 4,
        }
    }

    /// The widest window no wider than `self` whose lines stay apart at `cycles` per record.
    const fn that_separates(self, cycles: usize) -> Self {
        if cycles > self.spread_bins() {
            self
        } else if cycles > Self::Hann.spread_bins() {
            Self::Hann
        } else {
            Self::Rectangular
        }
    }
}

/// `y` at time `at` on a rising time axis, by straight lines between samples.
fn sample_at(t: &[f64], y: &[f64], at: f64) -> f64 {
    let hi = t.partition_point(|&v| v < at).clamp(1, t.len() - 1);
    let (t0, t1) = (t[hi - 1], t[hi]);
    if t1 <= t0 {
        return y[hi];
    }
    let f = ((at - t0) / (t1 - t0)).clamp(0.0, 1.0);
    y[hi - 1] + f * (y[hi] - y[hi - 1])
}

/// The time after which the end of the record repeats, near `guess` or a small multiple of it (the
/// strongest line need not be the lowest one). `None` if nothing in the record repeats.
fn repeat_period(t: &[f64], y: &[f64], guess: f64) -> Option<f64> {
    const POINTS: u32 = 192;
    /// Mismatch between two cycles, as a share of the signal's own power, still called a repeat.
    const SAME: f64 = 0.02;
    let (first, last) = (t[0], t[t.len() - 1]);
    let span = last - first;
    // Compare the last `width` of the record with itself `shift` earlier.
    let mismatch = |shift: f64, width: f64| {
        let width = width.min(span - shift);
        let (mut diff, mut sum, mut sq) = (0.0, 0.0, 0.0);
        for i in 0..POINTS {
            let at = last - width * (f64::from(i) + 0.5) / f64::from(POINTS);
            let a = sample_at(t, y, at);
            diff += (a - sample_at(t, y, at - shift)).powi(2);
            sum += a;
            sq += a * a;
        }
        let power = sq - sum * sum / f64::from(POINTS);
        if power > 0.0 {
            diff / (2.0 * power)
        } else {
            f64::INFINITY
        }
    };
    let best_near = |centre: f64, reach: f64, width: f64| {
        let (mut best, mut reach) = (centre, reach);
        let mut score = mismatch(best, width);
        while reach > centre * 1e-7 {
            let around = best;
            for i in -8_i32..=8 {
                let shift = around + reach * f64::from(i) / 8.0;
                if shift > 0.0 && shift < span * 0.75 {
                    let s = mismatch(shift, width);
                    if s < score {
                        (best, score) = (shift, s);
                    }
                }
            }
            reach *= 0.2;
        }
        (best, score)
    };

    for multiple in 1_u32..=4 {
        let rough = guess * f64::from(multiple);
        if rough * 0.8 > span * 0.7 {
            break;
        }
        // A short record places its strongest line only to within one bin.
        let reach = (rough * rough / span).min(rough * 0.3) / f64::from(multiple);
        let (mut period, score) = best_near(rough, reach.max(rough * 0.02), rough);
        if score > SAME {
            continue;
        }
        // Comparing cycles further apart pins the period down in proportion.
        let mut apart = 2.0;
        while period * (apart + 1.0) <= span {
            let (shift, score) = best_near(period * apart, period * 0.05, period);
            if score > SAME {
                break;
            }
            period = shift / apart;
            apart *= 2.0;
        }
        return Some(period);
    }
    None
}

/// Spectrum of a possibly variable-timestep `(t, y)` waveform, resampled uniformly onto `fft_size`
/// points (rounded up to a power of two).
///
/// If the signal repeats, exactly as many whole cycles as fit are analysed. Every harmonic then falls
/// on its own bin, so its level is right however long the recording happened to be.
pub fn compute_fft(
    t: &[f64],
    y: &[f64],
    fft_size: usize,
    window: WindowKind,
) -> Result<FftResult, DspError> {
    let n_in = t.len().min(y.len());
    if n_in < 8 {
        return Err(DspError::InsufficientSamples(8));
    }
    let n = fft_size.max(16).next_power_of_two();
    let (t, y) = (&t[..n_in], &y[..n_in]);
    let (ut, uy) = resample_uniform(t, y, n);
    let span = ut[n - 1] - ut[0];
    if span <= 0.0 {
        return Err(DspError::InsufficientSamples(8));
    }
    let nf = u32::try_from(n).map_or(1.0, f64::from);
    let rough = spectrum_lines(&uy, WindowKind::Hann);
    let rough_hz = strongest_line(&rough) * (nf - 1.0) / (nf * span);

    // Sixteen points per cycle keep the fifth harmonic below the highest frequency shown.
    let whole = repeat_period(t, y, 1.0 / rough_hz).and_then(|period| {
        let cycles = (span / period + 1e-3).floor().min((nf / 16.0).floor());
        (cycles >= 1.0).then(|| (cycles, (cycles * period).min(span)))
    });
    let Some((cycles, length)) = whole else {
        let mags = spectrum_lines(&uy, window);
        let bin_hz = (nf - 1.0) / (nf * span);
        let fund_bin = nearest_count(strongest_line(&mags)) as usize;
        return Ok(describe_lines(&mags, fund_bin, bin_hz, window, None));
    };
    let start = t[n_in - 1] - length;
    let ys: Vec<f64> = (0..u32::try_from(n).unwrap_or(u32::MAX))
        .map(|i| sample_at(t, y, start + length * f64::from(i) / nf))
        .collect();
    let cycles = nearest_count(cycles);
    let used = window.that_separates(cycles as usize);
    let mags = spectrum_lines(&ys, used);
    let fund_bin = nearest_count(strongest_line(&mags)) as usize;
    Ok(describe_lines(
        &mags,
        fund_bin,
        1.0 / length,
        used,
        Some(cycles),
    ))
}

/// `v` as a whole number. Used for bins and cycles, which are far below the limit.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn nearest_count(v: f64) -> u32 {
    v.round() as u32
}

/// Amplitude of each spectral line below the Nyquist frequency, without the average.
fn spectrum_lines(y: &[f64], window: WindowKind) -> Vec<f64> {
    let n = y.len();
    let nf = u32::try_from(n).map_or(1.0, f64::from);
    let mean = y.iter().sum::<f64>() / nf;
    let mut re = vec![0.0; n];
    let mut im = vec![0.0; n];
    let mut win_sum = 0.0;
    for i in 0..n {
        let p = 2.0 * PI * u32::try_from(i).map_or(0.0, f64::from) / nf;
        let w = match window {
            WindowKind::Rectangular => 1.0,
            WindowKind::Hann => 0.5 * (1.0 - p.cos()),
            WindowKind::BlackmanHarris => {
                0.35875 - 0.48829 * p.cos() + 0.14128 * (2.0 * p).cos() - 0.01168 * (3.0 * p).cos()
            }
            WindowKind::FlatTop => {
                0.215_578_95 - 0.416_631_58 * p.cos() + 0.277_263_158 * (2.0 * p).cos()
                    - 0.083_578_947 * (3.0 * p).cos()
                    + 0.006_947_368 * (4.0 * p).cos()
            }
        };
        re[i] = (y[i] - mean) * w;
        win_sum += w;
    }
    fft_in_place(&mut re, &mut im);
    let scale = if win_sum > 0.0 {
        2.0 / win_sum
    } else {
        2.0 / nf
    };
    (0..n / 2).map(|k| re[k].hypot(im[k]) * scale).collect()
}

/// Bin of the strongest line, placed between bins by its neighbours. Skips the average in bin 0.
fn strongest_line(mags: &[f64]) -> f64 {
    let mut top = 1;
    for k in 2..mags.len() {
        if mags[k] > mags[top] {
            top = k;
        }
    }
    let at = u32::try_from(top).map_or(1.0, f64::from);
    if top < 2 || top + 1 >= mags.len() {
        return at;
    }
    let log = |k: usize| mags[k].max(1e-300).ln();
    let (l, c, r) = (log(top - 1), log(top), log(top + 1));
    let bend = l - 2.0 * c + r;
    if bend < 0.0 {
        at + (0.5 * (l - r) / bend).clamp(-0.5, 0.5)
    } else {
        at
    }
}

fn describe_lines(
    mags: &[f64],
    fund_bin: usize,
    bin_hz: f64,
    window: WindowKind,
    cycles: Option<u32>,
) -> FftResult {
    let half = mags.len();
    let freqs_hz: Vec<f64> = (0..half)
        .map(|k| u32::try_from(k).map_or(0.0, f64::from) * bin_hz)
        .collect();
    let mag_db: Vec<f64> = mags
        .iter()
        .map(|&m| if m > 1e-15 { 20.0 * m.log10() } else { -300.0 })
        .collect();
    let fund_mag = mags[fund_bin].max(1e-15);

    // Whole cycles put every harmonic exactly on a bin. Otherwise look one to each side, but never so
    // far that the fundamental's own skirt is taken for its harmonic.
    let search = usize::from(cycles.is_none() && fund_bin > 4);
    let guard_bins = match (cycles, window) {
        (Some(_), w) => w.spread_bins(),
        (None, WindowKind::Rectangular) => 2,
        (None, WindowKind::Hann) => 3,
        (None, WindowKind::BlackmanHarris) => 4,
        (None, WindowKind::FlatTop) => 5,
    };
    let mut harmonics_dbc = Vec::new();
    let mut harm_pow = 0.0;
    for order in 2..=5 {
        let bin = fund_bin * order;
        if bin < half {
            let peak = mags[bin - search..=(bin + search).min(half - 1)]
                .iter()
                .fold(0.0_f64, |acc, &m| acc.max(m));
            let dbc = if peak > 1e-15 {
                20.0 * (peak / fund_mag).log10()
            } else {
                -200.0
            };
            harm_pow += peak * peak;
            harmonics_dbc.push((order, freqs_hz[bin], dbc));
        }
    }
    let thd_pct = (harm_pow.sqrt() / fund_mag) * 100.0;

    let mut max_spur = 1e-15_f64;
    let mut noise_pow = 0.0;
    for (k, &m) in mags.iter().enumerate().skip(1) {
        if k.abs_diff(fund_bin) <= guard_bins {
            continue;
        }
        max_spur = max_spur.max(m);
        if !(2..=5).any(|o| k.abs_diff(fund_bin * o) <= guard_bins.max(search)) {
            noise_pow += m * m;
        }
    }
    let sfdr_db = 20.0 * (fund_mag / max_spur).log10();
    let ratio_db = |rest: f64| {
        if rest > 1e-30 {
            10.0 * ((fund_mag * fund_mag) / rest).log10()
        } else {
            160.0
        }
    };
    FftResult {
        fundamental_hz: freqs_hz[fund_bin],
        fundamental_db: mag_db[fund_bin],
        freqs_hz,
        mag_db,
        harmonics_dbc,
        thd_pct,
        sfdr_db,
        snr_db: ratio_db(noise_pow),
        enob: ((ratio_db(noise_pow + harm_pow) - 1.76) / 6.02).clamp(0.0, 24.0),
        cycles,
        window,
    }
}

fn fft_in_place(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0_usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * PI / u32::try_from(len).map_or(2.0, f64::from);
        let (wlen_re, wlen_im) = (ang.cos(), ang.sin());
        for i in (0..n).step_by(len) {
            let (mut w_re, mut w_im) = (1.0, 0.0);
            for k in 0..(len / 2) {
                let u_re = re[i + k];
                let u_im = im[i + k];
                let v_re = re[i + k + len / 2] * w_re - im[i + k + len / 2] * w_im;
                let v_im = re[i + k + len / 2] * w_im + im[i + k + len / 2] * w_re;
                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + len / 2] = u_re - v_re;
                im[i + k + len / 2] = u_im - v_im;
                let next_re = w_re * wlen_re - w_im * wlen_im;
                w_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
            }
        }
        len <<= 1;
    }
}

/// Visual trigger/target pin returned by `.meas` evaluation so Probium Scope draws exact pins.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeasResult {
    pub name: String,
    pub value: Option<f64>,
    pub trig_point: Option<(f64, f64)>,
    pub targ_point: Option<(f64, f64)>,
    pub diagnostic: Option<String>,
}

/// Edge trigger/target specification for `.meas TRIG ... TARG ...`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MeasEdgeSpec {
    pub value: f64,
    pub rising: bool,
    pub nth: usize,
}

/// Evaluate a SPICE `.meas TRAN <name> TRIG ... TARG ...` statement against `(t, y)` data.
#[must_use]
pub fn evaluate_meas_trig_targ(
    name: &str,
    t: &[f64],
    y: &[f64],
    trig_spec: MeasEdgeSpec,
    targ_spec: MeasEdgeSpec,
) -> MeasResult {
    let n = t.len().min(y.len());
    let bounds = compute_safe_y_bounds(&y[..n], false);
    let trig = find_nth_crossing(
        &t[..n],
        &y[..n],
        trig_spec.value,
        trig_spec.rising,
        trig_spec.nth.max(1),
    );
    let targ = find_nth_crossing(
        &t[..n],
        &y[..n],
        targ_spec.value,
        targ_spec.rising,
        targ_spec.nth.max(1),
    );

    match (trig, targ) {
        (Some(tp), Some(gp)) => MeasResult {
            name: name.to_string(),
            value: Some(gp.0 - tp.0),
            trig_point: Some(tp),
            targ_point: Some(gp),
            diagnostic: None,
        },
        (None, _) => MeasResult {
            name: name.to_string(),
            value: None,
            trig_point: None,
            targ_point: targ,
            diagnostic: Some(format!(
                "TRIG VAL={:.4} never crossed (signal range: {:.4} .. {:.4})",
                trig_spec.value, bounds.min, bounds.max
            )),
        },
        (Some(tp), None) => MeasResult {
            name: name.to_string(),
            value: None,
            trig_point: Some(tp),
            targ_point: None,
            diagnostic: Some(format!(
                "TARG VAL={:.4} never crossed (signal range: {:.4} .. {:.4})",
                targ_spec.value, bounds.min, bounds.max
            )),
        },
    }
}

fn find_nth_crossing(
    t: &[f64],
    y: &[f64],
    val: f64,
    rising: bool,
    nth: usize,
) -> Option<(f64, f64)> {
    let mut count = 0_usize;
    for i in 0..(t.len().min(y.len()).saturating_sub(1)) {
        let hit = if rising {
            y[i] < val && y[i + 1] >= val
        } else {
            y[i] > val && y[i + 1] <= val
        };
        if hit {
            count += 1;
            if count == nth {
                let frac = (val - y[i]) / (y[i + 1] - y[i]);
                let tc = t[i] + frac * (t[i + 1] - t[i]);
                return Some((tc, val));
            }
        }
    }
    None
}

/// Bode stability metrics (`FR-DSP-03`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BodeStability {
    pub cutoff_minus_3db_hz: Option<f64>,
    pub gain_crossover_hz: Option<f64>,
    pub phase_margin_deg: Option<f64>,
    pub phase_crossover_hz: Option<f64>,
    pub gain_margin_db: Option<f64>,
}

/// Extract `-3 dB` bandwidth, `0 dB` crossover / Phase Margin, and `−180°` crossover / Gain Margin.
#[must_use]
pub fn analyze_bode_stability(
    freqs_hz: &[f64],
    mag_db: &[f64],
    phase_deg: &[f64],
) -> BodeStability {
    let n = freqs_hz.len().min(mag_db.len()).min(phase_deg.len());
    if n < 2 {
        return BodeStability {
            cutoff_minus_3db_hz: None,
            gain_crossover_hz: None,
            phase_margin_deg: None,
            phase_crossover_hz: None,
            gain_margin_db: None,
        };
    }

    // Reference passband gain: peak magnitude for band-pass/high-pass, or low-freq gain for low-pass
    let (peak_idx, peak_db) =
        mag_db[..n]
            .iter()
            .enumerate()
            .fold((0, f64::NEG_INFINITY), |(bi, bv), (i, &v)| {
                if v.is_finite() && v > bv {
                    (i, v)
                } else {
                    (bi, bv)
                }
            });
    let ref_db = if peak_db.is_finite() && (peak_db - mag_db[0]) > 3.0 {
        peak_db
    } else {
        mag_db[0]
    };
    let target_3db = ref_db - 3.0;
    let mut cutoff_minus_3db_hz = None;
    let mut gain_crossover_hz = None;
    let mut phase_margin_deg = None;
    let mut phase_crossover_hz = None;
    let mut gain_margin_db = None;

    for i in 0..(n - 1) {
        // High-pass rising -3 dB crossing (before peak) OR low-pass falling -3 dB crossing (after peak)
        if cutoff_minus_3db_hz.is_none()
            && ((i >= peak_idx && mag_db[i] >= target_3db && mag_db[i + 1] < target_3db)
                || (peak_idx > 0
                    && i < peak_idx
                    && mag_db[i] <= target_3db
                    && mag_db[i + 1] > target_3db))
        {
            let alpha = (target_3db - mag_db[i]) / (mag_db[i + 1] - mag_db[i]);
            let f = 10_f64.powf(
                freqs_hz[i].log10() + alpha * (freqs_hz[i + 1].log10() - freqs_hz[i].log10()),
            );
            cutoff_minus_3db_hz = Some(f);
        }
        if gain_crossover_hz.is_none() && mag_db[i] >= 0.0 && mag_db[i + 1] < 0.0 {
            let alpha = (0.0 - mag_db[i]) / (mag_db[i + 1] - mag_db[i]);
            let f = 10_f64.powf(
                freqs_hz[i].log10() + alpha * (freqs_hz[i + 1].log10() - freqs_hz[i].log10()),
            );
            let ph = phase_deg[i] + alpha * (phase_deg[i + 1] - phase_deg[i]);
            // Wrap phase margin smoothly into [-180, 180] even for inverting stages
            let mut pm = 180.0 + ph;
            while pm > 180.0 {
                pm -= 360.0;
            }
            while pm < -180.0 {
                pm += 360.0;
            }
            gain_crossover_hz = Some(f);
            phase_margin_deg = Some(pm);
        }
        if phase_crossover_hz.is_none() && phase_deg[i] >= -180.0 && phase_deg[i + 1] < -180.0 {
            let alpha = (-180.0 - phase_deg[i]) / (phase_deg[i + 1] - phase_deg[i]);
            let f = 10_f64.powf(
                freqs_hz[i].log10() + alpha * (freqs_hz[i + 1].log10() - freqs_hz[i].log10()),
            );
            let m = mag_db[i] + alpha * (mag_db[i + 1] - mag_db[i]);
            phase_crossover_hz = Some(f);
            gain_margin_db = Some(-m);
        }
    }

    BodeStability {
        cutoff_minus_3db_hz,
        gain_crossover_hz,
        phase_margin_deg,
        phase_crossover_hz,
        gain_margin_db,
    }
}

/// SMPS efficiency & ripple metrics.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SmpsReport {
    pub p_in_w: f64,
    pub p_out_w: f64,
    pub p_loss_w: f64,
    pub efficiency_pct: f64,
    pub vout_ripple_vpp: f64,
}

#[must_use]
pub fn analyze_smps(
    t: &[f64],
    v_in: &[f64],
    i_in: &[f64],
    v_out: &[f64],
    i_out: &[f64],
) -> SmpsReport {
    let n = t
        .len()
        .min(v_in.len())
        .min(i_in.len())
        .min(v_out.len())
        .min(i_out.len());
    if n < 2 {
        return SmpsReport {
            p_in_w: 0.0,
            p_out_w: 0.0,
            p_loss_w: 0.0,
            efficiency_pct: 0.0,
            vout_ripple_vpp: 0.0,
        };
    }
    // Use steady-state second half with signed instantaneous power `v(t)*i(t)` so reactive
    // circulating energy cancels out cleanly; take `.abs()` only on the net average power!
    let s = n / 2;
    let p_in_v: Vec<f64> = (s..n).map(|i| v_in[i] * i_in[i]).collect();
    let p_out_v: Vec<f64> = (s..n).map(|i| v_out[i] * i_out[i]).collect();
    let p_in_w = measure_waveform(&t[s..n], &p_in_v).map_or(0.0, |m| m.mean.abs());
    let p_out_w = measure_waveform(&t[s..n], &p_out_v).map_or(0.0, |m| m.mean.abs());
    let vout_ripple_vpp = measure_waveform(&t[s..n], &v_out[s..n]).map_or(0.0, |m| m.vpp);
    let efficiency_pct = if p_in_w > 1e-12 {
        (p_out_w / p_in_w) * 100.0
    } else {
        0.0
    };
    SmpsReport {
        p_in_w,
        p_out_w,
        p_loss_w: (p_in_w - p_out_w).max(0.0),
        efficiency_pct,
        vout_ripple_vpp,
    }
}

/// PDN impedance mask violation summary (`FR-DSP-03`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PdnReport {
    pub peak_z_ohm: f64,
    pub peak_freq_hz: f64,
    pub violation_count: usize,
}

#[must_use]
pub fn analyze_pdn(freqs_hz: &[f64], z_ohm: &[f64], z_target_ohm: f64) -> PdnReport {
    let n = freqs_hz.len().min(z_ohm.len());
    let mut peak_z = 0.0_f64;
    let mut peak_f = 0.0_f64;
    let mut violations = 0_usize;
    for i in 0..n {
        if z_ohm[i] > peak_z {
            peak_z = z_ohm[i];
            peak_f = freqs_hz[i];
        }
        if z_ohm[i] > z_target_ohm {
            violations += 1;
        }
    }
    PdnReport {
        peak_z_ohm: peak_z,
        peak_freq_hz: peak_f,
        violation_count: violations,
    }
}

/// Differential-pair decomposition (`V_dm`, `V_cm`).
#[must_use]
pub fn decompose_diff_pair(v_pos: &[f64], v_neg: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let n = v_pos.len().min(v_neg.len());
    let mut v_dm = Vec::with_capacity(n);
    let mut v_cm = Vec::with_capacity(n);
    for i in 0..n {
        v_dm.push(v_pos[i] - v_neg[i]);
        v_cm.push(0.5 * (v_pos[i] + v_neg[i]));
    }
    (v_dm, v_cm)
}

/// Manufacturing Process Capability & Yield report (`FR-SIM-06`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct YieldReport {
    pub count: usize,
    pub mean: f64,
    pub sigma: f64,
    pub cp: Option<f64>,
    pub cpk: Option<f64>,
    pub yield_pct: f64,
    pub ppm_defects: f64,
}

#[must_use]
pub fn compute_yield_cpk(
    samples: &[f64],
    spec_min: Option<f64>,
    spec_max: Option<f64>,
) -> YieldReport {
    let valid: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    let n = valid.len();
    if n == 0 {
        return YieldReport {
            count: 0,
            mean: 0.0,
            sigma: 0.0,
            cp: None,
            cpk: None,
            yield_pct: 0.0,
            ppm_defects: 1_000_000.0,
        };
    }
    let nf = u32::try_from(n).map_or(1.0, f64::from);
    let mean = valid.iter().sum::<f64>() / nf;
    let var = if n > 1 {
        valid.iter().map(|&x| (x - mean).powi(2)).sum::<f64>()
            / u32::try_from(n - 1).map_or(1.0, f64::from)
    } else {
        0.0
    };
    let sigma = var.sqrt();
    let passed = valid
        .iter()
        .filter(|&&v| spec_min.map_or(true, |lo| v >= lo) && spec_max.map_or(true, |hi| v <= hi))
        .count();
    let yield_pct = (u32::try_from(passed).map_or(0.0, f64::from) / nf) * 100.0;
    let ppm_defects = ((100.0 - yield_pct) / 100.0) * 1_000_000.0;

    let cp = match (spec_min, spec_max) {
        (Some(lo), Some(hi)) if sigma > 1e-18 => Some((hi - lo) / (6.0 * sigma)),
        _ => None,
    };
    let cpk = if sigma > 1e-18 {
        match (spec_min, spec_max) {
            (Some(lo), Some(hi)) => {
                Some(((hi - mean) / (3.0 * sigma)).min((mean - lo) / (3.0 * sigma)))
            }
            (Some(lo), None) => Some((mean - lo) / (3.0 * sigma)),
            (None, Some(hi)) => Some((hi - mean) / (3.0 * sigma)),
            (None, None) => None,
        }
    } else {
        None
    };

    YieldReport {
        count: n,
        mean,
        sigma,
        cp,
        cpk,
        yield_pct,
        ppm_defects,
    }
}

/// Mandatory soft audio output limiter (`tanh` soft clip at `ceiling <= 0.95`) so an oscillating
/// circuit can never emit full-scale ear-damaging square waves during Dry/Wet Audition (`SRS §3.8`).
#[must_use]
pub fn soft_limit_audio(samples: &[f64], gain: f64, ceiling: f64) -> (Vec<f64>, bool) {
    let ceil = ceiling.clamp(0.05, 0.98);
    let mut clipped = false;
    let out = samples
        .iter()
        .map(|&s| {
            let scaled = if s.is_finite() { s * gain } else { 0.0 };
            if scaled.abs() > ceil {
                clipped = true;
            }
            ceil * (scaled / ceil).tanh()
        })
        .collect();
    (out, clipped)
}

/// Parse a 2-column bench oscilloscope `.csv` (`time, voltage`) ignoring comment/header lines.
pub fn parse_bench_scope_csv(csv_text: &str) -> Result<(Vec<f64>, Vec<f64>), DspError> {
    let mut x = Vec::new();
    let mut y = Vec::new();
    for line in csv_text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut parts = t.split([',', ';', '\t']);
        if let (Some(a), Some(b)) = (parts.next(), parts.next()) {
            if let (Ok(xv), Ok(yv)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
                x.push(xv);
                y.push(yv);
            }
        }
    }
    if x.len() < 2 {
        return Err(DspError::MalformedMedia(
            "expected at least 2 numeric rows in bench CSV".to_string(),
        ));
    }
    Ok((x, y))
}

/// Decoded protocol packet aligned to exact simulation timestamps (`UART`, `I²C`, `SPI`, `PWM`).
/// Decoded straight from real SPICE analog node voltages so RC rise-time or pull-up defects show up!
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProtocolPacket {
    pub protocol: String,
    pub t_start_s: f64,
    pub t_end_s: f64,
    pub label: String,
    pub detail: String,
    pub ok: bool,
}

fn sample_linear_at(t: &[f64], y: &[f64], target_t: f64) -> f64 {
    let n = t.len().min(y.len());
    if n == 0 {
        return 0.0;
    }
    if target_t <= t[0] {
        return y[0];
    }
    if target_t >= t[n - 1] {
        return y[n - 1];
    }
    let idx = t[..n].partition_point(|&x| x < target_t);
    if idx == 0 {
        return y[0];
    }
    let i0 = idx - 1;
    let i1 = idx.min(n - 1);
    let dt = t[i1] - t[i0];
    if dt.abs() < 1e-18 {
        return y[i0];
    }
    let alpha = ((target_t - t[i0]) / dt).clamp(0.0, 1.0);
    y[i0] + alpha * (y[i1] - y[i0])
}

fn auto_logic_threshold(y: &[f64], override_v: Option<f64>) -> (f64, f64) {
    let mut vmin = f64::INFINITY;
    let mut vmax = f64::NEG_INFINITY;
    for &v in y {
        if v.is_finite() {
            vmin = vmin.min(v);
            vmax = vmax.max(v);
        }
    }
    let span = if vmin.is_finite() && vmax.is_finite() {
        (vmax - vmin).max(0.0)
    } else {
        0.0
    };
    let thr = override_v.unwrap_or(if span > 0.4 {
        0.5 * (vmin + vmax)
    } else {
        1.65
    });
    (thr, span)
}

fn format_ascii_byte(byte: u8) -> String {
    match byte {
        b'\n' => "\\n".to_string(),
        b'\r' => "\\r".to_string(),
        b'\t' => "\\t".to_string(),
        0x20..=0x7E => format!("'{}'", byte as char),
        _ => format!("0x{byte:02X}"),
    }
}

/// Decode 8N1 UART frames directly from a real analog SPICE voltage waveform `(t_s, v_volts)`.
/// Auto-detects baud rate when `baud_opt` is `None` and flags real framing errors on bad stop bits!
#[must_use]
pub fn decode_uart_analog(
    t: &[f64],
    v: &[f64],
    baud_opt: Option<f64>,
    threshold_v: Option<f64>,
) -> Vec<ProtocolPacket> {
    let n = t.len().min(v.len());
    if n < 8 {
        return Vec::new();
    }
    let (thr, span) = auto_logic_threshold(&v[..n], threshold_v);
    if span < 0.5 {
        return Vec::new();
    }
    let hyst = (span * 0.08).clamp(0.05, 0.35);

    // Collect clean logic transitions with hysteresis
    let mut edges: Vec<(f64, bool)> = Vec::new();
    let mut high = v[0] >= thr;
    for i in 1..n {
        if high && v[i] < thr - hyst {
            // Linear crossing timestamp at exact midpoint `thr`
            let dv = v[i - 1] - v[i];
            let frac = if dv.abs() > 1e-12 {
                ((v[i - 1] - thr) / dv).clamp(0.0, 1.0)
            } else {
                0.5
            };
            let tc = t[i - 1] + frac * (t[i] - t[i - 1]);
            edges.push((tc, false));
            high = false;
        } else if !high && v[i] > thr + hyst {
            let dv = v[i] - v[i - 1];
            let frac = if dv.abs() > 1e-12 {
                ((thr - v[i - 1]) / dv).clamp(0.0, 1.0)
            } else {
                0.5
            };
            let tc = t[i - 1] + frac * (t[i] - t[i - 1]);
            edges.push((tc, true));
            high = true;
        }
    }
    if edges.is_empty() {
        return Vec::new();
    }

    // Determine bit duration: explicit baud OR auto-baud from shortest pulse width!
    let bit_s = if let Some(b) = baud_opt.filter(|&x| x >= 50.0 && x.is_finite()) {
        1.0 / b
    } else {
        let mut min_pulse = f64::INFINITY;
        for w in edges.windows(2) {
            let dt = w[1].0 - w[0].0;
            if dt > 2e-7 && dt < min_pulse {
                min_pulse = dt;
            }
        }
        if !min_pulse.is_finite() {
            return Vec::new();
        }
        let est_baud = 1.0 / min_pulse;
        // Snap to standard MCU/AVR baud rates (including 16MHz/UBRR=8 -> 111,111 baud!) when close
        let standards = [
            9_600.0,
            19_200.0,
            38_400.0,
            57_600.0,
            111_111.111,
            115_200.0,
            230_400.0,
            250_000.0,
            500_000.0,
            1_000_000.0,
        ];
        let snapped = standards
            .iter()
            .copied()
            .find(|&s| ((est_baud - s) / s).abs() < 0.08)
            .unwrap_or(est_baud);
        1.0 / snapped
    };

    let t_end_max = t[n - 1];
    let mut packets = Vec::new();
    let mut cursor_t = t[0] - 1e-12;

    for &(t_edge, is_rising) in &edges {
        if is_rising || t_edge < cursor_t {
            continue;
        }
        // Found a falling START bit edge at `t_edge`!
        let t_stop_mid = t_edge + 9.5 * bit_s;
        if t_stop_mid > t_end_max {
            break;
        }
        // Verify start bit is still LOW at center
        if sample_linear_at(&t[..n], &v[..n], t_edge + 0.5 * bit_s) >= thr {
            continue;
        }
        let mut byte = 0_u8;
        for bit in 0..8_u8 {
            let sample_t = t_edge + (1.5 + f64::from(bit)) * bit_s;
            if sample_linear_at(&t[..n], &v[..n], sample_t) >= thr {
                byte |= 1 << bit;
            }
        }
        let stop_v = sample_linear_at(&t[..n], &v[..n], t_stop_mid);
        let ok = stop_v >= thr;
        let t_frame_end = (t_edge + 10.0 * bit_s).min(t_end_max);
        let label = format_ascii_byte(byte);
        let baud_disp = (1.0 / bit_s).round();
        packets.push(ProtocolPacket {
            protocol: "UART".to_string(),
            t_start_s: t_edge,
            t_end_s: t_frame_end,
            label: if ok {
                label.clone()
            } else {
                format!("{label}!")
            },
            detail: format!(
                "0x{byte:02X} ({label}) · {baud_disp:.0} baud{}",
                if ok { "" } else { " · STOP ERR" }
            ),
            ok,
        });
        cursor_t = t_edge + 9.6 * bit_s;
        if packets.len() >= 128 {
            break;
        }
    }
    packets
}

/// Decode I²C frames (`START`, `7-bit Addr + R/W + ACK/NACK`, `Data + ACK/NACK`, `STOP`) from real
/// analog `SCL` and `SDA` SPICE waveforms!
#[must_use]
pub fn decode_i2c_analog(
    t: &[f64],
    scl: &[f64],
    sda: &[f64],
    threshold_v: Option<f64>,
) -> Vec<ProtocolPacket> {
    let n = t.len().min(scl.len()).min(sda.len());
    if n < 8 {
        return Vec::new();
    }
    let (thr_scl, span_scl) = auto_logic_threshold(&scl[..n], threshold_v);
    let (thr_sda, span_sda) = auto_logic_threshold(&sda[..n], threshold_v);
    if span_scl < 0.4 || span_sda < 0.4 {
        return Vec::new();
    }

    let mut packets = Vec::new();
    let mut prev_scl = scl[0] >= thr_scl;
    let mut prev_sda = sda[0] >= thr_sda;
    let mut in_txn = false;
    let mut expecting_addr = false;
    let mut bit_idx = 0_u8;
    let mut cur_byte = 0_u8;
    let mut byte_t_start = t[0];

    for i in 1..n {
        let cur_scl = scl[i] >= thr_scl;
        let cur_sda = sda[i] >= thr_sda;

        // START condition: SDA falls while SCL is HIGH
        if prev_scl && cur_scl && prev_sda && !cur_sda {
            in_txn = true;
            expecting_addr = true;
            bit_idx = 0;
            cur_byte = 0;
            byte_t_start = t[i];
            packets.push(ProtocolPacket {
                protocol: "I2C".to_string(),
                t_start_s: t[i],
                t_end_s: t[i],
                label: "S".to_string(),
                detail: "START".to_string(),
                ok: true,
            });
        } else if prev_scl && cur_scl && !prev_sda && cur_sda && in_txn {
            // STOP condition: SDA rises while SCL is HIGH
            in_txn = false;
            packets.push(ProtocolPacket {
                protocol: "I2C".to_string(),
                t_start_s: t[i],
                t_end_s: t[i],
                label: "P".to_string(),
                detail: "STOP".to_string(),
                ok: true,
            });
        } else if in_txn && !prev_scl && cur_scl {
            // SCL rising edge: sample SDA
            if bit_idx == 0 {
                byte_t_start = t[i];
            }
            if bit_idx < 8 {
                cur_byte = (cur_byte << 1) | u8::from(cur_sda);
                bit_idx += 1;
            } else {
                // 9th bit: ACK (SDA LOW) / NACK (SDA HIGH)
                let ack = !cur_sda;
                let ack_s = if ack { "ACK" } else { "NACK" };
                let (label, detail) = if expecting_addr {
                    let addr = cur_byte >> 1;
                    let rw = if (cur_byte & 1) == 0 { "W" } else { "R" };
                    (
                        format!("0x{addr:02X} {rw}"),
                        format!("Addr 0x{addr:02X} {rw} · {ack_s}"),
                    )
                } else {
                    (
                        format!("0x{cur_byte:02X}"),
                        format!("Data 0x{cur_byte:02X} · {ack_s}"),
                    )
                };
                packets.push(ProtocolPacket {
                    protocol: "I2C".to_string(),
                    t_start_s: byte_t_start,
                    t_end_s: t[i],
                    label,
                    detail,
                    ok: ack,
                });
                expecting_addr = false;
                bit_idx = 0;
                cur_byte = 0;
            }
        }
        prev_scl = cur_scl;
        prev_sda = cur_sda;
        if packets.len() >= 128 {
            break;
        }
    }
    packets
}

/// Decode 8-bit SPI MOSI frames from real analog `SCK` and `MOSI` SPICE waveforms (`mode` 0..3).
#[must_use]
pub fn decode_spi_analog(
    t: &[f64],
    sck: &[f64],
    mosi: &[f64],
    cs_opt: Option<&[f64]>,
    mode: u8,
    threshold_v: Option<f64>,
) -> Vec<ProtocolPacket> {
    let n = t.len().min(sck.len()).min(mosi.len());
    if n < 8 {
        return Vec::new();
    }
    let (thr_sck, span_sck) = auto_logic_threshold(&sck[..n], threshold_v);
    let (thr_mosi, _) = auto_logic_threshold(&mosi[..n], threshold_v);
    let thr_cs = cs_opt.map(|cs| auto_logic_threshold(&cs[..n.min(cs.len())], threshold_v).0);
    if span_sck < 0.4 {
        return Vec::new();
    }
    let sample_on_rising = matches!(mode & 0x03, 0 | 3);

    let mut packets = Vec::new();
    let mut prev_sck = sck[0] >= thr_sck;
    let mut bit_idx = 0_u8;
    let mut cur_byte = 0_u8;
    let mut t_start = t[0];

    for i in 1..n {
        if let (Some(cs), Some(tcs)) = (cs_opt, thr_cs) {
            if cs.get(i).copied().unwrap_or(0.0) >= tcs {
                bit_idx = 0;
                cur_byte = 0;
                prev_sck = sck[i] >= thr_sck;
                continue;
            }
        }
        let cur_sck = sck[i] >= thr_sck;
        let is_edge = if sample_on_rising {
            !prev_sck && cur_sck
        } else {
            prev_sck && !cur_sck
        };
        if is_edge {
            if bit_idx == 0 {
                t_start = t[i];
            }
            let bit = u8::from(mosi[i] >= thr_mosi);
            cur_byte = (cur_byte << 1) | bit;
            bit_idx += 1;
            if bit_idx == 8 {
                packets.push(ProtocolPacket {
                    protocol: "SPI".to_string(),
                    t_start_s: t_start,
                    t_end_s: t[i],
                    label: format!("0x{cur_byte:02X}"),
                    detail: format!(
                        "SPI M{mode} · 0x{cur_byte:02X} ({})",
                        format_ascii_byte(cur_byte)
                    ),
                    ok: true,
                });
                bit_idx = 0;
                cur_byte = 0;
                if packets.len() >= 128 {
                    break;
                }
            }
        }
        prev_sck = cur_sck;
    }
    packets
}

/// Decode cycle-by-cycle PWM duty cycle & frequency straight from a real analog SPICE waveform.
#[must_use]
pub fn decode_pwm_analog(t: &[f64], v: &[f64], threshold_v: Option<f64>) -> Vec<ProtocolPacket> {
    let n = t.len().min(v.len());
    if n < 8 {
        return Vec::new();
    }
    let (thr, span) = auto_logic_threshold(&v[..n], threshold_v);
    if span < 0.4 {
        return Vec::new();
    }
    let hyst = (span * 0.08).clamp(0.05, 0.35);

    let mut rises = Vec::new();
    let mut falls = Vec::new();
    let mut high = v[0] >= thr;
    for i in 1..n {
        if !high && v[i] > thr + hyst {
            let dv = v[i] - v[i - 1];
            let frac = if dv.abs() > 1e-12 {
                ((thr - v[i - 1]) / dv).clamp(0.0, 1.0)
            } else {
                0.5
            };
            rises.push(t[i - 1] + frac * (t[i] - t[i - 1]));
            high = true;
        } else if high && v[i] < thr - hyst {
            let dv = v[i - 1] - v[i];
            let frac = if dv.abs() > 1e-12 {
                ((v[i - 1] - thr) / dv).clamp(0.0, 1.0)
            } else {
                0.5
            };
            falls.push(t[i - 1] + frac * (t[i] - t[i - 1]));
            high = false;
        }
    }

    let mut packets = Vec::new();
    for win in rises.windows(2) {
        let t0 = win[0];
        let t1 = win[1];
        let period = t1 - t0;
        if period <= 1e-12 {
            continue;
        }
        if let Some(&tf) = falls.iter().find(|&&f| f > t0 && f < t1) {
            let duty_pct = (((tf - t0) / period) * 100.0).clamp(0.0, 100.0);
            let freq_hz = 1.0 / period;
            let freq_s = if freq_hz >= 1e6 {
                format!("{:.2} MHz", freq_hz / 1e6)
            } else if freq_hz >= 1e3 {
                format!("{:.2} kHz", freq_hz / 1e3)
            } else {
                format!("{freq_hz:.1} Hz")
            };
            packets.push(ProtocolPacket {
                protocol: "PWM".to_string(),
                t_start_s: t0,
                t_end_s: t1,
                label: format!("{duty_pct:.1}%"),
                detail: format!("Duty {duty_pct:.1}% · {freq_s}"),
                ok: true,
            });
            if packets.len() >= 64 {
                break;
            }
        }
    }
    packets
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0 to 5 V at 1 kHz, 30 % duty, with 10 µs edges and `noise` volts of ripple on it.
    fn pulses(noise: f64) -> (Vec<f64>, Vec<f64>) {
        (0..50_000)
            .map(|i| {
                let t = f64::from(i) * 1e-7;
                let p = t % 1e-3 - 1e-4;
                let clean = (p / 1e-5).min(1.0 - (p - 3e-4) / 1e-5).clamp(0.0, 1.0);
                (t, 5.0 * clean + noise * (t * 4e6).sin())
            })
            .unzip()
    }

    #[test]
    fn noise_on_an_edge_is_not_another_cycle() {
        for noise in [0.0, 0.2] {
            let (t, y) = pulses(noise);
            let m = measure_waveform(&t, &y).unwrap();
            assert!((m.freq_hz.unwrap() - 1000.0).abs() < 2.0, "{m:?}");
            assert!((m.duty_cycle.unwrap() - 0.3).abs() < 0.005, "{m:?}");
            assert!((m.rise_time_s.unwrap() - 8e-6).abs() < 1.5e-6, "{m:?}");
            assert_eq!(m.overshoot_pct, None);
        }
    }

    #[test]
    fn overshoot_is_measured_from_where_the_step_began() {
        // From 2 V down to 1 V, ringing below it first.
        let (t, y): (Vec<f64>, Vec<f64>) = (0..20_000)
            .map(|i| {
                let t = f64::from(i) * 5e-7;
                (
                    t,
                    1.0 + (-t * 1500.0).exp() * (std::f64::consts::TAU * 1000.0 * t).cos(),
                )
            })
            .unzip();
        let m = measure_waveform(&t, &y).unwrap();
        let ideal = 100.0 * (-0.75f64).exp();
        assert!((m.overshoot_pct.unwrap() - ideal).abs() < 3.0, "{m:?}");
    }

    #[test]
    fn fft_detects_pure_1khz_sine_and_harmonics() {
        let fs = 64_000.0;
        let n = 1024;
        let t: Vec<f64> = (0_u32..1024).map(|i| f64::from(i) / fs).collect();
        let y: Vec<f64> = t
            .iter()
            .map(|&ti| (2.0 * PI * 1000.0 * ti).sin() + 0.05 * (2.0 * PI * 3000.0 * ti).sin())
            .collect();
        let res = compute_fft(&t, &y, n, WindowKind::Hann).unwrap();
        assert!((res.fundamental_hz - 1000.0).abs() < 70.0);
        // 5% 3rd harmonic -> ~5% THD, -26 dBc
        assert!(
            res.thd_pct > 4.0 && res.thd_pct < 6.5,
            "thd={}",
            res.thd_pct
        );
        assert!(res.sfdr_db > 22.0 && res.sfdr_db < 30.0);
    }

    /// `cycles` of 1 kHz with a 10 % second and 5 % third harmonic, on an uneven time axis.
    fn two_harmonics(cycles: f64) -> (Vec<f64>, Vec<f64>) {
        let mut t = Vec::new();
        let mut at = 0.0;
        while at < cycles * 1e-3 {
            t.push(at);
            at += 1e-7 * (3.0 + (at * 9e4).sin());
        }
        let y = t
            .iter()
            .map(|&at| {
                let w = 2.0 * PI * 1000.0 * at;
                0.7 + w.sin() + 0.1 * (2.0 * w).sin() + 0.05 * (3.0 * w).cos()
            })
            .collect();
        (t, y)
    }

    #[test]
    fn spectrum_is_right_however_many_cycles_were_recorded() {
        let truth = 100.0 * (0.1_f64.powi(2) + 0.05_f64.powi(2)).sqrt();
        for cycles in [1.8, 2.0, 2.37, 3.5, 7.9, 41.3] {
            let (t, y) = two_harmonics(cycles);
            for window in [
                WindowKind::Rectangular,
                WindowKind::Hann,
                WindowKind::BlackmanHarris,
                WindowKind::FlatTop,
            ] {
                let r = compute_fft(&t, &y, 1024, window).unwrap();
                let at = format!("{cycles} cycles, {window:?}: {:?}", (r.cycles, r.window));
                assert!(
                    (r.fundamental_hz - 1000.0).abs() < 1.0,
                    "{at} {}",
                    r.fundamental_hz
                );
                assert!((r.thd_pct - truth).abs() < 0.1, "{at} THD {}", r.thd_pct);
                assert!((r.sfdr_db - 20.0).abs() < 0.1, "{at} SFDR {}", r.sfdr_db);
                assert!(r.fundamental_db.abs() < 0.05, "{at} {}", r.fundamental_db);
                assert_eq!(r.cycles, Some(nearest_count(cycles.floor())), "{at}");
            }
        }
    }

    #[test]
    fn a_signal_that_does_not_repeat_is_marked_as_approximate() {
        let t: Vec<f64> = (0_u32..2000).map(|i| f64::from(i) * 1e-6).collect();
        let charging: Vec<f64> = t.iter().map(|&at| 1.0 - (-at / 1e-3).exp()).collect();
        assert_eq!(
            compute_fft(&t, &charging, 1024, WindowKind::Hann)
                .unwrap()
                .cycles,
            None
        );
        let flat = vec![3.3; t.len()];
        assert_eq!(
            compute_fft(&t, &flat, 1024, WindowKind::Hann)
                .unwrap()
                .cycles,
            None
        );
    }

    #[test]
    fn a_ripple_stronger_than_its_slow_envelope_still_uses_whole_envelopes() {
        // 3 kHz is the strongest line, but the pattern only repeats every 1 ms.
        let t: Vec<f64> = (0_u32..9100).map(|i| f64::from(i) * 5e-7).collect();
        let y: Vec<f64> = t
            .iter()
            .map(|&at| (2.0 * PI * 3000.0 * at).sin() + 0.4 * (2.0 * PI * 1000.0 * at).sin())
            .collect();
        let r = compute_fft(&t, &y, 1024, WindowKind::Hann).unwrap();
        assert_eq!(r.cycles, Some(4));
        assert!((r.fundamental_hz - 3000.0).abs() < 1.0);
        assert!(
            (r.sfdr_db - 20.0 * 2.5_f64.log10()).abs() < 0.1,
            "{}",
            r.sfdr_db
        );
    }

    #[test]
    fn meas_trig_targ_returns_visual_pins_and_clear_failure_diagnostic() {
        let t: Vec<f64> = (0_u32..100).map(|i| f64::from(i) * 1e-6).collect();
        let y: Vec<f64> = t
            .iter()
            .map(|&ti| 3.3 * (1.0 - (-ti / 10e-6).exp()))
            .collect();
        let ok = evaluate_meas_trig_targ(
            "t_rise",
            &t,
            &y,
            MeasEdgeSpec {
                value: 0.33,
                rising: true,
                nth: 1,
            },
            MeasEdgeSpec {
                value: 2.97,
                rising: true,
                nth: 1,
            },
        );
        assert!(ok.value.is_some());
        assert!(ok.trig_point.is_some());
        assert!(ok.targ_point.is_some());
        // ln(0.9) - ln(0.1) = 2.1972 * tau = 21.97 us
        assert!((ok.value.unwrap() - 21.97e-6).abs() < 1.5e-6);

        let fail = evaluate_meas_trig_targ(
            "too_high",
            &t,
            &y,
            MeasEdgeSpec {
                value: 0.33,
                rising: true,
                nth: 1,
            },
            MeasEdgeSpec {
                value: 4.5,
                rising: true,
                nth: 1,
            },
        );
        assert!(fail.value.is_none());
        assert!(fail.diagnostic.unwrap().contains("never crossed"));
    }

    #[test]
    fn bode_smps_pdn_yield_audio_limiter_and_csv() {
        // 1st-order RC low-pass @ 1 kHz
        let freqs: Vec<f64> = (0_u32..200)
            .map(|i| 10_f64.powf(1.0 + 4.0 * f64::from(i) / 199.0))
            .collect();
        let mag: Vec<f64> = freqs
            .iter()
            .map(|&f| -10.0 * (1.0 + (f / 1000.0).powi(2)).log10())
            .collect();
        let ph: Vec<f64> = freqs
            .iter()
            .map(|&f| -(f / 1000.0).atan().to_degrees())
            .collect();
        let bode = analyze_bode_stability(&freqs, &mag, &ph);
        assert!((bode.cutoff_minus_3db_hz.unwrap() - 1000.0).abs() < 25.0);

        let yld = compute_yield_cpk(
            &[3.28, 3.30, 3.31, 3.29, 3.32, 3.30],
            Some(3.25),
            Some(3.35),
        );
        assert!((yld.yield_pct - 100.0).abs() < 1e-9);
        assert!(yld.cpk.unwrap() > 1.0);

        let (limited, clipped) = soft_limit_audio(&[0.2, 50.0, -100.0, f64::NAN], 1.0, 0.9);
        assert!(clipped);
        assert!(limited.iter().all(|&s| s.abs() <= 0.900_001));

        let (cx, cy) =
            parse_bench_scope_csv("# Bench scope export\ntime,ch1\n0.0, 1.0\n1e-3, 2.5\n").unwrap();
        assert_eq!(cx.len(), 2);
        assert!((cy[1] - 2.5).abs() < 1e-12);
    }

    #[test]
    fn analog_protocol_decoders_decode_uart_i2c_spi_and_pwm() {
        // 1. UART 8N1 at 115200 baud ("OK\n")
        let bit_s = 1.0 / 115_200.0;
        let mut ut = Vec::new();
        let mut uv = Vec::new();
        let dt = bit_s / 10.0;
        let push_level =
            |t_vec: &mut Vec<f64>, v_vec: &mut Vec<f64>, cur_t: &mut f64, lvl: f64, dur: f64| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let steps = (dur / dt).round() as usize;
                for _ in 0..steps.max(1) {
                    t_vec.push(*cur_t);
                    v_vec.push(lvl);
                    *cur_t += dt;
                }
            };
        let mut ct = 0.0;
        push_level(&mut ut, &mut uv, &mut ct, 5.0, bit_s * 2.0);
        for &byte in b"OK\n" {
            push_level(&mut ut, &mut uv, &mut ct, 0.0, bit_s); // START
            for b in 0..8 {
                let lvl = if (byte & (1 << b)) != 0 { 5.0 } else { 0.0 };
                push_level(&mut ut, &mut uv, &mut ct, lvl, bit_s);
            }
            push_level(&mut ut, &mut uv, &mut ct, 5.0, bit_s); // STOP
        }
        push_level(&mut ut, &mut uv, &mut ct, 5.0, bit_s * 2.0);
        let upkts = decode_uart_analog(&ut, &uv, None, None);
        assert_eq!(upkts.len(), 3);
        assert_eq!(upkts[0].label, "'O'");
        assert_eq!(upkts[1].label, "'K'");
        assert_eq!(upkts[2].label, "\\n");
        assert!(upkts.iter().all(|p| p.ok));

        // 2. I2C START -> 0x3C W ACK -> 0xAE ACK -> STOP
        let mut it = Vec::new();
        let mut scl = Vec::new();
        let mut sda = Vec::new();
        let mut push_i2c = |c: f64, d: f64| {
            let t = f64::from(u32::try_from(it.len()).unwrap_or(0)) * 1e-6;
            it.push(t);
            scl.push(c);
            sda.push(d);
        };
        push_i2c(5.0, 5.0);
        push_i2c(5.0, 0.0); // START
        push_i2c(0.0, 0.0);
        for byte in [0x3C_u8 << 1, 0xAE_u8] {
            for b in (0..8).rev() {
                let d = if (byte & (1 << b)) != 0 { 5.0 } else { 0.0 };
                push_i2c(0.0, d);
                push_i2c(5.0, d);
                push_i2c(0.0, d);
            }
            // ACK bit (SDA low)
            push_i2c(0.0, 0.0);
            push_i2c(5.0, 0.0);
            push_i2c(0.0, 0.0);
        }
        push_i2c(5.0, 0.0);
        push_i2c(5.0, 5.0); // STOP
        let ipkts = decode_i2c_analog(&it, &scl, &sda, None);
        assert!(ipkts.iter().any(|p| p.label == "0x3C W" && p.ok));
        assert!(ipkts.iter().any(|p| p.label == "0xAE" && p.ok));

        // 3. SPI mode 0 single byte 0xA5
        let mut st = Vec::new();
        let mut ssck = Vec::new();
        let mut smosi = Vec::new();
        for b in (0..8).rev() {
            let d = if (0xA5_u8 & (1 << b)) != 0 { 5.0 } else { 0.0 };
            for c in [0.0, 5.0, 0.0] {
                st.push(f64::from(u32::try_from(st.len()).unwrap_or(0)) * 1e-6);
                ssck.push(c);
                smosi.push(d);
            }
        }
        let spkts = decode_spi_analog(&st, &ssck, &smosi, None, 0, None);
        assert_eq!(spkts.len(), 1);
        assert_eq!(spkts[0].label, "0xA5");

        // 4. PWM 75% duty at 10 kHz
        let pt: Vec<f64> = (0_u32..400).map(|i| f64::from(i) * 1e-6).collect();
        let pv: Vec<f64> = (0_u32..400)
            .map(|i| if (i % 100) < 75 { 5.0 } else { 0.0 })
            .collect();
        let ppkts = decode_pwm_analog(&pt, &pv, None);
        assert!(!ppkts.is_empty());
        assert!(ppkts[0].label.starts_with("75."), "got {}", ppkts[0].label);
    }
}
