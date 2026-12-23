//! Offline pure double-precision (`f64`) electrical engineering design calculators (`FR-SIM-16`).
//!
//! Zero UI or OS dependencies — shared identically by `probio-desktop`, `probio-cli`, and `probio mcp`.

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

use crate::value::{format_engineering, ESeries};
use crate::Unit;

/// Result of an RC low-pass / high-pass filter calculation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RcFilterResult {
    pub r_ohm: f64,
    pub c_farad: f64,
    pub cutoff_hz: f64,
    pub tau_s: f64,
    pub r_snapped_e24: f64,
    pub c_snapped_e24: f64,
    pub actual_cutoff_hz: f64,
    pub r_formatted: String,
    pub c_formatted: String,
    pub cutoff_formatted: String,
}

/// Result of an optimal E-series resistive voltage divider calculation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoltageDividerResult {
    pub v_in: f64,
    pub v_out_target: f64,
    pub r_top_ohm: f64,
    pub r_bot_ohm: f64,
    pub v_out_actual: f64,
    pub error_pct: f64,
    pub quiescent_current_a: f64,
    pub total_power_w: f64,
    pub r_top_formatted: String,
    pub r_bot_formatted: String,
    pub r_top_spice: String,
    pub r_bot_spice: String,
}

/// Result of a synchronous buck converter inductor & output capacitor calculation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuckConverterResult {
    pub duty_cycle: f64,
    pub l_ideal_h: f64,
    pub l_snapped_e24_h: f64,
    pub i_ripple_a: f64,
    pub i_peak_a: f64,
    pub c_out_min_f: f64,
    pub c_out_snapped_e24_f: f64,
    pub l_formatted: String,
    pub l_spice: String,
    pub c_out_formatted: String,
    pub c_out_spice: String,
}

/// Result of an inverting or non-inverting op-amp gain resistor pair calculation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpAmpGainResult {
    pub inverting: bool,
    pub target_gain: f64,
    pub r_in_ohm: f64,
    pub r_fb_ohm: f64,
    pub actual_gain: f64,
    pub gain_db: f64,
    pub error_pct: f64,
    pub r_in_formatted: String,
    pub r_fb_formatted: String,
    pub r_in_spice: String,
    pub r_fb_spice: String,
}

/// Result of an IPC-2221 copper trace width, resistance, and voltage-drop calculation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PcbTraceResult {
    pub width_mm: f64,
    pub width_mil: f64,
    pub area_mil2: f64,
    pub resistance_ohm_per_cm: f64,
    pub voltage_drop_v_per_cm: f64,
    pub power_loss_w_per_cm: f64,
}

/// Format a positive `f64` cleanly for SPICE/KiCad component values (e.g., `4.7k`, `100n`, `22u`).
#[must_use]
pub fn format_spice_value(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    let a = v.abs();
    let (scaled, suffix) = if a >= 1e9 {
        (v / 1e9, "G")
    } else if a >= 1e6 {
        (v / 1e6, "Meg")
    } else if a >= 1e3 {
        (v / 1e3, "k")
    } else if a >= 1.0 || a == 0.0 {
        (v, "")
    } else if a >= 1e-3 {
        (v * 1e3, "m")
    } else if a >= 1e-6 {
        (v * 1e6, "u")
    } else if a >= 1e-9 {
        (v * 1e9, "n")
    } else {
        (v * 1e12, "p")
    };
    let rounded = (scaled * 100.0).round() / 100.0;
    let s = format!("{rounded:.2}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}{suffix}")
}

/// Compute RC filter cutoff frequency (`f_c = 1 / (2*pi*R*C)`).
/// If `target_fc_hz` is `Some(fc)` and `r_ohm > 0`, solves `C` for that `f_c`;
/// else if `target_fc_hz` is `Some(fc)` and `c_farad > 0`, solves `R` for that `f_c`.
pub fn calc_rc_filter(
    r_ohm: f64,
    c_farad: f64,
    target_fc_hz: Option<f64>,
) -> Result<RcFilterResult, String> {
    let (r, c) = if let Some(fc) = target_fc_hz {
        if !fc.is_finite() || fc <= 0.0 {
            return Err("target cutoff frequency must be positive".to_string());
        }
        if c_farad > 0.0 && c_farad.is_finite() {
            (1.0 / (2.0 * PI * fc * c_farad), c_farad)
        } else if r_ohm > 0.0 && r_ohm.is_finite() {
            (r_ohm, 1.0 / (2.0 * PI * fc * r_ohm))
        } else {
            // Default to 10 nF anchor and solve R cleanly
            let c_def = 10e-9;
            (1.0 / (2.0 * PI * fc * c_def), c_def)
        }
    } else {
        if !r_ohm.is_finite() || r_ohm <= 0.0 || !c_farad.is_finite() || c_farad <= 0.0 {
            return Err("R and C must both be positive finite values".to_string());
        }
        (r_ohm, c_farad)
    };

    let tau_s = r * c;
    let cutoff_hz = 1.0 / (2.0 * PI * tau_s);
    let r_snapped = ESeries::E24.snap(r);
    let c_snapped = ESeries::E24.snap(c);
    let actual_cutoff_hz = 1.0 / (2.0 * PI * r_snapped * c_snapped);

    Ok(RcFilterResult {
        r_ohm: r,
        c_farad: c,
        cutoff_hz,
        tau_s,
        r_snapped_e24: r_snapped,
        c_snapped_e24: c_snapped,
        actual_cutoff_hz,
        r_formatted: format_engineering(r_snapped, Unit::Ohm),
        c_formatted: format_engineering(c_snapped, Unit::Farad),
        cutoff_formatted: format_engineering(actual_cutoff_hz, Unit::Hertz),
    })
}

/// Find the optimal standard E-series `(R_top, R_bot)` resistor pair for a voltage divider.
pub fn calc_voltage_divider(
    v_in: f64,
    v_out_target: f64,
    r_total_target: f64,
    series: ESeries,
) -> Result<VoltageDividerResult, String> {
    if !v_in.is_finite() || v_in <= 0.0 {
        return Err("Vin must be positive".to_string());
    }
    if !v_out_target.is_finite() || v_out_target <= 0.0 || v_out_target >= v_in {
        return Err("Vout target must satisfy 0 < Vout < Vin".to_string());
    }
    let r_tot = if r_total_target.is_finite() && r_total_target >= 10.0 {
        r_total_target
    } else {
        20_000.0
    };

    let ratio = v_out_target / v_in;
    let r_bot_ideal = r_tot * ratio;
    let r_top_ideal = r_tot * (1.0 - ratio);

    // Search a local window of standard E-series steps around ideal R_bot and R_top for best ratio
    let mut best_rt = series.snap(r_top_ideal);
    let mut best_rb = series.snap(r_bot_ideal);
    let mut best_err = f64::INFINITY;

    for step_b in -18_i32..=18 {
        let rb = series.step(r_bot_ideal, step_b);
        if rb <= 0.0 || !rb.is_finite() {
            continue;
        }
        let rt_exact = rb * (1.0 - ratio) / ratio;
        let rt = series.snap(rt_exact);
        if rt <= 0.0 || !rt.is_finite() {
            continue;
        }
        let v_act = v_in * rb / (rt + rb);
        let rel_err = ((v_act - v_out_target) / v_out_target).abs();
        // Slight tie-breaker toward keeping total resistance near requested target
        let scale_pen = 1e-4 * (((rt + rb) / r_tot).ln().abs());
        let score = rel_err + scale_pen;
        if score < best_err {
            best_err = score;
            best_rt = rt;
            best_rb = rb;
        }
    }

    let v_out_actual = v_in * best_rb / (best_rt + best_rb);
    let error_pct = ((v_out_actual - v_out_target) / v_out_target) * 100.0;
    let quiescent_current_a = v_in / (best_rt + best_rb);
    let total_power_w = v_in * quiescent_current_a;

    Ok(VoltageDividerResult {
        v_in,
        v_out_target,
        r_top_ohm: best_rt,
        r_bot_ohm: best_rb,
        v_out_actual,
        error_pct,
        quiescent_current_a,
        total_power_w,
        r_top_formatted: format_engineering(best_rt, Unit::Ohm),
        r_bot_formatted: format_engineering(best_rb, Unit::Ohm),
        r_top_spice: format_spice_value(best_rt),
        r_bot_spice: format_spice_value(best_rb),
    })
}

/// Compute synchronous buck converter duty cycle, inductance, peak current, and output capacitance.
pub fn calc_buck_converter(
    v_in: f64,
    v_out: f64,
    i_out: f64,
    f_sw_hz: f64,
    ripple_ratio: f64,
    v_ripple_target: f64,
) -> Result<BuckConverterResult, String> {
    if !v_in.is_finite() || v_in <= 0.0 || !v_out.is_finite() || v_out <= 0.0 || v_out >= v_in {
        return Err("Buck converter requires 0 < Vout < Vin".to_string());
    }
    if !i_out.is_finite() || i_out <= 0.0 || !f_sw_hz.is_finite() || f_sw_hz <= 0.0 {
        return Err("Iout and switching frequency must be positive".to_string());
    }
    let rr = if ripple_ratio.is_finite() && ripple_ratio > 0.02 && ripple_ratio < 1.5 {
        ripple_ratio
    } else {
        0.30
    };
    let dv = if v_ripple_target.is_finite() && v_ripple_target > 1e-6 {
        v_ripple_target
    } else {
        (v_out * 0.01).max(0.01)
    };

    let duty = v_out / v_in;
    let i_ripple_target = i_out * rr;
    let l_ideal = (v_in - v_out) * duty / (f_sw_hz * i_ripple_target);
    let l_snapped = ESeries::E24.snap(l_ideal).max(1e-9);
    let i_ripple_actual = (v_in - v_out) * duty / (f_sw_hz * l_snapped);
    let i_peak = i_out + 0.5 * i_ripple_actual;
    let c_out_min = i_ripple_actual / (8.0 * f_sw_hz * dv);
    let c_out_snapped = ESeries::E24.snap(c_out_min).max(1e-12);

    Ok(BuckConverterResult {
        duty_cycle: duty,
        l_ideal_h: l_ideal,
        l_snapped_e24_h: l_snapped,
        i_ripple_a: i_ripple_actual,
        i_peak_a: i_peak,
        c_out_min_f: c_out_min,
        c_out_snapped_e24_f: c_out_snapped,
        l_formatted: format_engineering(l_snapped, Unit::Henry),
        l_spice: format_spice_value(l_snapped),
        c_out_formatted: format_engineering(c_out_snapped, Unit::Farad),
        c_out_spice: format_spice_value(c_out_snapped),
    })
}

/// Compute optimal E-series feedback resistor pair for inverting or non-inverting op-amp gain.
pub fn calc_opamp_gain(
    target_gain: f64,
    inverting: bool,
    r_in_target: f64,
    series: ESeries,
) -> Result<OpAmpGainResult, String> {
    let mag = target_gain.abs();
    if !mag.is_finite() || mag <= 0.0 {
        return Err("target gain magnitude must be positive".to_string());
    }
    if !inverting && mag <= 1.0 {
        return Err("non-inverting gain must be > 1.0 (use unity follower for 1.0)".to_string());
    }
    let rin_anchor = if r_in_target.is_finite() && r_in_target >= 100.0 {
        r_in_target
    } else {
        10_000.0
    };
    let ratio_target = if inverting { mag } else { mag - 1.0 };

    let mut best_rin = series.snap(rin_anchor);
    let mut best_rfb = series.snap(best_rin * ratio_target);
    let mut best_err = f64::INFINITY;

    for step_in in -16_i32..=16 {
        let rin = series.step(rin_anchor, step_in);
        if rin <= 0.0 || !rin.is_finite() {
            continue;
        }
        let rfb = series.snap(rin * ratio_target);
        if rfb <= 0.0 || !rfb.is_finite() {
            continue;
        }
        let g_mag = if inverting {
            rfb / rin
        } else {
            1.0 + rfb / rin
        };
        let rel_err = ((g_mag - mag) / mag).abs();
        let score = rel_err + 1e-4 * (rin / rin_anchor).ln().abs();
        if score < best_err {
            best_err = score;
            best_rin = rin;
            best_rfb = rfb;
        }
    }

    let actual_mag = if inverting {
        best_rfb / best_rin
    } else {
        1.0 + best_rfb / best_rin
    };
    let actual_gain = if inverting { -actual_mag } else { actual_mag };
    let error_pct = ((actual_mag - mag) / mag) * 100.0;
    let gain_db = 20.0 * actual_mag.log10();

    Ok(OpAmpGainResult {
        inverting,
        target_gain: if inverting { -mag } else { mag },
        r_in_ohm: best_rin,
        r_fb_ohm: best_rfb,
        actual_gain,
        gain_db,
        error_pct,
        r_in_formatted: format_engineering(best_rin, Unit::Ohm),
        r_fb_formatted: format_engineering(best_rfb, Unit::Ohm),
        r_in_spice: format_spice_value(best_rin),
        r_fb_spice: format_spice_value(best_rfb),
    })
}

/// Compute IPC-2221 copper trace width, resistance per cm, voltage drop, and power loss.
pub fn calc_pcb_trace(
    current_a: f64,
    temp_rise_c: f64,
    copper_oz: f64,
    external_layer: bool,
) -> Result<PcbTraceResult, String> {
    if !current_a.is_finite() || current_a <= 0.0 {
        return Err("current must be positive".to_string());
    }
    if !temp_rise_c.is_finite() || temp_rise_c <= 0.0 {
        return Err("temperature rise must be positive".to_string());
    }
    if !copper_oz.is_finite() || copper_oz <= 0.0 {
        return Err("copper weight (oz) must be positive".to_string());
    }

    // IPC-2221 empirical constants: A = (I / (k * dT^0.44))^(1/0.725) [mils^2]
    let k = if external_layer { 0.048 } else { 0.024 };
    let area_mil2 = (current_a / (k * temp_rise_c.powf(0.44))).powf(1.0 / 0.725);
    let thickness_mil = copper_oz * 1.378; // 1 oz Cu ≈ 35 µm ≈ 1.378 mil
    let width_mil = area_mil2 / thickness_mil;
    let width_mm = width_mil * 0.0254;

    // Copper resistivity at (25°C + temp_rise_c): rho = 1.724e-8 * (1 + 0.00393 * dT) Ohm·m
    let rho = 1.724e-8 * (1.0 + 0.00393 * temp_rise_c);
    let area_m2 = area_mil2 * (25.4e-6_f64).powi(2);
    let resistance_ohm_per_cm = rho * 0.01 / area_m2;
    let voltage_drop_v_per_cm = current_a * resistance_ohm_per_cm;
    let power_loss_w_per_cm = current_a * voltage_drop_v_per_cm;

    Ok(PcbTraceResult {
        width_mm,
        width_mil,
        area_mil2,
        resistance_ohm_per_cm,
        voltage_drop_v_per_cm,
        power_loss_w_per_cm,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc_filter_computes_exact_cutoff_and_solves_from_target() {
        let r = calc_rc_filter(10_000.0, 10e-9, None).unwrap();
        assert!((r.cutoff_hz - 1591.5494).abs() < 0.01);
        assert!((r.tau_s - 1e-4).abs() < 1e-12);

        let solved = calc_rc_filter(0.0, 100e-9, Some(1000.0)).unwrap();
        assert!((solved.r_ohm - 1591.5494).abs() < 0.1);
        assert!((solved.r_snapped_e24 - 1600.0).abs() < 1e-6);
    }

    #[test]
    fn voltage_divider_hits_tight_e24_ratio() {
        let d = calc_voltage_divider(12.0, 3.3, 20_000.0, ESeries::E24).unwrap();
        assert!(
            d.error_pct.abs() < 1.0,
            "divider error too large: {}",
            d.error_pct
        );
        assert!(d.quiescent_current_a > 0.0 && d.total_power_w > 0.0);
    }

    #[test]
    fn buck_opamp_and_pcb_trace_calculators_are_physically_exact() {
        let b = calc_buck_converter(12.0, 3.3, 2.0, 500_000.0, 0.30, 0.02).unwrap();
        assert!((b.duty_cycle - 0.275).abs() < 1e-9);
        assert!(b.l_ideal_h > 5e-6 && b.l_ideal_h < 10e-6);
        assert!(b.i_peak_a > 2.0);

        let oa = calc_opamp_gain(10.0, false, 10_000.0, ESeries::E24).unwrap();
        assert!((oa.actual_gain - 10.0).abs() < 0.2);

        let tr = calc_pcb_trace(2.0, 10.0, 1.0, true).unwrap();
        assert!(tr.width_mm > 0.5 && tr.width_mm < 1.5);
        assert!(tr.resistance_ohm_per_cm > 0.0);
    }
}
