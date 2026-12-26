//! Core losses, saturation and warming against published measurements and answers known by hand.

use probio_sim::copper::switching::LoopVerdict;
use probio_sim::magnetics::{
    best_on, judge, last_cycle, wind, Conditions, Core, Demand, Kind, Material, CORES, MATERIALS,
};
use std::f64::consts::PI;

fn near(what: &str, got: f64, want: f64, share: f64) {
    println!("{what}: {got:.3}, {want:.3}");
    assert!(
        (got / want - 1.0).abs() < share,
        "{what}: {got} is not near {want}"
    );
}

fn steps(n: u32) -> impl Iterator<Item = f64> {
    (0..=n).map(move |i| f64::from(i) / f64::from(n))
}

fn sine(hertz: f64, tesla: f64) -> Vec<(f64, f64)> {
    steps(400)
        .map(|s| (s / hertz, tesla * (2.0 * PI * s).sin()))
        .collect()
}

/// Up in one part of the cycle, down in the rest.
fn triangle(hertz: f64, tesla: f64, up: f64) -> Vec<(f64, f64)> {
    vec![(0.0, -tesla), (up / hertz, tesla), (1.0 / hertz, -tesla)]
}

#[test]
fn losses_are_those_of_the_datasheets() {
    // The numbers printed in the datasheets of TDK, which are not those the curves were read from.
    for (name, points) in [
        (
            "N87",
            [
                (25.0, 0.2, 57.0),
                (100.0, 0.2, 375.0),
                (300.0, 0.1, 390.0),
                (500.0, 0.05, 215.0),
            ],
        ),
        (
            "N97",
            [
                (25.0, 0.2, 45.0),
                (100.0, 0.2, 300.0),
                (300.0, 0.1, 340.0),
                (500.0, 0.05, 205.0),
            ],
        ),
    ] {
        let m = Material::named(name).unwrap();
        for (khz, b, want) in points {
            let got = m.sine_loss(khz * 1e3, b, 100.0) / 1e3;
            near(&format!("{name}, {khz} kHz, {b} T"), got, want, 0.08);
        }
    }
    // What Ferroxcube promises at most for an ETD29.
    let etd = Core::named("etd29/16/10").unwrap();
    for (name, khz, b, most) in [
        ("3C90", 25.0, 0.2, 0.66),
        ("3C90", 100.0, 0.1, 0.69),
        ("3C94", 100.0, 0.1, 0.5),
        ("3C94", 100.0, 0.2, 3.0),
    ] {
        let m = Material::named(name).unwrap();
        let got = m.sine_loss(khz * 1e3, b, 100.0) * etd.area * etd.length * 1e-9;
        println!("{name}, {khz} kHz, {b} T: {got:.2} W, at most {most}");
        assert!(got < 1.15 * most && got > 0.6 * most);
    }
}

#[test]
fn a_sine_through_the_cycle_is_the_sine_of_the_datasheet() {
    for m in &MATERIALS {
        for (f, b, t) in [(5e4, 0.15, 25.0), (1e5, 0.1, 60.0), (1.8e5, 0.05, 100.0)] {
            let want = m.sine_loss(f, b, t);
            near(m.name, m.cycle_loss(&sine(f, b), t), want, 0.01);
        }
    }
}

#[test]
fn triangles_lose_what_was_measured() {
    // NETL measured N87 at room temperature with sine, and with voltage on for 50, 30 and 10 % of
    // the time each way. Loss in W/kg = k · f^α · B^β.
    let fit = |k: f64, a: f64, b: f64, hz: f64, t: f64| k * hz.powf(a) * t.powf(b);
    let m = Material::named("N87").unwrap();
    for (hz, b) in [(5e4, 0.1), (1e5, 0.1), (1e5, 0.2), (2e5, 0.1)] {
        let base = fit(3.47816e-5, 1.63493, 2.25271, hz, b);
        let ours = m.sine_loss(hz, b, 25.0);
        // 2.5 kg in 1350 mm² × 377 mm.
        near(
            &format!("sine {hz} Hz, {b} T"),
            ours,
            base * 2.5 / (1350e-6 * 0.377),
            0.35,
        );
        let half = fit(8.13980e-6, 1.72244, 2.09755, hz, b) / base;
        near(
            &format!("triangle to sine {hz} Hz, {b} T"),
            m.cycle_loss(&triangle(hz, b, 0.5), 25.0) / ours,
            half,
            0.2,
        );
        // On for 30 % each way and at rest between. The core goes on losing while it rests, which
        // this method is known not to count.
        let rest = [(0.0, -b), (0.3, b), (0.5, b), (0.8, -b), (1.0, -b)].map(|(t, y)| (t / hz, y));
        let want = fit(3.64533e-5, 1.65673, 2.24625, hz, b) / base;
        near(
            &format!("with rests {hz} Hz, {b} T"),
            m.cycle_loss(&rest, 25.0) / ours,
            want,
            0.25,
        );
    }
}

#[test]
fn small_loops_count_on_their_own() {
    let m = Material::named("N97").unwrap();
    // A slow wave with a fast ripple on it.
    let (slow, fast) = (2e3, 2e5);
    let wave: Vec<(f64, f64)> = steps(40_000)
        .map(|s| {
            let t = s / slow;
            (
                t,
                0.1 * (2.0 * PI * slow * t).sin() + 0.02 * (2.0 * PI * fast * t).sin(),
            )
        })
        .collect();
    let apart = m.sine_loss(slow, 0.1, 80.0) + m.sine_loss(fast, 0.02, 80.0);
    near(
        "ripple on a slow wave",
        m.cycle_loss(&wave, 80.0),
        apart,
        0.2,
    );
    // Where the cycle is cut does not matter.
    let turned: Vec<(f64, f64)> = {
        let k = 12_345;
        let end = wave[wave.len() - 1].0;
        let mut v = wave[k..].to_vec();
        v.extend(wave[1..=k].iter().map(|(t, b)| (t + end, *b)));
        v
    };
    near(
        "cut elsewhere",
        m.cycle_loss(&turned, 80.0),
        m.cycle_loss(&wave, 80.0),
        1e-6,
    );
    // Nothing to lose, and broken input.
    assert!(m.cycle_loss(&[], 25.0) < 1e-12);
    assert!(m.cycle_loss(&[(0.0, 0.1), (1.0, 0.1)], 25.0) < 1e-12);
    assert!(m.cycle_loss(&[(0.0, 0.1), (0.0, 0.3), (0.0, 0.1)], 25.0) < 1e-12);
}

fn buck(henry: f64, amps: f64, ripple: f64, hertz: f64) -> Demand {
    // A start that settles, with ripple on it.
    let t: Vec<f64> = steps(20_000).map(|s| s * 200.0 / hertz).collect();
    let i: Vec<f64> = t
        .iter()
        .map(|t| {
            let s = (t * hertz).fract();
            let saw = if s < 0.4 { s / 0.4 } else { (1.0 - s) / 0.6 } - 0.5;
            amps * (1.0 - (-t * hertz / 15.0).exp()) + ripple * saw
        })
        .collect();
    Demand::of(henry, &t, &i).unwrap()
}

#[test]
fn the_current_is_read_from_the_run() {
    let d = buck(10e-6, 3.0, 1.2, 250e3);
    near("frequency", d.hertz, 250e3, 0.001);
    near("peak", d.peak_a, 3.6, 0.01);
    near("ripple", d.ripple_a, 1.2, 0.02);
    near("rms", d.rms_a, (9.0 + 1.2_f64.powi(2) / 12.0).sqrt(), 0.005);
    assert!(!d.is_unsettled);
    // Steady, and one that only ever rises.
    let flat = Demand::of(1e-3, &[0.0, 1.0, 2.0, 3.0], &[2.0; 4]).unwrap();
    assert!(!flat.is_unsettled && flat.hertz == 0.0 && (flat.rms_a - 2.0).abs() < 1e-9);
    let ramp = Demand::of(1e-3, &[0.0, 1.0, 2.0, 3.0], &[0.0, 1.0, 2.0, 3.0]).unwrap();
    assert!(ramp.is_unsettled && last_cycle(&[0.0, 1.0], &[0.0, 1.0]).is_none());
    assert!(Demand::of(0.0, &[0.0, 1.0], &[0.0, 1.0]).is_none());
    assert!(Demand::of(1.0, &[0.0], &[0.0]).is_none());
    assert!(Demand::of(1.0, &[0.0, 1.0], &[0.0, f64::NAN]).is_none());
}

#[test]
fn a_winding_obeys_the_laws() {
    let d = buck(10e-6, 3.0, 1.2, 250e3);
    let (core, m) = (Core::named("RM8").unwrap(), Material::named("N87").unwrap());
    let w = wind(&core, m, &d, 9, Conditions::default()).unwrap();
    // B = L · I / (N · A).
    near("flux", w.peak_t, 10e-6 * d.peak_a / (9.0 * 52e-6), 1e-9);
    // The gap alone would be µ₀ · N² · A / L less the core, and the field that spreads makes it longer.
    let plain = 4e-4 * PI * 81.0 * 52e-6 / 10e-6 - 35.5 / 1700.0;
    println!("gap {} plain {plain}", w.gap_mm);
    assert!(w.gap_mm > plain && w.gap_mm < 1.4 * plain);
    // More turns: less flux, a longer gap, more resistance.
    let more = wind(&core, m, &d, 12, Conditions::default()).unwrap();
    assert!(
        more.peak_t < w.peak_t
            && more.gap_mm > w.gap_mm
            && more.ohm > w.ohm
            && more.core_w < w.core_w
    );
    // Its temperature is that of its losses.
    near(
        "warming",
        w.temp_c - 25.0,
        core.rth * (w.core_w + w.winding_w),
        0.01,
    );
    // One turn can't give 1 mH.
    let big = Demand {
        henry: 1e-3,
        ..d.clone()
    };
    assert!(wind(&core, m, &big, 1, Conditions::default()).is_none());
    assert!(wind(&core, m, &d, 0, Conditions::default()).is_none());
    // The best of a core is no worse than its neighbours.
    let best = best_on(&core, m, &d, Conditions::default()).unwrap();
    for n in [best.turns - 1, best.turns + 1] {
        if let Some(x) = wind(&core, m, &d, n, Conditions::default()) {
            assert!(
                x.verdict != LoopVerdict::Good || x.temp_c >= best.temp_c,
                "{x:?} {best:?}"
            );
        }
    }
}

#[test]
fn the_answer_fits_the_question() {
    let d = buck(10e-6, 3.0, 1.2, 250e3);
    let usual = Conditions::default();
    let m = &MATERIALS[0];
    let r = judge(
        "L1",
        d.clone(),
        Kind::Bought {
            saturates_a: None,
            material: &MATERIALS[1],
        },
        usual,
    );
    println!("{} {} {}\n{:#?}", r.headline, r.because, r.todo, r.choices);
    assert!(r.verdict == LoopVerdict::Open && r.todo.contains("4.5 A") && r.choices.len() == 3);
    assert!(r.choices.iter().all(|w| w.verdict == LoopVerdict::Good));
    let bought = |a: f64| {
        judge(
            "L1",
            d.clone(),
            Kind::Bought {
                saturates_a: Some(a),
                material: &MATERIALS[1],
            },
            usual,
        )
        .verdict
    };
    assert!(
        bought(3.0) == LoopVerdict::Bad
            && bought(4.0) == LoopVerdict::Risky
            && bought(6.0) == LoopVerdict::Good
    );
    let wound = |core: &str, turns| {
        let core = Core::named(core).unwrap();
        judge(
            "L1",
            d.clone(),
            Kind::Wound {
                core,
                material: m,
                turns,
            },
            usual,
        )
    };
    let heavy = buck(10e-6, 9.0, 1.2, 250e3);
    let core = Core::named("RM4").unwrap();
    let small = judge(
        "L1",
        heavy,
        Kind::Wound {
            core,
            material: m,
            turns: None,
        },
        usual,
    );
    println!("{} {} {}", small.headline, small.because, small.todo);
    assert!(small.verdict == LoopVerdict::Bad && small.todo.contains("is suitable"));
    let few = wound("RM8", Some(1));
    println!("{} {} {}", few.headline, few.because, few.todo);
    assert_eq!(few.verdict, LoopVerdict::Bad);
    let fine = wound("RM8", None);
    println!("{} {}", fine.headline, fine.because);
    assert!(
        fine.verdict == LoopVerdict::Good
            && fine.flux[0].len() == fine.flux[1].len()
            && fine.flux[0].len() > 50
    );
    // A run too short to know the losses says so.
    let ramp = Demand::of(10e-6, &[0.0, 1e-6, 2e-6], &[0.0, 1.0, 2.0]).unwrap();
    let r = judge(
        "L1",
        ramp,
        Kind::Wound {
            core: CORES[6],
            material: m,
            turns: None,
        },
        usual,
    );
    assert!(
        r.verdict == LoopVerdict::Open && r.because.contains("not settled"),
        "{} {}",
        r.headline,
        r.because
    );
    assert!(Conditions {
        air_c: 90.0,
        limit_c: 80.0,
        ohm: None
    }
    .checked()
    .is_err());
}
