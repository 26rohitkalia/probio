//! `probio.toml` spec evaluation shared by the desktop app, `probio verify` and MCP.
//!
//! A hardware CI gate must never pass by accident, so every ambiguous spec fails with a reason:
//! unknown signals, missing limits, and units that do not match what was measured.

use std::collections::HashMap;

use probio_core::dsp::{analyze_bode_stability, measure_waveform};
use probio_core::expr::{evaluate_expression, SignalEnv};
use probio_core::signal::{PlotData, Trace, TraceValues};
use probio_core::value::{format_engineering, parse_engineering_value};
use probio_core::Unit;
use probio_kicad::SpecAssertion;
use serde::{Deserialize, Serialize};

use crate::deck::sanitize_node_name;

/// What an expression measured. Scalars have `min == max`; a waveform keeps both extremes so a
/// lower limit is checked against its lowest point, not its peak.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Measured {
    pub min: f64,
    pub max: f64,
    pub unit: Unit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpecResult {
    pub name: String,
    pub expression: String,
    pub measured: Option<Measured>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub pass: bool,
    pub diagnostic: Option<String>,
}

impl SpecResult {
    #[must_use]
    pub fn measured_text(&self) -> String {
        let value = self.measured.map(|m| {
            let lo = format_engineering(m.min, m.unit);
            let hi = format_engineering(m.max, m.unit);
            if lo == hi {
                hi
            } else {
                format!("{lo} .. {hi}")
            }
        });
        match (value, &self.diagnostic) {
            (Some(v), None) => v,
            (Some(v), Some(d)) => format!("{v} (ERR: {d})"),
            (None, Some(d)) => format!("ERR: {d}"),
            (None, None) => "N/A".to_string(),
        }
    }
}

/// The analysis a spec has to be measured in, or `None` if any will do.
///
/// Bandwidth and phase margin only exist in AC, so those say `ac` even when the file does not.
pub fn required_analysis(spec: &SpecAssertion) -> Result<Option<&'static str>, String> {
    if let Some(name) = spec.analysis.as_deref() {
        return ["op", "tran", "ac"]
            .into_iter()
            .find(|known| known.eq_ignore_ascii_case(name.trim()))
            .map(Some)
            .ok_or_else(|| {
                format!(
                    "`{}`: unknown analysis `{name}` (use `op`, `tran` or `ac`)",
                    spec.name
                )
            });
    }
    let expr = spec.expression.trim().to_ascii_lowercase();
    Ok((expr.starts_with("bw(") || expr.starts_with("pm(")).then_some("ac"))
}

/// Whether a spec is about this kind of result. A misspelt analysis counts, so that it is seen.
#[must_use]
pub fn applies_to(spec: &SpecAssertion, plot: &PlotData) -> bool {
    let ran = if plot.is_complex {
        "ac"
    } else if plot.x.len() <= 1 {
        "op"
    } else {
        "tran"
    };
    required_analysis(spec).map_or(true, |needed| needed.map_or(true, |a| a == ran))
}

#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn check_spec(
    spec: &SpecAssertion,
    plot: &PlotData,
    ammeter_branches: &HashMap<String, String>,
) -> SpecResult {
    let mut result = SpecResult {
        name: spec.name.clone(),
        expression: spec.expression.clone(),
        measured: None,
        min: spec.min,
        max: spec.max,
        pass: false,
        diagnostic: None,
    };
    if let Err(e) = required_analysis(spec) {
        result.diagnostic = Some(e);
        return result;
    }
    let measured = match measure(plot, ammeter_branches, &spec.expression) {
        Ok(m) => m,
        Err(e) => {
            result.diagnostic = Some(e);
            return result;
        }
    };
    result.measured = Some(measured);

    if spec.min.is_none() && spec.max.is_none() {
        result.diagnostic = Some("no `min` or `max` set, so nothing is checked".to_string());
        return result;
    }
    let scale = match limit_scale(spec.unit.as_deref(), measured.unit) {
        Ok(s) => s,
        Err(e) => {
            result.diagnostic = Some(e);
            return result;
        }
    };
    result.min = spec.min.map(|v| v * scale);
    result.max = spec.max.map(|v| v * scale);
    result.pass = result.min.map_or(true, |lo| measured.min >= lo)
        && result.max.map_or(true, |hi| measured.max <= hi);
    result
}

/// Factor that converts the spec's limits to base units (`mV` -> `0.001`).
fn limit_scale(declared: Option<&str>, measured: Unit) -> Result<f64, String> {
    let Some(text) = declared.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(1.0);
    };
    let parsed = parse_engineering_value(&format!("1{text}"))
        .map_err(|_| format!("unknown unit `{text}`"))?;
    let scale = if parsed.spice_milli_mega_hazard {
        1e6 // `MHz` in a spec means mega, unlike in a SPICE deck
    } else {
        parsed.value
    };
    match parsed.unit {
        Some(Unit::Percent) if measured == Unit::Percent => Ok(1.0),
        Some(u) if u == measured => Ok(scale),
        Some(Unit::Percent) if measured == Unit::Dimensionless => Ok(0.01),
        Some(_) if measured == Unit::Dimensionless => Ok(scale), // unit lost in arithmetic
        _ => Err(format!(
            "spec unit is `{text}` but the expression measures `{}`",
            measured.symbol()
        )),
    }
}

fn find_exact_trace<'a>(
    plot: &'a PlotData,
    raw_name: &str,
    ammeter_branches: &HashMap<String, String>,
) -> Option<&'a Trace> {
    let clean = raw_name.trim();
    if let Some(t) = plot.find_trace(clean) {
        return Some(t);
    }
    // `V(out)` is how a net is written, `out` how it is plotted.
    let clean = clean
        .strip_suffix(')')
        .and_then(|s| s.strip_prefix("v(").or_else(|| s.strip_prefix("V(")))
        .filter(|net| !net.contains(['(', ',']))
        .map_or(clean, str::trim);
    let sp = sanitize_node_name(clean);
    if let Some(t) = plot
        .find_trace(&sp)
        .or_else(|| plot.find_trace(&format!("v({sp})")))
        .or_else(|| plot.find_trace(&format!("v({clean})")))
    {
        return Some(t);
    }
    // Check Kirchhoff ammeter current map for component references (e.g. `i(R1)` or `R1`)
    for (refdes, branch) in ammeter_branches {
        if refdes.eq_ignore_ascii_case(clean) {
            if let Some(t) = plot.find_trace(branch) {
                return Some(t);
            }
        }
    }
    plot.find_trace(&format!("v_am_{}#branch", sp.to_ascii_lowercase()))
        .or_else(|| plot.find_trace(&format!("{}#branch", sp.to_ascii_lowercase())))
}

/// Measure one expression. Never falls back to an unrelated trace on a typo.
fn measure(
    plot: &PlotData,
    ammeter_branches: &HashMap<String, String>,
    expr: &str,
) -> Result<Measured, String> {
    let trimmed = expr.trim();
    let lower = trimmed.to_ascii_lowercase();
    let call = lower
        .strip_suffix(')')
        .and_then(|s| s.split_once('('))
        .map(|(f, arg)| (f.trim(), arg.trim()));

    let (metric, inner) = match call {
        Some(("vpp" | "pp", arg)) => ("vpp", arg),
        Some(("vrms" | "rms" | "irms", arg)) => ("rms", arg),
        Some(("vmax" | "max", arg)) => ("max", arg),
        Some(("vmin" | "min", arg)) => ("min", arg),
        Some(("vavg" | "avg", arg)) => ("avg", arg),
        Some(("imax", arg)) => ("peak", arg),
        Some((f @ ("dc" | "bw" | "pm" | "freq" | "duty" | "rise" | "fall" | "overshoot"), arg)) => {
            (f, arg)
        }
        // Everything else, including plain `V(x)` and `I(x)`, is a whole waveform.
        _ => return measure_expression(plot, ammeter_branches, trimmed),
    };

    // `max(V(out) - V(in))`: the argument is itself an expression.
    let target = find_exact_trace(plot, inner, ammeter_branches);
    if metric == "bw" || metric == "pm" {
        let target =
            target.ok_or_else(|| format!("trace `{inner}` not found in simulation output"))?;
        return measure_bode(plot, target, metric, inner);
    }
    let (ys, unit) = match target {
        Some(t) => (real_values(t), t.unit),
        None if inner.contains('(') => evaluate_waveform(plot, ammeter_branches, inner)?,
        None => return Err(format!("trace `{inner}` not found in simulation output")),
    };
    let first = *ys
        .first()
        .ok_or_else(|| format!("trace `{inner}` has zero samples"))?;
    let timing = matches!(metric, "freq" | "duty" | "rise" | "fall" | "overshoot");
    if timing && (plot.is_complex || plot.x_unit != Unit::Second || ys.len() < 2) {
        return Err(format!(
            "`{metric}(...)` needs a signal over time, so a `tran` run"
        ));
    }
    if ys.len() == 1 || metric == "dc" {
        return Ok(scalar(first, unit));
    }
    let m = measure_waveform(&plot.x, &ys).map_err(|e| e.to_string())?;
    if timing {
        // `None` is never a pass: a clock that stopped has no frequency to be in range.
        let (value, unit, missing) = match metric {
            "freq" => (m.freq_hz, Unit::Hertz, "does not repeat"),
            "duty" => (
                m.duty_cycle.map(|d| d * 100.0),
                Unit::Percent,
                "does not repeat",
            ),
            "rise" => (m.rise_time_s, Unit::Second, "has no rising edge"),
            "fall" => (m.fall_time_s, Unit::Second, "has no falling edge"),
            // Settling without going beyond is what an overshoot limit asks for.
            _ => (
                m.overshoot_pct
                    .or_else(|| settles(&plot.x, &ys).then_some(0.0)),
                Unit::Percent,
                "does not settle",
            ),
        };
        return value
            .map(|v| scalar(v, unit))
            .ok_or_else(|| format!("`{inner}` {missing}"));
    }
    let value = match metric {
        "vpp" => m.vpp,
        "rms" => m.rms,
        "min" => m.min,
        "avg" => m.mean,
        "peak" => m.max.abs().max(m.min.abs()),
        _ => m.max,
    };
    Ok(scalar(value, unit))
}

/// Whether a signal stays near one level in the last quarter of the run.
fn settles(x: &[f64], ys: &[f64]) -> bool {
    let (Some(start), Some(end)) = (x.first(), x.last()) else {
        return false;
    };
    let tail = x.partition_point(|&t| t < end - (end - start) / 4.0);
    let swing = |v: &[f64]| {
        let lo = v.iter().copied().fold(f64::INFINITY, f64::min);
        v.iter().copied().fold(f64::NEG_INFINITY, f64::max) - lo
    };
    let whole = swing(ys);
    whole < 1e-12 || ys.get(tail..).is_some_and(|v| swing(v) < 0.25 * whole)
}

const fn scalar(value: f64, unit: Unit) -> Measured {
    Measured {
        min: value,
        max: value,
        unit,
    }
}

fn real_values(trace: &Trace) -> Vec<f64> {
    match &trace.values {
        TraceValues::Real(v) => v.clone(),
        TraceValues::Complex(_) => trace.values.magnitude(),
    }
}

fn measure_bode(
    plot: &PlotData,
    target: &Trace,
    metric: &str,
    name: &str,
) -> Result<Measured, String> {
    if !plot.is_complex {
        return Err(format!(
            "metric `{metric}(...)` requires `--analysis ac` complex sweep"
        ));
    }
    let stab = analyze_bode_stability(
        &plot.x,
        &target.values.magnitude_db(),
        &target.values.phase_deg_unwrapped(),
    );
    if metric == "bw" {
        stab.cutoff_minus_3db_hz
            .map(|hz| scalar(hz, Unit::Hertz))
            .ok_or_else(|| format!("no -3 dB cutoff found on `{name}`"))
    } else {
        stab.phase_margin_deg
            .map(|deg| scalar(deg, Unit::Degree))
            .ok_or_else(|| format!("no 0 dB gain crossover found on `{name}`"))
    }
}

fn evaluate_waveform(
    plot: &PlotData,
    ammeter_branches: &HashMap<String, String>,
    expr: &str,
) -> Result<(Vec<f64>, Unit), String> {
    let mut env = SignalEnv {
        x: plot.x.clone(),
        ..SignalEnv::default()
    };
    for tr in &plot.traces {
        let vals = real_values(tr);
        // What the net is called in the netlist works too, as in limits saved by older versions.
        let node = sanitize_node_name(&tr.name);
        if tr.unit == Unit::Volt && !node.eq_ignore_ascii_case(&tr.name) {
            env.insert(format!("v({node})"), tr.unit, vals.clone());
            env.insert(node, tr.unit, vals.clone());
        }
        env.insert(tr.name.clone(), tr.unit, vals.clone());
        if tr.unit == Unit::Volt {
            env.insert(format!("v({})", tr.name), tr.unit, vals);
        }
    }
    for (refdes, branch) in ammeter_branches {
        if let Some(tr) = plot.find_trace(branch) {
            env.insert(format!("i({refdes})"), Unit::Ampere, real_values(tr));
        }
    }
    let eval = evaluate_expression(expr, &env)
        .map_err(|e| format!("spec expression `{expr}` failed: {e}"))?;
    Ok((eval.values, eval.unit))
}

fn measure_expression(
    plot: &PlotData,
    ammeter_branches: &HashMap<String, String>,
    expr: &str,
) -> Result<Measured, String> {
    let (values, unit) = evaluate_waveform(plot, ammeter_branches, expr)?;
    if values.is_empty() || values.iter().any(|v| !v.is_finite()) {
        return Err(format!("`{expr}` has no finite result to check"));
    }
    Ok(Measured {
        min: values.iter().copied().fold(f64::INFINITY, f64::min),
        max: values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        unit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 5 V rail that sags to 1 V, and a 2 A current with a -3 A spike.
    fn plot() -> (PlotData, HashMap<String, String>) {
        let trace = |name: &str, unit, values: &[f64]| Trace {
            id: probio_core::TraceId(0),
            name: name.to_string(),
            unit,
            values: TraceValues::Real(values.to_vec()),
        };
        let plot = PlotData {
            title: String::new(),
            plot_name: "tran1".to_string(),
            is_complex: false,
            x_name: "time".to_string(),
            x_unit: Unit::Second,
            x: vec![0.0, 1.0, 2.0, 3.0],
            traces: vec![
                trace("vout", Unit::Volt, &[5.0, 5.0, 1.0, 5.0]),
                trace("v_am_r1#branch", Unit::Ampere, &[2.0, 2.0, -3.0, 2.0]),
            ],
        };
        let ammeters = HashMap::from([("R1".to_string(), "v_am_r1#branch".to_string())]);
        (plot, ammeters)
    }

    fn check(expr: &str, min: Option<f64>, max: Option<f64>, unit: Option<&str>) -> SpecResult {
        let (plot, ammeters) = plot();
        let spec = SpecAssertion {
            name: "t".to_string(),
            expression: expr.to_string(),
            min,
            max,
            unit: unit.map(str::to_string),
            analysis: None,
        };
        check_spec(&spec, &plot, &ammeters)
    }

    #[test]
    fn a_plain_signal_must_stay_inside_both_limits_all_the_time() {
        assert!(!check("V(vout)", Some(4.0), None, None).pass);
        assert!(check("V(vout)", Some(0.5), Some(5.5), None).pass);
        assert!(!check("I(R1)", Some(-2.5), None, None).pass);
        assert!(!check("V(vout) * 2", Some(4.0), None, None).pass);
    }

    #[test]
    fn metrics_have_short_and_long_names_and_accept_expressions() {
        assert!(check("max(V(vout))", Some(5.0), Some(5.0), None).pass);
        assert!(check("Vmin(vout)", Some(1.0), Some(1.0), None).pass);
        assert!(check("imax(R1)", Some(3.0), Some(3.0), Some("A")).pass);
        assert!(check("min(V(vout) - V(vout))", Some(0.0), Some(0.0), None).pass);
    }

    #[test]
    fn timing_is_measured_and_a_signal_without_it_fails() {
        let y: Vec<f64> = (0..4000)
            .map(|i| if i % 1000 < 300 { 5.0 } else { 0.0 })
            .collect();
        let (mut plot, ammeters) = plot();
        plot.x = (0..4000).map(|i| f64::from(i) * 1e-6).collect();
        plot.traces[0].values = TraceValues::Real(y);
        plot.traces.truncate(1);
        let check = |expression: &str, min, max, unit: Option<&str>| {
            let spec = SpecAssertion {
                name: "t".to_string(),
                expression: expression.to_string(),
                min: Some(min),
                max: Some(max),
                unit: unit.map(str::to_string),
                analysis: None,
            };
            check_spec(&spec, &plot, &ammeters)
        };
        assert!(check("freq(V(vout))", 0.99, 1.01, Some("kHz")).pass);
        assert!(check("duty(V(vout))", 29.0, 31.0, None).pass);
        assert!(check("duty(vout)", 29.0, 31.0, Some("%")).pass);
        assert!(check("rise(vout)", 0.0, 1.0, Some("us")).pass);
        let flat = check("freq(V(vout) - V(vout))", 0.0, 1e9, None);
        assert!(!flat.pass);
        assert!(flat.diagnostic.unwrap().contains("does not repeat"));
        plot.x_unit = Unit::Volt;
        assert!(
            !check_spec(
                &SpecAssertion {
                    name: "t".to_string(),
                    expression: "rise(vout)".to_string(),
                    min: Some(0.0),
                    max: None,
                    unit: None,
                    analysis: None,
                },
                &plot,
                &ammeters
            )
            .pass
        );
    }

    #[test]
    fn a_spec_without_limits_or_with_the_wrong_unit_fails() {
        assert!(!check("max(vout)", None, None, None).pass);
        let wrong = check("max(vout)", None, Some(9.0), Some("A"));
        assert!(!wrong.pass);
        assert!(wrong.diagnostic.unwrap().contains("measures `V`"));
        assert!(!check("max(vout)", None, Some(9.0), Some("bananas")).pass);
        assert!(!check("max(nope)", None, Some(9.0), None).pass);
    }

    #[test]
    fn a_net_is_found_as_it_is_written_and_as_it_is_plotted() {
        let (plot, ammeters) = plot();
        for name in ["vout", "V(vout)", "v( vout )"] {
            assert!(find_exact_trace(&plot, name, &ammeters).is_some(), "{name}");
        }
        assert!(find_exact_trace(&plot, "V(vout) - V(vout)", &ammeters).is_none());
    }

    #[test]
    fn a_spec_is_only_about_its_own_analysis() {
        let (tran, ammeters) = plot();
        let spec = |expression: &str, analysis: Option<&str>| SpecAssertion {
            name: "t".to_string(),
            expression: expression.to_string(),
            min: Some(0.0),
            max: None,
            unit: None,
            analysis: analysis.map(str::to_string),
        };
        assert!(applies_to(&spec("max(vout)", None), &tran));
        assert!(applies_to(&spec("max(vout)", Some("Tran")), &tran));
        assert!(!applies_to(&spec("max(vout)", Some("ac")), &tran));
        assert!(!applies_to(&spec("bw(vout)", None), &tran));

        // A typo must be reported, not quietly skipped.
        let typo = spec("max(vout)", Some("trans"));
        assert!(applies_to(&typo, &tran));
        let result = check_spec(&typo, &tran, &ammeters);
        assert!(!result.pass);
        assert!(result.diagnostic.unwrap().contains("unknown analysis"));
    }

    #[test]
    fn limits_are_read_in_the_declared_unit() {
        assert!(check("max(vout)", Some(4999.0), Some(5001.0), Some("mV")).pass);
        assert_eq!(limit_scale(Some("MHz"), Unit::Hertz), Ok(1e6));
        for (text, unit) in [
            ("V", Unit::Volt),
            ("deg", Unit::Degree),
            ("dB", Unit::Decibel),
        ] {
            assert_eq!(limit_scale(Some(text), unit), Ok(1.0), "{text}");
        }
    }
}
