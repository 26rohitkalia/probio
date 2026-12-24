//! Waveform signal database, streaming SPICE `.raw` reader (binary & ASCII, real & complex,
//! multi-plot `.step`/MC), glitch-preserving `< 2 ms` `f64` envelope decimator, uniform `.tran`
//! resampling, trigger-edge alignment, and safe axis bounds (`NaN`, flat-DC, Log `≤ 0`).

use std::borrow::Cow;
use std::io::BufRead;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{TraceId, Unit};

#[derive(Debug, Error)]
pub enum SignalError {
    #[error("I/O error reading waveform: {0}")]
    Io(#[from] std::io::Error),
    #[error("malformed SPICE rawfile: {0}")]
    MalformedRawfile(String),
    #[error("trace `{0}` not found")]
    TraceNotFound(String),
}

/// Real or Complex interleaved `(Re, Im)` double-precision waveform storage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TraceValues {
    Real(Vec<f64>),
    Complex(Vec<(f64, f64)>),
}

impl TraceValues {
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::Real(v) => v.len(),
            Self::Complex(v) => v.len(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns real slice if real, or magnitude `sqrt(re^2 + im^2)` if complex.
    #[must_use]
    pub fn magnitude(&self) -> Vec<f64> {
        match self {
            Self::Real(v) => v.clone(),
            Self::Complex(v) => v.iter().map(|(re, im)| re.hypot(*im)).collect(),
        }
    }

    /// Like [`Self::magnitude`], but reads real data in place instead of copying it.
    #[must_use]
    pub fn as_real(&self) -> Cow<'_, [f64]> {
        match self {
            Self::Real(v) => Cow::Borrowed(v),
            Self::Complex(_) => Cow::Owned(self.magnitude()),
        }
    }

    /// Returns magnitude in dB (`20 * log10(|z|)`), flooring at `-300 dB` for zero.
    #[must_use]
    pub fn magnitude_db(&self) -> Vec<f64> {
        self.magnitude()
            .into_iter()
            .map(|m| if m > 1e-15 { 20.0 * m.log10() } else { -300.0 })
            .collect()
    }

    /// Returns unwrapped phase in degrees for complex data (or `0.0` for real data).
    #[must_use]
    pub fn phase_deg_unwrapped(&self) -> Vec<f64> {
        match self {
            Self::Real(v) => vec![0.0; v.len()],
            Self::Complex(v) => {
                let mut out = Vec::with_capacity(v.len());
                let mut offset = 0.0;
                let mut prev = 0.0;
                for (idx, &(re, im)) in v.iter().enumerate() {
                    let raw = im.atan2(re).to_degrees();
                    if idx > 0 {
                        let diff = raw - prev;
                        if diff > 180.0 {
                            offset -= 360.0;
                        } else if diff < -180.0 {
                            offset += 360.0;
                        }
                    }
                    prev = raw;
                    out.push(raw + offset);
                }
                out
            }
        }
    }
}

/// A single named trace column in a plot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trace {
    pub id: TraceId,
    pub name: String,
    pub unit: Unit,
    pub values: TraceValues,
}

/// One simulation plot (`.op`, `.dc`, `.ac`, `.tran`, `.noise`, or one `.step`/MC run).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlotData {
    pub title: String,
    pub plot_name: String,
    pub is_complex: bool,
    pub x_name: String,
    pub x_unit: Unit,
    pub x: Vec<f64>,
    pub traces: Vec<Trace>,
}

impl PlotData {
    /// Drop the last points of a run over time if they are almost at the same moment.
    ///
    /// The solver can close in on the stop time in ever smaller steps. Below about a billionth of the
    /// run, what a capacitor does in one step is lost in rounding, and the voltages are noise.
    pub fn drop_end_sliver(&mut self) {
        let (Some(&start), Some(&stop)) = (self.x.first(), self.x.last()) else {
            return;
        };
        if self.is_complex || !self.x_name.eq_ignore_ascii_case("time") {
            return;
        }
        let close = stop - (stop - start) * 1e-9;
        let keep = self.x.partition_point(|&t| t < close) + 1;
        if keep < 2 || keep >= self.x.len() {
            return;
        }
        self.x.truncate(keep);
        self.x[keep - 1] = stop;
        for trace in &mut self.traces {
            if let TraceValues::Real(values) = &mut trace.values {
                values.truncate(keep);
            }
        }
    }

    /// Look a trace up by the name of its net or of its SPICE node. The name as written wins over one
    /// that differs in case, and that over one that only means the same node.
    #[must_use]
    pub fn find_trace(&self, name: &str) -> Option<&Trace> {
        self.traces
            .iter()
            .find(|t| t.name == name)
            .or_else(|| {
                self.traces
                    .iter()
                    .find(|t| t.name.eq_ignore_ascii_case(name))
            })
            .or_else(|| {
                let node = sanitize_node_name(name);
                self.traces
                    .iter()
                    .find(|t| sanitize_node_name(&t.name).eq_ignore_ascii_case(&node))
            })
    }

    /// Return real `f64` values for a trace by name (or magnitude if complex).
    pub fn trace_real(&self, name: &str) -> Result<Vec<f64>, SignalError> {
        let tr = self
            .find_trace(name)
            .ok_or_else(|| SignalError::TraceNotFound(name.to_string()))?;
        Ok(match &tr.values {
            TraceValues::Real(v) => v.clone(),
            TraceValues::Complex(_) => tr.values.magnitude(),
        })
    }
}

/// Sanitize a KiCad net name into a collision-free valid SPICE node identifier.
/// Crucially encodes `+` as `_pos_` and `-` as `_neg_` so split rails (`+12V`/`-12V`, `V+`/`V-`)
/// and differential pairs (`USB_D+`/`USB_D-`, `IN+`/`IN-`) NEVER short together!
#[must_use]
pub fn sanitize_node_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '+' => out.push_str("_pos_"),
            '-' => out.push_str("_neg_"),
            '/' => out.push_str("_s_"),
            c if c.is_ascii_alphanumeric() || c == '_' => out.push(c),
            _ => out.push('_'),
        }
    }
    if out.is_empty() {
        "n_unnamed".to_string()
    } else {
        out
    }
}

/// Container holding one or more plots parsed from a single or concatenated `.raw` file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SignalDatabase {
    pub plots: Vec<PlotData>,
}

impl SignalDatabase {
    #[must_use]
    pub fn primary(&self) -> Option<&PlotData> {
        self.plots.first()
    }
}

/// Min/max envelope decimation bucket that preserves 1-sample glitches and marks `NaN`/`Inf` gaps.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeBucket {
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
    pub has_gap: bool,
}

/// Decimates a contiguous `(x, y)` `f64` waveform slice over the full range into at most
/// `max_buckets` glitch-preserving min/max buckets. Handles both ascending and descending `x`.
#[must_use]
pub fn decimate_envelope(x: &[f64], y: &[f64], max_buckets: usize) -> Vec<EnvelopeBucket> {
    let n = x.len().min(y.len());
    if n == 0 || max_buckets == 0 {
        return Vec::new();
    }
    let lo = x[0].min(x[n - 1]);
    let hi = x[0].max(x[n - 1]);
    decimate_envelope_window(x, y, lo, hi, max_buckets)
}

/// Decimates `(x, y)` strictly within `[x_start, x_end]` using binary search for O(log N + visible)
/// performance, preserving 1-sample glitches and recording `NaN`/`±Inf` gaps cleanly.
/// Automatically handles descending `x` sweeps (e.g. negative PNP `.dc` sweeps).
#[must_use]
pub fn decimate_envelope_window(
    x: &[f64],
    y: &[f64],
    x_start: f64,
    x_end: f64,
    max_buckets: usize,
) -> Vec<EnvelopeBucket> {
    let n = x.len().min(y.len());
    if n == 0 || max_buckets == 0 || x_end < x_start {
        return Vec::new();
    }
    if n >= 2 && x[n - 1] < x[0] {
        let xr: Vec<f64> = x[..n].iter().rev().copied().collect();
        let yr: Vec<f64> = y[..n].iter().rev().copied().collect();
        return decimate_envelope_window(&xr, &yr, x_start, x_end, max_buckets);
    }

    let i0 = x[..n].partition_point(|&v| v < x_start).saturating_sub(1);
    let i1 = (x[..n].partition_point(|&v| v <= x_end) + 1).min(n);
    if i1 <= i0 {
        return Vec::new();
    }
    let slice_len = i1 - i0;
    if slice_len <= max_buckets {
        return (i0..i1)
            .map(|i| {
                let finite = y[i].is_finite() && x[i].is_finite();
                EnvelopeBucket {
                    x_min: x[i],
                    x_max: x[i],
                    y_min: if finite { y[i] } else { f64::NAN },
                    y_max: if finite { y[i] } else { f64::NAN },
                    has_gap: !finite,
                }
            })
            .collect();
    }

    let mut out = Vec::with_capacity(max_buckets);
    for b in 0..max_buckets {
        let s = i0 + (b * slice_len) / max_buckets;
        let e = (i0 + ((b + 1) * slice_len) / max_buckets)
            .max(s + 1)
            .min(i1);
        let mut y_min = f64::INFINITY;
        let mut y_max = f64::NEG_INFINITY;
        let mut has_gap = false;
        for &val in &y[s..e] {
            if val.is_finite() {
                if val < y_min {
                    y_min = val;
                }
                if val > y_max {
                    y_max = val;
                }
            } else {
                has_gap = true;
            }
        }
        let all_bad = !y_min.is_finite() || !y_max.is_finite();
        out.push(EnvelopeBucket {
            x_min: x[s],
            x_max: x[e - 1],
            y_min: if all_bad { f64::NAN } else { y_min },
            y_max: if all_bad { f64::NAN } else { y_max },
            has_gap,
        });
    }
    out
}

/// Safe auto-fit Y-axis bounds honoring flat-DC padding, blowup clamping, and Log `≤ 0` masking.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SafeAxisBounds {
    pub min: f64,
    pub max: f64,
    pub hidden_non_positive: usize,
    pub clamped_blowup: bool,
}

const BLOWUP_CLAMP: f64 = 1e18;

/// Compute safe Y-axis bounds with flat-DC `±5%` (min `±10 mV`) span, blowup clamping,
/// and Log-scale non-positive sample counting (`SRS §3.9`).
#[must_use]
pub fn compute_safe_y_bounds(y: &[f64], log_scale: bool) -> SafeAxisBounds {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut hidden_non_positive = 0_usize;
    let mut clamped_blowup = false;

    for &v in y {
        if !v.is_finite() {
            continue;
        }
        if v.abs() > BLOWUP_CLAMP {
            clamped_blowup = true;
            continue;
        }
        if log_scale && v <= 0.0 {
            hidden_non_positive += 1;
            continue;
        }
        if v < min {
            min = v;
        }
        if v > max {
            max = v;
        }
    }

    if !min.is_finite() || !max.is_finite() {
        return SafeAxisBounds {
            min: if log_scale { 1e-6 } else { -1.0 },
            max: 1.0,
            hidden_non_positive,
            clamped_blowup,
        };
    }

    if (max - min).abs() < 1e-12 * max.abs().max(1.0) {
        if log_scale {
            return SafeAxisBounds {
                min: (min * 0.5).max(1e-15),
                max: max * 2.0,
                hidden_non_positive,
                clamped_blowup,
            };
        }
        let pad = (min.abs() * 0.05).max(0.01); // ±5% or min ±10 mV
        return SafeAxisBounds {
            min: min - pad,
            max: max + pad,
            hidden_non_positive,
            clamped_blowup,
        };
    }

    SafeAxisBounds {
        min,
        max,
        hidden_non_positive,
        clamped_blowup,
    }
}

/// Resample a variable-timestep `.tran` or `.dc` waveform onto a strictly uniform `n_samples` grid
/// using piecewise-linear `f64` interpolation (`FR-DSP-01`). Supports descending `x` sweeps too.
#[must_use]
pub fn resample_uniform(x: &[f64], y: &[f64], n_samples: usize) -> (Vec<f64>, Vec<f64>) {
    let n = x.len().min(y.len());
    if n < 2 || n_samples < 2 {
        return (x[..n].to_vec(), y[..n].to_vec());
    }
    if x[n - 1] < x[0] {
        let xr: Vec<f64> = x[..n].iter().rev().copied().collect();
        let yr: Vec<f64> = y[..n].iter().rev().copied().collect();
        return resample_uniform(&xr, &yr, n_samples);
    }
    let t0 = x[0];
    let t1 = x[n - 1];
    if t1 <= t0 {
        return (x[..n].to_vec(), y[..n].to_vec());
    }
    let denom = u32::try_from(n_samples - 1).map_or(1.0, f64::from);
    let dt = (t1 - t0) / denom;
    let mut ux = Vec::with_capacity(n_samples);
    let mut uy = Vec::with_capacity(n_samples);
    let mut j = 0_usize;
    for i in 0..n_samples {
        let ti = t0 + dt * u32::try_from(i).map_or(0.0, f64::from);
        while j + 2 < n && x[j + 1] < ti {
            j += 1;
        }
        let dx = x[j + 1] - x[j];
        let val = if dx.abs() < 1e-30 {
            y[j]
        } else {
            let alpha = ((ti - x[j]) / dx).clamp(0.0, 1.0);
            y[j] + alpha * (y[j + 1] - y[j])
        };
        ux.push(ti);
        uy.push(val);
    }
    (ux, uy)
}

/// Align a waveform so its first `50%` midpoint rising (or falling) edge sits at `t = 0.0`.
#[must_use]
pub fn align_edge_to_zero(x: &[f64], y: &[f64], rising: bool) -> Vec<f64> {
    let n = x.len().min(y.len());
    if n < 2 {
        return x[..n].to_vec();
    }
    let bounds = compute_safe_y_bounds(&y[..n], false);
    let mid = 0.5 * (bounds.min + bounds.max);
    for i in 0..(n - 1) {
        let crossed = if rising {
            y[i] < mid && y[i + 1] >= mid
        } else {
            y[i] > mid && y[i + 1] <= mid
        };
        if crossed {
            let dy = y[i + 1] - y[i];
            let frac = if dy.abs() < 1e-30 {
                0.0
            } else {
                (mid - y[i]) / dy
            };
            let t_cross = x[i] + frac * (x[i + 1] - x[i]);
            return x[..n].iter().map(|&t| t - t_cross).collect();
        }
    }
    x[..n].to_vec()
}

/// Compute clean `1 · 2 · 5` engineering grid tick positions across `[min, max]` (`SRS §3.4`).
#[must_use]
pub fn compute_125_ticks(min: f64, max: f64, target_ticks: usize) -> Vec<f64> {
    if !min.is_finite() || !max.is_finite() || max <= min || target_ticks == 0 {
        return Vec::new();
    }
    let span = max - min;
    let approx_step = span / u32::try_from(target_ticks).map_or(5.0, f64::from);
    let mag = 10_f64.powf(approx_step.log10().floor());
    let norm = approx_step / mag;
    let nice_mult = if norm <= 1.5 {
        1.0
    } else if norm <= 3.5 {
        2.0
    } else if norm <= 7.5 {
        5.0
    } else {
        10.0
    };
    let step = nice_mult * mag;
    let first = (min / step).ceil() * step;
    let mut ticks = Vec::new();
    let mut v = first;
    let limit = max + step * 1e-6;
    while v <= limit && ticks.len() < 256 {
        let clean = if v.abs() < step * 1e-9 { 0.0 } else { v };
        ticks.push(clean);
        v += step;
    }
    ticks
}

/// Parse one or more concatenated SPICE `.raw` plots (both Binary and ASCII, Real and Complex).
pub fn parse_raw_reader<R: BufRead>(reader: &mut R) -> Result<SignalDatabase, SignalError> {
    let mut plots = Vec::new();

    loop {
        let mut title = String::new();
        let mut plot_name = String::new();
        let mut is_complex = false;
        let mut num_vars: usize = 0;
        let mut num_pts: usize = 0;
        let mut vars: Vec<(String, Unit)> = Vec::new();
        let mut in_vars = false;
        let mut is_binary = false;
        let mut saw_header = false;

        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("Title:") {
                saw_header = true;
                title = rest.trim().to_string();
                in_vars = false;
            } else if let Some(rest) = trimmed.strip_prefix("Plotname:") {
                saw_header = true;
                plot_name = rest.trim().to_string();
                in_vars = false;
            } else if let Some(rest) = trimmed.strip_prefix("Flags:") {
                is_complex = rest.to_ascii_lowercase().contains("complex");
                in_vars = false;
            } else if let Some(rest) = trimmed.strip_prefix("No. Variables:") {
                num_vars = rest
                    .trim()
                    .parse()
                    .map_err(|_| SignalError::MalformedRawfile(trimmed.to_string()))?;
                in_vars = false;
            } else if let Some(rest) = trimmed.strip_prefix("No. Points:") {
                num_pts = rest
                    .trim()
                    .parse()
                    .map_err(|_| SignalError::MalformedRawfile(trimmed.to_string()))?;
                in_vars = false;
            } else if trimmed == "Variables:" {
                in_vars = true;
            } else if trimmed == "Binary:" {
                is_binary = true;
                break;
            } else if trimmed == "Values:" {
                is_binary = false;
                break;
            } else if in_vars {
                let parts: Vec<&str> = trimmed.split_whitespace().collect();
                if parts.len() >= 3 {
                    let name = parts[1].to_string();
                    let unit = Unit::infer_from_spice(&name, parts[2]);
                    vars.push((name, unit));
                }
            }
        }

        if !saw_header {
            break;
        }
        if num_vars == 0 || vars.len() < num_vars {
            return Err(SignalError::MalformedRawfile(format!(
                "expected {num_vars} variables, found {}",
                vars.len()
            )));
        }

        let mut x = Vec::with_capacity(num_pts);
        let mut real_cols: Vec<Vec<f64>> = if is_complex {
            Vec::new()
        } else {
            (1..num_vars).map(|_| Vec::with_capacity(num_pts)).collect()
        };
        let mut cplx_cols: Vec<Vec<(f64, f64)>> = if is_complex {
            (1..num_vars).map(|_| Vec::with_capacity(num_pts)).collect()
        } else {
            Vec::new()
        };

        if is_binary {
            let mut buf8 = [0_u8; 8];
            let mut buf16 = [0_u8; 16];
            for _ in 0..num_pts {
                for v_idx in 0..num_vars {
                    if is_complex {
                        reader.read_exact(&mut buf16)?;
                        let re = f64::from_le_bytes(buf16[0..8].try_into().unwrap_or([0; 8]));
                        let im = f64::from_le_bytes(buf16[8..16].try_into().unwrap_or([0; 8]));
                        if v_idx == 0 {
                            x.push(re);
                        } else {
                            cplx_cols[v_idx - 1].push((re, im));
                        }
                    } else {
                        reader.read_exact(&mut buf8)?;
                        let val = f64::from_le_bytes(buf8);
                        if v_idx == 0 {
                            x.push(val);
                        } else {
                            real_cols[v_idx - 1].push(val);
                        }
                    }
                }
            }
        } else {
            let mut pt_read = 0_usize;
            while pt_read < num_pts {
                let mut v_idx = 0_usize;
                while v_idx < num_vars {
                    line.clear();
                    let n = reader.read_line(&mut line)?;
                    if n == 0 {
                        return Err(SignalError::MalformedRawfile(
                            "unexpected EOF in ASCII Values block".to_string(),
                        ));
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    // First variable line starts with `<point_index>\t<val>`
                    let val_tok = if v_idx == 0 {
                        trimmed.split_whitespace().nth(1).unwrap_or(trimmed)
                    } else {
                        trimmed
                    };
                    if is_complex {
                        let (re_s, im_s) = val_tok.split_once(',').ok_or_else(|| {
                            SignalError::MalformedRawfile(format!("expected re,im got `{val_tok}`"))
                        })?;
                        let re: f64 = re_s
                            .trim()
                            .parse()
                            .map_err(|_| SignalError::MalformedRawfile(val_tok.to_string()))?;
                        let im: f64 = im_s
                            .trim()
                            .parse()
                            .map_err(|_| SignalError::MalformedRawfile(val_tok.to_string()))?;
                        if v_idx == 0 {
                            x.push(re);
                        } else {
                            cplx_cols[v_idx - 1].push((re, im));
                        }
                    } else {
                        let val: f64 = val_tok
                            .parse()
                            .map_err(|_| SignalError::MalformedRawfile(val_tok.to_string()))?;
                        if v_idx == 0 {
                            x.push(val);
                        } else {
                            real_cols[v_idx - 1].push(val);
                        }
                    }
                    v_idx += 1;
                }
                pt_read += 1;
            }
        }

        let (x_name, x_unit) = vars[0].clone();
        let traces: Vec<Trace> = if is_complex {
            vars.into_iter()
                .skip(1)
                .zip(cplx_cols)
                .enumerate()
                .map(|(idx, ((name, unit), values))| Trace {
                    id: TraceId(u32::try_from(idx).unwrap_or(u32::MAX)),
                    name,
                    unit,
                    values: TraceValues::Complex(values),
                })
                .collect()
        } else {
            vars.into_iter()
                .skip(1)
                .zip(real_cols)
                .enumerate()
                .map(|(idx, ((name, unit), values))| Trace {
                    id: TraceId(u32::try_from(idx).unwrap_or(u32::MAX)),
                    name,
                    unit,
                    values: TraceValues::Real(values),
                })
                .collect()
        };

        plots.push(PlotData {
            title,
            plot_name,
            is_complex,
            x_name,
            x_unit,
            x,
            traces,
        });
    }

    Ok(SignalDatabase { plots })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn noise_from_tiny_last_steps_is_dropped() {
        let run = |x: &[f64], y: &[f64]| PlotData {
            title: String::new(),
            plot_name: "tran1".into(),
            is_complex: false,
            x_name: "time".into(),
            x_unit: Unit::Second,
            x: x.to_vec(),
            traces: vec![Trace {
                id: TraceId(0),
                name: "v(a)".into(),
                unit: Unit::Volt,
                values: TraceValues::Real(y.to_vec()),
            }],
        };
        let stop = 2e-3;
        let mut p = run(
            &[0.0, 1e-3, stop - 1e-12, stop - 1e-14, stop],
            &[5.0, 5.0, 5.0, 7.0, -40.0],
        );
        p.drop_end_sliver();
        assert_eq!(p.x, [0.0, 1e-3, stop]);
        assert_eq!(p.traces[0].values, TraceValues::Real(vec![5.0; 3]));

        let mut good = run(&[0.0, 1e-3, stop], &[1.0, 2.0, 3.0]);
        good.drop_end_sliver();
        assert_eq!(good.x.len(), 3);
    }

    #[test]
    fn parses_multi_plot_ascii_and_binary_complex_rawfiles() {
        let ascii = "\
Title: Multi-step test
Plotname: Transient Analysis
Flags: real
No. Variables: 2
No. Points: 3
Variables:
\t0\ttime\ttime
\t1\tv(/vout)\tvoltage
Values:
0\t0.0
\t0.0
1\t1.0e-3
\t2.5
2\t2.0e-3
\t5.0
Title: Second step
Plotname: Transient Analysis
Flags: real
No. Variables: 2
No. Points: 2
Variables:
\t0\ttime\ttime
\t1\tv(/vout)\tvoltage
Values:
0\t0.0
\t1.0
1\t1.0e-3
\t3.3
";
        let db = parse_raw_reader(&mut Cursor::new(ascii.as_bytes())).unwrap();
        assert_eq!(db.plots.len(), 2);
        assert_eq!(db.plots[0].x.len(), 3);
        assert_eq!(db.plots[0].find_trace("V(/VOUT)").unwrap().unit, Unit::Volt);
        assert!((db.plots[1].trace_real("v(/vout)").unwrap()[1] - 3.3).abs() < 1e-12);

        // Complex binary rawfile (.ac)
        let mut bin = Vec::new();
        bin.extend_from_slice(
            b"Title: AC\nPlotname: AC Analysis\nFlags: complex\nNo. Variables: 2\nNo. Points: 2\nVariables:\n\t0\tfrequency\tfrequency\n\t1\tv(/vout)\tvoltage\nBinary:\n",
        );
        for &(f, re, im) in &[(100.0_f64, 1.0_f64, 0.0_f64), (1000.0, 0.5, -0.5)] {
            bin.extend_from_slice(&f.to_le_bytes());
            bin.extend_from_slice(&0.0_f64.to_le_bytes());
            bin.extend_from_slice(&re.to_le_bytes());
            bin.extend_from_slice(&im.to_le_bytes());
        }
        let ac = parse_raw_reader(&mut Cursor::new(bin)).unwrap();
        assert_eq!(ac.plots.len(), 1);
        assert!(ac.plots[0].is_complex);
        let mag = ac.plots[0].traces[0].values.magnitude();
        assert!((mag[0] - 1.0).abs() < 1e-12);
        assert!((mag[1] - 0.5_f64.hypot(-0.5)).abs() < 1e-12);
        let ph = ac.plots[0].traces[0].values.phase_deg_unwrapped();
        assert!((ph[1] + 45.0).abs() < 1e-9);
    }

    #[test]
    fn handles_nan_flat_dc_blowup_log_and_125_ticks() {
        let flat = compute_safe_y_bounds(&[3.3, 3.3, 3.3], false);
        assert!(flat.max > 3.3 && flat.min < 3.3);

        let log_b = compute_safe_y_bounds(&[-1.0, 0.0, 1e-3, 10.0, 1e308, f64::NAN], true);
        assert_eq!(log_b.hidden_non_positive, 2);
        assert!(log_b.clamped_blowup);
        assert!((log_b.min - 1e-3).abs() < 1e-12);
        assert!((log_b.max - 10.0).abs() < 1e-12);

        let ticks = compute_125_ticks(0.0, 5.0, 5);
        assert!(ticks.contains(&0.0));
        assert!(ticks.contains(&5.0));

        let x = [0.0, 1.0, 2.0, 3.0];
        let y = [0.0, f64::NAN, 1.0, 2.0];
        let b = decimate_envelope(&x, &y, 4);
        assert!(b[1].has_gap);
    }

    #[test]
    fn resamples_variable_step_and_aligns_edge() {
        let x = [0.0, 0.1e-3, 0.5e-3, 1.0e-3];
        let y = [0.0, 0.0, 5.0, 5.0];
        let (ux, uy) = resample_uniform(&x, &y, 11);
        assert_eq!(ux.len(), 11);
        assert!((ux[5] - 0.5e-3).abs() < 1e-12);
        assert!((uy[5] - 5.0).abs() < 1e-12);

        let aligned = align_edge_to_zero(&x, &y, true);
        // 50% (2.5V) happens halfway between 0.1ms and 0.5ms -> 0.3ms
        assert!((aligned[0] + 0.3e-3).abs() < 1e-12);
    }
}
