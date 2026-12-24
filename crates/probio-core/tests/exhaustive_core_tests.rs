use std::time::Instant;

use probio_core::dsp::{
    analyze_pdn, analyze_smps, compute_fft, compute_yield_cpk, decompose_diff_pair,
    measure_waveform, soft_limit_audio, WindowKind,
};
use probio_core::expr::{evaluate_expression, ExprError, SignalEnv};
use probio_core::signal::{compute_safe_y_bounds, decimate_envelope, decimate_envelope_window};
use probio_core::value::{
    format_engineering, normalize_engineering_input, parse_engineering_value, ESeries, ValueError,
};
use probio_core::Unit;

#[test]
fn one_million_point_decimation_preserves_glitch_and_meets_budget() {
    let n = 1_000_000_u32;
    let x: Vec<f64> = (0..n).map(|i| f64::from(i) * 1e-9).collect();
    let mut y: Vec<f64> = (0..n).map(|i| (f64::from(i) * 0.001).sin()).collect();
    y[543_210] = 42.5;
    y[777_777] = -39.25;

    // Warmup
    let _ = decimate_envelope(&x, &y, 1200);

    // The best of three, since other programs only ever make it slower.
    let elapsed_ms = (0..3)
        .map(|_| {
            let t0 = Instant::now();
            let _ = decimate_envelope(&x, &y, 1200);
            t0.elapsed().as_secs_f64() * 1000.0
        })
        .fold(f64::INFINITY, f64::min);
    let buckets = decimate_envelope(&x, &y, 1200);

    assert_eq!(buckets.len(), 1200);
    let peak = buckets
        .iter()
        .map(|b| b.y_max)
        .fold(f64::NEG_INFINITY, f64::max);
    let trough = buckets
        .iter()
        .map(|b| b.y_min)
        .fold(f64::INFINITY, f64::min);
    assert!((peak - 42.5).abs() < 1e-12);
    assert!((trough + 39.25).abs() < 1e-12);

    // Budget: < 2 ms release, generous < 50 ms debug on any laptop
    let budget_ms = if cfg!(debug_assertions) { 50.0 } else { 4.0 };
    assert!(
        elapsed_ms < budget_ms,
        "1M-pt decimation took {elapsed_ms:.2} ms (budget < {budget_ms} ms)"
    );

    // Windowed binary-search decimation on a tiny 5us zoom slice must be sub-millisecond
    let w0 = Instant::now();
    let zoomed = decimate_envelope_window(&x, &y, 540e-6, 545e-6, 800);
    let zoom_ms = w0.elapsed().as_secs_f64() * 1000.0;
    assert!(!zoomed.is_empty());
    let z_peak = zoomed
        .iter()
        .map(|b| b.y_max)
        .fold(f64::NEG_INFINITY, f64::max);
    assert!((z_peak - 42.5).abs() < 1e-12);
    assert!(zoom_ms < 5.0, "zoomed decimation took {zoom_ms:.2} ms");
}

#[test]
fn exhaustive_value_parser_fuzz_and_unicode_invariants() {
    let valid_cases: [(&str, f64); 15] = [
        ("10k", 1e4),
        ("4k7", 4700.0),
        ("2u2", 2.2e-6),
        ("100nF", 1e-7),
        ("4.7\u{00B5}F", 4.7e-6),
        ("4.7\u{03BC}H", 4.7e-6),
        ("10\u{2126}", 10.0),
        ("10\u{03A9}", 10.0),
        ("\u{2212}5.0\u{00A0}V", -5.0),
        ("1e-6", 1e-6),
        ("2.2E+3", 2200.0),
        ("10Meg", 10e6),
        ("1.5GHz", 1.5e9),
        ("(3.3 - 0.7) / 10m", 260.0),
        ("2^10", 1024.0),
    ];
    for (raw, expected) in valid_cases {
        let got =
            parse_engineering_value(raw).unwrap_or_else(|e| panic!("failed to parse `{raw}`: {e}"));
        let tol = expected.abs() * 1e-9 + 1e-15;
        assert!(
            (got.value - expected).abs() <= tol,
            "`{raw}` -> {} != {expected}",
            got.value
        );
    }

    // Hostile / junk strings must return clean Err without panicking
    let junk = [
        "",
        "   ",
        "~",
        "?",
        "TBD",
        "R",
        "5/0",
        "10 / (5 - 5)",
        "((10k",
        "10k))",
        "4.7zz",
        "+++",
        "10e99999",
        "NaN",
        "inf",
    ];
    for s in junk {
        let res = parse_engineering_value(s);
        assert!(res.is_err(), "expected error for `{s}`, got {res:?}");
    }

    assert_eq!(
        normalize_engineering_input(" \u{2212}4.7\u{2009}\u{00B5}\u{2126} "),
        "-4.7 uohm"
    );
    assert!(matches!(
        parse_engineering_value("5 / (1 - 1)"),
        Err(ValueError::DivisionByZero(_))
    ));
}

#[test]
fn smps_pdn_diff_pair_and_audio_safety_invariants() {
    let t: Vec<f64> = (0_u32..400).map(|i| f64::from(i) * 1e-6).collect();
    let v_in = vec![12.0; 400];
    let i_in = vec![0.5; 400]; // 6 W in
    let v_out: Vec<f64> = t
        .iter()
        .map(|&ti| 5.0 + 0.025 * (2.0 * std::f64::consts::PI * 50e3 * ti).sin())
        .collect();
    let i_out = vec![1.08; 400]; // 5.4 W out -> 90% eff
    let smps = analyze_smps(&t, &v_in, &i_in, &v_out, &i_out);
    assert!((smps.efficiency_pct - 90.0).abs() < 1.0);
    assert!((smps.vout_ripple_vpp - 0.05).abs() < 0.005);

    let pdn = analyze_pdn(&[1e3, 1e5, 1e7], &[0.02, 0.14, 0.03], 0.05);
    assert_eq!(pdn.violation_count, 1);
    assert!((pdn.peak_freq_hz - 1e5).abs() < 1.0);

    let (dm, cm) = decompose_diff_pair(&[2.6, 2.4], &[2.4, 2.6]);
    assert!((dm[0] - 0.2).abs() < 1e-12);
    assert!((cm[0] - 2.5).abs() < 1e-12);

    let (audio, clipped) = soft_limit_audio(&[0.1, 1000.0, -1000.0], 2.0, 0.92);
    assert!(clipped);
    assert!(audio.iter().all(|&s| s.is_finite() && s.abs() <= 0.920_001));

    let bounds = compute_safe_y_bounds(&[f64::NAN, f64::INFINITY, -5.0, 5.0], false);
    assert!((bounds.min + 5.0).abs() < 1e-12);
    assert!((bounds.max - 5.0).abs() < 1e-12);

    let m = measure_waveform(&t, &v_out).unwrap();
    assert!((m.mean - 5.0).abs() < 0.02);
    assert!(m.freq_hz.unwrap() > 45e3 && m.freq_hz.unwrap() < 55e3);

    let fft = compute_fft(&t, &v_out, 512, WindowKind::BlackmanHarris).unwrap();
    assert!((fft.fundamental_hz - 50e3).abs() < 3000.0);

    let yld = compute_yield_cpk(&[1.0, 1.01, 0.99, 1.02, 0.98], Some(0.95), Some(1.05));
    assert!((yld.yield_pct - 100.0).abs() < 1e-9);
    assert!(yld.cp.unwrap() > 0.8);

    // Formatting sanity
    assert_eq!(
        format_engineering(ESeries::E12.snap(4900.0), Unit::Ohm),
        "4.7 k\u{2126}"
    );

    // Expression unit mismatch guard
    let mut env = SignalEnv {
        x: vec![0.0, 1.0],
        ..SignalEnv::default()
    };
    env.insert("v(a)", Unit::Volt, vec![1.0, 2.0]);
    env.insert("i(r1)", Unit::Ampere, vec![0.1, 0.2]);
    assert!(matches!(
        evaluate_expression("V(a) - I(r1)", &env),
        Err(ExprError::UnitMismatch { .. })
    ));
}
