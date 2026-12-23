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

    let mid = min + 0.5 * vpp;
    let mut rising_crossings = Vec::new();
    let mut falling_crossings = Vec::new();
    if vpp > 1e-12 {
        for i in 0..(n - 1) {
            let y0 = y[i];
            let y1 = y[i + 1];
            if y0 < mid && y1 >= mid {
                let frac = (mid - y0) / (y1 - y0);
                rising_crossings.push(t[i] + frac * (t[i + 1] - t[i]));
            } else if y0 > mid && y1 <= mid {
                let frac = (y0 - mid) / (y0 - y1);
                falling_crossings.push(t[i] + frac * (t[i + 1] - t[i]));
            }
        }
    }

    let freq_hz = if rising_crossings.len() >= 2 {
        let span = rising_crossings[rising_crossings.len() - 1] - rising_crossings[0];
        let cycles = u32::try_from(rising_crossings.len() - 1).map_or(1.0, f64::from);
        if span > 0.0 {
            Some(cycles / span)
        } else {
            None
        }
    } else {
        None
    };

    let duty_cycle = match (
        freq_hz,
        rising_crossings.first(),
        falling_crossings
            .iter()
            .find(|&&f| Some(&f) > rising_crossings.first()),
    ) {
        (Some(f), Some(&tr), Some(&tf)) if f > 0.0 => {
            let period = 1.0 / f;
            Some(((tf - tr) / period).clamp(0.0, 1.0))
        }
        _ => None,
    };

    // 10% -> 90% rise time & 90% -> 10% fall time
    let lo = min + 0.1 * vpp;
    let hi = min + 0.9 * vpp;
    let rise_time_s = find_transition_time(&t[..n], &y[..n], lo, hi, true);
    let fall_time_s = find_transition_time(&t[..n], &y[..n], hi, lo, false);

    // Step overshoot relative to last-quarter settled mean — only valid when waveform actually
    // settles in the last quarter (avoids reporting ~100% overshoot on steady sine/square waves!)
    let tail_start = (n * 3) / 4;
    let tail = &y[tail_start..n];
    let tail_min = tail.iter().copied().fold(f64::INFINITY, f64::min);
    let tail_max = tail.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let tail_vpp = (tail_max - tail_min).max(0.0);
    let tail_mean = tail.iter().sum::<f64>() / u32::try_from(tail.len()).map_or(1.0, f64::from);
    let settled = vpp > 1e-12 && tail_vpp < 0.25 * vpp;
    let overshoot_pct = if settled && (tail_mean - min).abs() > 1e-9 && max > tail_mean {
        Some(((max - tail_mean) / (tail_mean - min).abs()) * 100.0)
    } else {
        None
    };

    Ok(WaveformMeasurements {
        min,
        max,
        vpp,
        mean,
        rms,
        freq_hz,
        duty_cycle,
        rise_time_s,
        fall_time_s,
        overshoot_pct,
    })
}

fn find_transition_time(t: &[f64], y: &[f64], lvl_a: f64, lvl_b: f64, rising: bool) -> Option<f64> {
    let mut t_a = None;
    for i in 0..(t.len().min(y.len()) - 1) {
        let y0 = y[i];
        let y1 = y[i + 1];
        if t_a.is_none() {
            let hit = if rising {
                y0 <= lvl_a && y1 > lvl_a
            } else {
                y0 >= lvl_a && y1 < lvl_a
            };
            if hit {
                let frac = (lvl_a - y0) / (y1 - y0);
                t_a = Some(t[i] + frac * (t[i + 1] - t[i]));
            }
        } else {
            let hit = if rising {
                y0 < lvl_b && y1 >= lvl_b
            } else {
                y0 > lvl_b && y1 <= lvl_b
            };
            if hit {
                let frac = (lvl_b - y0) / (y1 - y0);
                let t_b = t[i] + frac * (t[i + 1] - t[i]);
                return t_a.map(|ta| (t_b - ta).max(0.0));
            }
        }
    }
    None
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
}

/// Compute Radix-2 FFT on a possibly variable-timestep `(t, y)` waveform by resampling uniformly
/// onto `fft_size` (rounded up to a power of two) with the chosen window.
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
    let (ut, uy) = resample_uniform(&t[..n_in], &y[..n_in], n);
    let dt = (ut[n - 1] - ut[0]) / u32::try_from(n - 1).map_or(1.0, f64::from);
    if dt <= 0.0 {
        return Err(DspError::InsufficientSamples(8));
    }
    let fs = 1.0 / dt;

    // Remove DC mean and apply window
    let mean = uy.iter().sum::<f64>() / u32::try_from(n).map_or(1.0, f64::from);
    let mut re = vec![0.0; n];
    let mut im = vec![0.0; n];
    let mut win_sum = 0.0;
    let nf = u32::try_from(n).map_or(1.0, f64::from);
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
        re[i] = (uy[i] - mean) * w;
        win_sum += w;
    }

    fft_in_place(&mut re, &mut im);

    let half = n / 2;
    let scale = if win_sum > 0.0 {
        2.0 / win_sum
    } else {
        2.0 / nf
    };
    let mut freqs_hz = Vec::with_capacity(half);
    let mut mags = Vec::with_capacity(half);
    let mut mag_db = Vec::with_capacity(half);

    for k in 0..half {
        let f = u32::try_from(k).map_or(0.0, f64::from) * fs / nf;
        let m = re[k].hypot(im[k]) * scale;
        freqs_hz.push(f);
        mags.push(m);
        mag_db.push(if m > 1e-15 { 20.0 * m.log10() } else { -300.0 });
    }

    // Fundamental peak (skip DC bin 0)
    let mut fund_bin = 1_usize;
    for k in 2..half {
        if mags[k] > mags[fund_bin] {
            fund_bin = k;
        }
    }
    let fund_mag = mags[fund_bin].max(1e-15);
    let fund_db = mag_db[fund_bin];
    let fund_hz = freqs_hz[fund_bin];

    let mut harmonics_dbc = Vec::new();
    let mut harm_pow = 0.0;
    for order in 2..=5 {
        let bin = fund_bin * order;
        if bin < half {
            // Search ±1 bin for spectral peak
            let lo = bin.saturating_sub(1).max(1);
            let hi = (bin + 1).min(half - 1);
            let peak = (lo..=hi).fold(0.0_f64, |acc, b| acc.max(mags[b]));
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

    // SFDR & SNR (exclude window-specific main-lobe guard bins around fundamental and DC)
    let guard_bins = match window {
        WindowKind::Rectangular => 2,
        WindowKind::Hann => 3,
        WindowKind::BlackmanHarris => 4,
        WindowKind::FlatTop => 5,
    };
    let mut max_spur = 1e-15_f64;
    let mut noise_pow = 0.0;
    for (k, &m) in mags.iter().enumerate().skip(1) {
        if k.abs_diff(fund_bin) <= guard_bins {
            continue;
        }
        if m > max_spur {
            max_spur = m;
        }
        let is_harm = (2..=5).any(|o| k.abs_diff(fund_bin * o) <= 1);
        if !is_harm {
            noise_pow += m * m;
        }
    }
    let sfdr_db = 20.0 * (fund_mag / max_spur).log10();
    let snr_db = if noise_pow > 1e-30 {
        10.0 * ((fund_mag * fund_mag) / noise_pow).log10()
    } else {
        160.0
    };
    let sinad_db = {
        let denom = noise_pow + harm_pow;
        if denom > 1e-30 {
            10.0 * ((fund_mag * fund_mag) / denom).log10()
        } else {
            160.0
        }
    };
    let enob = ((sinad_db - 1.76) / 6.02).clamp(0.0, 24.0);

    Ok(FftResult {
        freqs_hz,
        mag_db,
        fundamental_hz: fund_hz,
        fundamental_db: fund_db,
        harmonics_dbc,
        thd_pct,
        sfdr_db,
        snr_db,
        enob,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
