//! Yield against distributions whose answer is known.

use probio_core::ComponentId;
use probio_sim::copper::switching::LoopVerdict;
use probio_sim::yield_odds::{counted, study, Limits, Study};
use probio_sim::TolerancedPart;

fn parts(all: &[(&str, f64)]) -> Vec<TolerancedPart> {
    all.iter()
        .zip(0..)
        .map(|((name, t), k)| TolerancedPart {
            id: ComponentId(k),
            reference: (*name).to_string(),
            nominal: 1.0,
            tolerance_frac: *t,
            is_assumed: false,
        })
        .collect()
}

/// What each part is off by, in parts of its tolerance, for a known function.
fn of(
    all: &[(&str, f64)],
    limits: Limits,
    runs: usize,
    seed: u64,
    f: impl Fn(&[f64]) -> Option<f64>,
) -> Study {
    let list = parts(all);
    let tolerances: Vec<f64> = all.iter().map(|p| p.1).collect();
    study(&list, |_| Ok(limits), runs, seed, &mut |points| {
        Ok(points
            .iter()
            .map(|p| {
                let z: Vec<f64> = p
                    .iter()
                    .zip(&tolerances)
                    .map(|(v, t)| (v - 1.0) / t)
                    .collect();
                f(&z)
            })
            .collect())
    })
    .unwrap()
}

/// The truth, by brute force over a million boards.
fn truth(n: usize, fails: impl Fn(&[f64]) -> bool) -> f64 {
    let mut rng = probio_sim::DeterministicRng::new(99);
    let runs = 1_000_000_u32;
    let mut count = 0_u32;
    let mut z = vec![0.0; n];
    for _ in 0..runs {
        for v in &mut z {
            *v = loop {
                let x = rng.next_normal();
                if x.abs() <= 3.0 {
                    break x / 3.0;
                }
            };
        }
        count += u32::from(fails(&z));
    }
    f64::from(count) / f64::from(runs)
}

fn within(high: f64) -> Limits {
    Limits { low: -1e9, high }
}

const SIX: [(&str, f64); 6] = [
    ("R1", 0.01),
    ("R2", 0.01),
    ("C1", 0.1),
    ("R3", 0.05),
    ("L1", 0.2),
    ("C2", 0.1),
];

#[test]
fn rare_failures_are_found_with_few_runs() {
    let f = |z: &[f64]| z[0] + z[1] + 0.5 * z[2] + 0.1 * z[3];
    for limit in [1.3, 1.6, 1.9] {
        let want = truth(6, |z| f(z) > limit);
        let mut inside = 0;
        for seed in 1..=20 {
            let s = of(&SIX, within(limit), 60, seed, |z| Some(f(z)));
            assert!(s.odds.is_searched && s.runs <= 80, "{} runs", s.runs);
            assert!(
                (s.odds.likely / want).ln().abs() < 1.1,
                "{} for {want}",
                s.odds.likely
            );
            inside += u32::from(s.odds.low <= want && want <= s.odds.high);
        }
        println!("limit {limit}: {want:.2e}, held in {inside} of 20");
        assert!(inside >= 16);
    }
}

#[test]
fn curved_and_joined_parts_count_too() {
    // A part whose square matters, and two that only matter together.
    let f = |z: &[f64]| z[0] + 0.6 * z[1] * z[1] + 0.8 * z[0] * z[2];
    let limit = 1.0;
    let want = truth(6, |z| f(z) > limit);
    for seed in 1..=8 {
        let s = of(&SIX, within(limit), 120, seed, |z| Some(f(z)));
        println!(
            "{want:.2e}: {:.2e} [{:.1e}, {:.1e}] {}",
            s.odds.likely, s.odds.low, s.odds.high, s.explained
        );
        assert!(s.explained > 0.9 && (s.odds.likely / want).ln().abs() < 1.0);
    }
}

#[test]
fn blame_is_split_as_the_variance_is() {
    // Variances 1, 1/4 and 1/16 of a whole of 21/16.
    let f = |z: &[f64]| 5.0 + z[4] - 0.5 * z[0] + 0.25 * z[2];
    let s = of(&SIX, within(1e9), 60, 3, |z| Some(f(z)));
    let share = |name: &str| s.blame.iter().find(|b| b.reference == name).unwrap().share;
    for (name, want) in [
        ("L1", 16.0 / 21.0),
        ("R1", 4.0 / 21.0),
        ("C1", 1.0 / 21.0),
        ("R2", 0.0),
    ] {
        assert!(
            (share(name) - want).abs() < 0.01,
            "{name}: {} {want}",
            share(name)
        );
    }
    let swing = |name: &str| s.blame.iter().find(|b| b.reference == name).unwrap().swing;
    assert!((swing("L1") - 2.0).abs() < 1e-6 && (swing("R1") + 1.0).abs() < 1e-6);
    assert!(
        s.blame[0].reference == "L1"
            && (s.worst[1] - 6.75).abs() < 1e-9
            && (s.worst[0] - 3.25).abs() < 1e-9
    );
    // Those that do nothing can be bought cheaper. L1 can't.
    assert!(
        s.idle.contains(&"R2".to_string()) && !s.idle.contains(&"L1".to_string()),
        "{:?}",
        s.idle
    );
}

#[test]
fn sixty_parts_need_no_more_runs() {
    let names: Vec<String> = (1..=60).map(|k| format!("R{k}")).collect();
    let all: Vec<(&str, f64)> = names.iter().map(|n| (n.as_str(), 0.05)).collect();
    let f = |z: &[f64]| z[7] + 0.7 * z[31] - 0.4 * z[55] + 0.02 * z[12];
    let s = of(&all, within(1.35), 100, 5, |z| Some(f(z)));
    let want = truth(60, |z| f(z) > 1.35);
    println!(
        "{want:.2e}: {:.2e}, {:?}",
        s.odds.likely,
        s.blame
            .iter()
            .take(4)
            .map(|b| (&b.reference, b.share))
            .collect::<Vec<_>>()
    );
    assert!(
        s.blame[0].reference == "R8"
            && s.blame[1].reference == "R32"
            && s.blame[2].reference == "R56"
    );
    assert!(s.odds.is_searched && (s.odds.likely / want).ln().abs() < 1.0);
}

#[test]
fn tighter_parts_that_would_do_are_named() {
    let f = |z: &[f64], t: [f64; 2]| 100.0 * (z[0] * t[0] + z[1] * t[1]);
    // R1 with 5 % and R2 with 1 %, and 3 % allowed.
    let limits = Limits {
        low: -3.0,
        high: 3.0,
    };
    let before = of(&[("R1", 0.05), ("R2", 0.01)], limits, 60, 1, |z| {
        Some(f(z, [0.05, 0.01]))
    });
    println!(
        "{} {} {}\n{:?}",
        before.headline, before.because, before.todo, before.fixes
    );
    assert!(
        before.verdict == LoopVerdict::Bad && before.fixes[0].parts == [("R1".to_string(), 0.01)]
    );
    assert!(before.fixes[0].verdict == LoopVerdict::Good && before.todo.contains("R1 at 1 %"));
    let after = of(&[("R1", 0.01), ("R2", 0.01)], limits, 60, 1, |z| {
        Some(f(z, [0.01, 0.01]))
    });
    println!("{} {}", after.headline, after.because);
    assert!(after.verdict == LoopVerdict::Good && after.headline == "No board fails");
}

#[test]
fn what_is_not_known_is_said() {
    // Noise that no part explains.
    let noise = |z: &[f64]| (z.iter().sum::<f64>() * 1e5).sin();
    let s = of(&SIX, within(1.5), 60, 2, |z| Some(noise(z)));
    println!("{} {} {}", s.headline, s.because, s.explained);
    assert!(
        s.explained < 0.5
            && !s.odds.is_searched
            && s.verdict == LoopVerdict::Open
            && s.because.contains("No single part")
    );
    // Runs that can't be solved count as failures.
    let s = of(&SIX, within(1.5), 60, 2, |z| (z[0] < 0.6).then_some(z[1]));
    assert!(s.unsolved > 0 && s.odds.likely > 0.0 && !s.odds.is_searched);
    // Nothing moves, and it is wrong to begin with.
    let s = of(&SIX, within(1.5), 60, 2, |_| Some(1.0));
    assert!(
        s.verdict == LoopVerdict::Good && s.because.contains("do not affect"),
        "{} {}",
        s.headline,
        s.because
    );
    let s = of(&SIX, within(1.5), 60, 2, |z| Some(2.0 + z[0]));
    assert!(s.verdict == LoopVerdict::Bad && s.headline.contains("nominal values"));
    // The rounding of a simulator, far from any limit, is no spread.
    let s = of(
        &SIX,
        Limits {
            low: 0.9,
            high: 1.1,
        },
        60,
        2,
        |z| Some(1.0 + 1e-4 * noise(z)),
    );
    println!("{} {}", s.headline, s.because);
    assert!(s.verdict == LoopVerdict::Good && s.because.contains("accuracy of the simulation"));
    assert!(study(&[], |_| Ok(within(1.0)), 60, 1, &mut |_| Ok(vec![])).is_err());
    assert!(study(&parts(&SIX), |_| Ok(within(1.0)), 60, 1, &mut |p| Ok(
        vec![None; p.len()]
    ))
    .is_err());
    assert!(
        study(&parts(&SIX), |_| Ok(within(1.0)), 60, 1, &mut |_| Err(
            "Stopped".into()
        ))
        .is_err()
    );
}

#[test]
fn counting_has_the_published_confidence() {
    // Clopper and Pearson's own tables: 0 of 30 one-sided, 5 of 50.
    let [_, high] = counted(0, 30);
    assert!((high - 0.0950).abs() < 5e-4, "{high}");
    let [low, high] = counted(5, 50);
    assert!(
        (low - 0.0333).abs() < 5e-4 && (high - 0.2181).abs() < 5e-4,
        "{low} {high}"
    );
    assert!(counted(10, 10)[1] >= 1.0 && counted(0, 0)[1] >= 1.0);
}

type Case<'a> = (&'a str, &'a dyn Fn(&[f64]) -> f64, f64);

#[test]
fn circuits_that_are_no_polynomial_are_right_too() {
    // The corner of a filter, a divider that switches a comparator, and a peak that saturates.
    let corner = |z: &[f64]| 1.0 / ((1.0 + 0.05 * z[3]) * (1.0 + 0.1 * z[2]));
    let trip = |z: &[f64]| (8.0 * (z[0] - 0.8 * z[1])).tanh() + 0.1 * z[2];
    let peak = |z: &[f64]| (0.8 * z[4] + 0.6 * z[2]).exp().min(2.3);
    let cases: [Case; 3] = [
        ("corner", &corner, 1.12),
        ("trip", &trip, 1.05),
        ("peak", &peak, 2.2),
    ];
    for (name, f, limit) in cases {
        let want = truth(6, |z| f(z) > limit);
        let mut inside = 0;
        for seed in 1..=20 {
            let s = of(&SIX, within(limit), 100, seed, |z| Some(f(z)));
            println!(
                "{name} {want:.2e}: {:.2e} [{:.1e}, {:.1e}] {:.2} {}",
                s.odds.likely, s.odds.low, s.odds.high, s.explained, s.odds.is_searched
            );
            inside += u32::from(s.odds.low <= want && want <= s.odds.high);
        }
        println!("{name}: held in {inside} of 20");
        assert!(inside >= 18, "{name}: {inside}");
    }
}
