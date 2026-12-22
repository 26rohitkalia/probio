//! Pure double-precision (`f64`) electrical domain types, Data-Oriented Design (DOD)
//! typed entity IDs, and zero-UI DSP primitives for Probio.

/// Strongly typed arena index for a schematic component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ComponentId(pub u32);

/// Strongly typed arena index for a logical electrical net.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NetId(pub u32);

/// Strongly typed arena index for a schematic wire segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WireId(pub u32);

/// Strongly typed arena index for a component pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PinId(pub u32);

/// Strongly typed arena index for a simulation waveform trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TraceId(pub u32);

/// Fundamental physical units tracked across expressions, waveforms, and measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unit {
    Dimensionless,
    Volt,
    Ampere,
    Watt,
    Ohm,
    Farad,
    Henry,
    Second,
    Hertz,
    Decibel,
    Degree,
    Celsius,
}

/// Min/max envelope decimation bucket that preserves 1-sample glitches across large datasets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnvelopeBucket {
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
}

/// Decimates a contiguous `(x, y)` `f64` waveform slice into at most `max_buckets`
/// glitch-preserving min/max buckets.
#[must_use]
pub fn decimate_envelope(x: &[f64], y: &[f64], max_buckets: usize) -> Vec<EnvelopeBucket> {
    let n = x.len().min(y.len());
    if n == 0 || max_buckets == 0 {
        return Vec::new();
    }
    if n <= max_buckets {
        return (0..n)
            .map(|i| EnvelopeBucket {
                x_min: x[i],
                x_max: x[i],
                y_min: y[i],
                y_max: y[i],
            })
            .collect();
    }

    let mut out = Vec::with_capacity(max_buckets);
    for b in 0..max_buckets {
        let start = (b * n) / max_buckets;
        let end = (((b + 1) * n) / max_buckets).max(start + 1).min(n);
        let mut y_min = f64::INFINITY;
        let mut y_max = f64::NEG_INFINITY;
        for &val in &y[start..end] {
            if val < y_min {
                y_min = val;
            }
            if val > y_max {
                y_max = val;
            }
        }
        out.push(EnvelopeBucket {
            x_min: x[start],
            x_max: x[end - 1],
            y_min,
            y_max,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_decimation_preserves_single_sample_glitch() {
        let n = 100_000_u32;
        let x: Vec<f64> = (0..n).map(|i| f64::from(i) * 1e-9).collect();
        let mut y: Vec<f64> = (0..n).map(|i| (f64::from(i) * 0.01).sin()).collect();
        y[54_321] = 42.0;

        let buckets = decimate_envelope(&x, &y, 800);
        assert_eq!(buckets.len(), 800);
        let peak = buckets
            .iter()
            .map(|b| b.y_max)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!((peak - 42.0).abs() < 1e-12);
    }
}
