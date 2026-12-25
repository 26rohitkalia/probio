//! Coupled lines in time against what the theory of lines gives.

use probio_sim::copper::coupled::{Cell, CoupledLines, Ends, Mate};

const Z: f64 = 50.0;
const SPEED: f64 = 150.0;

/// Two lines alike of `n` cells of half a millimetre, with a share of `kl` and `kc` between them.
fn lines(n: usize, kl: f64, kc: f64, is_backwards: bool) -> CoupledLines {
    let cell = Cell {
        c: 1e3 / (Z * SPEED),
        l: Z / SPEED,
    };
    let matched = Ends {
        source_ohm: Z,
        load_pf: 0.0,
        load_ohm: Z,
    };
    CoupledLines {
        pitch: 0.5,
        loud: vec![cell; n],
        quiet: vec![cell; n],
        mates: (0..n)
            .map(|i| {
                Some(Mate {
                    index: if is_backwards { n - 1 - i } else { i },
                    c: kc * cell.c,
                    l: kl * cell.l,
                })
            })
            .collect(),
        loud_ends: matched,
        quiet_ends: matched,
        loud_series: Vec::new(),
        quiet_series: Vec::new(),
    }
}

fn is_close(got: f64, want: f64, share: f64) -> bool {
    println!("{got:.5} for {want:.5}");
    (got - want).abs() <= share * want.abs()
}

#[test]
fn a_matched_line_brings_the_edge_on_time() {
    let d = lines(300, 0.0, 0.0, false).edge(0.1);
    assert!(d.start.abs() < 1e-12 && d.end.abs() < 1e-12);
    // Half the voltage behind 50 Ω, half of it passed after 1 ns and half the ramp.
    let last = d.wave.last().unwrap()[1];
    assert!(is_close(last, 0.5, 0.002));
    let half = d.wave.iter().find(|w| w[1] > 0.25).unwrap()[0];
    assert!(is_close(half, 1.0 + 0.05 / 0.59, 0.06));
}

#[test]
fn a_long_matched_pair_couples_as_the_textbook_says() {
    // 150 mm there and back takes 2 ns, longer than the edge.
    let (kl, kc) = (0.08, 0.05);
    let d = lines(300, kl, kc, false).edge(0.4);
    // Half a volt runs down the loud line.
    assert!(is_close(d.start, 0.5 * (kl + kc) / 4.0, 0.03));
    // The steepest part of this edge is π/2 of its mean.
    let slope = 0.5 * std::f64::consts::FRAC_PI_2 / (0.4 / 0.59);
    assert!(is_close(d.end, (kc - kl) / 2.0 * 1.0 * slope, 0.05));
    // In even surroundings nothing arrives at the far end.
    let even = lines(300, 0.06, 0.06, false).edge(0.4);
    assert!(even.end.abs() < 0.03 * even.start.abs(), "{}", even.end);
}

#[test]
fn a_track_that_runs_the_other_way_swaps_its_ends() {
    let there = lines(200, 0.08, 0.05, false).edge(0.4);
    let back = lines(200, 0.08, 0.05, true).edge(0.4);
    assert!(is_close(back.start, there.end, 0.01) && is_close(back.end, there.start, 0.01));
}

#[test]
fn a_short_pair_divides_by_its_capacitance() {
    // A node that nothing holds, 10 mm beside another, with a slow edge.
    let mut l = lines(20, 0.05, 0.05, false);
    l.loud_ends = Ends {
        source_ohm: 25.0,
        load_pf: 5.0,
        load_ohm: f64::INFINITY,
    };
    l.quiet_ends = Ends {
        source_ohm: 1e9,
        ..l.loud_ends
    };
    let whole = l.quiet[0].c * 10.0;
    assert!(is_close(
        l.edge(5.0).end,
        0.05 * whole / (whole + 5.0),
        0.02
    ));
    // Held by 25 Ω there is next to nothing.
    l.quiet_ends.source_ohm = 25.0;
    assert!(l.edge(5.0).end.abs() < 1e-3);
}

#[test]
fn finer_cells_change_little_and_nothing_blows_up() {
    let mut l = lines(120, 0.3, 0.3, false);
    l.loud_ends = Ends {
        source_ohm: 5.0,
        load_pf: 5.0,
        load_ohm: f64::INFINITY,
    };
    l.quiet_ends = l.loud_ends;
    let coarse = l.edge(0.5);
    let mut fine = l.clone();
    fine.pitch = 0.25;
    fine.loud = l.loud.iter().flat_map(|c| [*c; 2]).collect();
    fine.quiet = fine.loud.clone();
    fine.mates = (0..240)
        .map(|index| l.mates[0].map(|m| Mate { index, ..m }))
        .collect();
    let fine = fine.edge(0.5);
    assert!(is_close(coarse.end, fine.end, 0.02) && is_close(coarse.start, fine.start, 0.02));
    assert!(coarse
        .wave
        .iter()
        .all(|w| w[1].abs() < 2.1 && w[2].abs() < 1.5));
}

#[test]
fn a_resistor_in_the_way_divides_and_can_match() {
    let mut l = lines(100, 0.0, 0.0, false);
    l.loud_series = vec![(49, 30.0)];
    // In the end 50 Ω at each end and 30 Ω between.
    let d = l.edge_for(0.3, 12.0, 200);
    assert!(is_close(d.wave.last().unwrap()[1], 50.0 / 130.0, 0.002));
    // At the start of an open line it takes the place of a matched driver.
    l.loud_series = vec![(0, 45.0)];
    l.loud_ends = Ends {
        source_ohm: 5.0,
        load_pf: 0.0,
        load_ohm: f64::INFINITY,
    };
    let top = |l: &CoupledLines| l.edge(0.3).wave.iter().fold(0.0_f64, |m, w| m.max(w[1]));
    assert!(is_close(top(&l), 1.0, 0.02));
    l.loud_series.clear();
    assert!(top(&l) > 1.5);
}
