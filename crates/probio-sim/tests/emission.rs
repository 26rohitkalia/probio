//! Radiated emissions against the published algorithm, an antenna solver of its own, and boards
//! whose fault is known.

#![allow(clippy::many_single_char_names, clippy::format_push_string)]

use std::collections::BTreeMap;
use std::path::Path;

use probio_field::Complex64;
use probio_kicad::layout::read_layout;
use probio_kicad::{figure, About, Assumptions, Figure};
use probio_kicad::{parse_kicad_sch_str, SchematicDocument};
use probio_sim::copper::emission::{
    cable_field, Change, ChangeKind, EmissionQuestion, EmissionReport, EmissionStudy, GivenSignal,
    Origin, Standard,
};
use probio_sim::copper::switching::LoopVerdict;
use probio_sim::copper::BoardCopper;

/// U1 drives U2 over CLK, with plugs at both ends of the board.
fn schematic(net: &str) -> SchematicDocument {
    let pins = r#"(pin passive line (at 0 0 0) (length 0) (name "A") (number "1")) (pin passive line (at 0 10 0) (length 0) (name "B") (number "2"))"#;
    let mut text = format!(
        r#"(kicad_sch (version 20231120) (lib_symbols (symbol "Chip:Two" (symbol "s_1_1" {pins})) (symbol "Connector:Two" (symbol "s_1_1" {pins})))"#
    );
    for (k, (lib, name, one)) in [
        ("Chip:Two", "U1", net),
        ("Chip:Two", "U2", net),
        ("Connector:Two", "J1", "SIG_A"),
        ("Connector:Two", "J2", "SIG_B"),
    ]
    .iter()
    .enumerate()
    {
        let x = 100 * (k + 1);
        text += &format!(
            r#"(symbol (lib_id "{lib}") (at {x} 200 0) (unit 1) (uuid "{name}") (property "Reference" "{name}") (property "Value" "X"))
               (label "{one}" (at {x} 200 0) (uuid "{name}a")) (label "GND" (at {x} 190 0) (uuid "{name}b"))"#
        );
    }
    text += ")";
    parse_kicad_sch_str(&text, Path::new("t.kicad_sch")).unwrap()
}

/// 100 by 60 mm with a 60 mm track at `y`, 0.5 mm above ground with this copper.
fn board(net: &str, y: f64, ground: &[&str]) -> BoardCopper {
    let mut text = r#"(kicad_pcb (general (thickness 0.57)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
        (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035)) (layer "dielectric 1" (type "core") (thickness 0.465) (epsilon_r 4.4)) (layer "B.Cu" (type "copper") (thickness 0.035))))
        (gr_rect (start 0 0) (end 100 60) (layer "Edge.Cuts"))"#
        .to_string();
    for (name, one, x, at) in [
        ("U1", net, 20.0, y),
        ("U2", net, 80.0, y),
        ("J1", "SIG_A", 3.0, 30.0),
        ("J2", "SIG_B", 97.0, 30.0),
    ] {
        text += &format!(
            r#"(footprint "p" (layer "F.Cu") (at {x} {at}) (property "Reference" "{name}")
               (pad "1" smd rect (at 0 0) (size 0.4 0.4) (layers "F.Cu") (net "{one}"))
               (pad "2" smd rect (at 0 1) (size 0.4 0.4) (layers "F.Cu") (net "GND")))"#
        );
    }
    text += &format!(
        r#"(segment (start 20 {y}) (end 80 {y}) (width 0.3) (layer "F.Cu") (net "{net}"))"#
    );
    for outline in ground {
        text += &format!(
            r#"(zone (net "GND") (net_name "GND") (layer "B.Cu") (filled_polygon (layer "B.Cu") (pts {outline})))"#
        );
    }
    text += ")";
    BoardCopper::new(read_layout(&text).unwrap())
}

const SOLID: &str = "(xy 0 0) (xy 100 0) (xy 100 60) (xy 0 60)";
/// A slot 2 mm wide from one edge to 10 mm before the other.
const SLOTTED: &str =
    "(xy 0 0) (xy 49 0) (xy 49 50) (xy 51 50) (xy 51 0) (xy 100 0) (xy 100 60) (xy 0 60)";

fn clock(hertz: f64, volts: f64, edge_s: f64) -> BTreeMap<String, GivenSignal> {
    let g = GivenSignal {
        hertz: Some(hertz),
        volts: Some(volts),
        edge_s: Some(edge_s),
    };
    [("CLK".to_string(), g)].into()
}

fn ask(copper: &BoardCopper, q: &EmissionQuestion) -> EmissionReport {
    let doc = schematic("CLK");
    EmissionStudy::new(&doc, copper, None, q)
        .unwrap()
        .report(&q.tried)
}

fn cables(on: &[&str]) -> Vec<String> {
    on.iter().map(ToString::to_string).collect()
}

#[test]
fn it_agrees_with_the_published_algorithm() {
    // An independent program after the reports CVEL-13-051 and 13-052, for a track of 60 mm and
    // 0.3 mm in the middle of this board, 1 V and 20 mA: the field of its voltage and its current.
    for (hertz, on, voltage, current) in [
        (50e6, &["J1"][..], 51.86, 43.53),
        (150e6, &["J1"], 62.60, 63.69),
        (400e6, &["J1"], 73.06, 81.75),
        (50e6, &["J1", "J2"], 57.86, 61.81),
        (150e6, &["J1", "J2"], 68.47, 72.60),
        (400e6, &["J1", "J2"], 77.93, 83.38),
    ] {
        let q = EmissionQuestion {
            cables: Some(cables(on)),
            signals: clock(10e6, 1.0, 1e-12),
            ..EmissionQuestion::default()
        };
        let r = ask(&board("CLK", 30.0, &[SOLID]), &q);
        let linear = |db: f64| 10_f64.powf(db / 20.0);
        // Between the two points of the curve around it.
        let k = r.curve.iter().position(|c| c[0] > hertz).unwrap();
        let (a, b) = (r.curve[k - 1], r.curve[k]);
        let level = a[1] + (b[1] - a[1]) * (hertz / a[0]).ln() / (b[0] / a[0]).ln();
        let volts = r.nets[0].signal.volts_at(hertz);
        // One input of 5 pF, in series with nothing.
        let amps = volts * 2.0 * std::f64::consts::PI * hertz * 5e-12;
        // And its own loop with its mirror image, 60 by 1 mm.
        let own = 1.316e-14 * hertz * hertz / 3.0 * 6e-5 * amps * 1e6;
        let want = 20.0 * (volts * linear(voltage) + amps * 50.0 * linear(current) + own).log10();
        println!("{hertz:.0e} {on:?}: {level:.2} for {want:.2}");
        assert!((level - want).abs() < 0.15, "{level} {want}");
    }
}

type C = Complex64;

/// Field of a wire from the ground up to `cable` and on along a board, driven where they meet with
/// one volt: a method-of-moments solver, with the mirror image of everything under the ground.
fn wire_field(hertz: f64, cable: f64, board_m: f64, board_radius: f64) -> f64 {
    let (c, eps, mu) = (299_792_458.0, 8.854_187_8e-12, 4e-7 * std::f64::consts::PI);
    let w = 2.0 * std::f64::consts::PI * hertz;
    let k = w / c;
    let pi4 = 4.0 * std::f64::consts::PI;
    let (up, out) = (30_u32, (board_m / 0.02).ceil().max(4.0));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let out = out as u32;
    // From the end of the board to the ground, then its mirror image the other way round.
    let mut half: Vec<[f64; 2]> = (0..=out)
        .map(|i| [board_m * f64::from(out - i) / f64::from(out), cable])
        .collect();
    half.extend((1..=up).map(|i| [0.0, cable * f64::from(up - i) / f64::from(up)]));
    let feed = out as usize;
    let mut p = half.clone();
    p.extend(half.iter().rev().skip(1).map(|q| [q[0], -q[1]]));
    let last = p.len() - 1;
    let feeds = [feed, last - feed];
    let radius = |i: usize| {
        if i < feed || i >= last - feed {
            board_radius
        } else {
            1e-3
        }
    };
    // Average of exp(-jkR)/(4πR) over a straight piece, seen from a point on another.
    let potential = |at: [f64; 2], a: [f64; 2], b: [f64; 2], thick: f64| -> C {
        let long = (b[0] - a[0]).hypot(b[1] - a[1]);
        let mid = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        if (mid[0] - at[0]).hypot(mid[1] - at[1]) < 1e-9 {
            return C::new(2.0 * (long / 2.0 / thick).asinh() / (pi4 * long), -k / pi4);
        }
        let mut sum = C::new(0.0, 0.0);
        for i in 0..12 {
            let s = (f64::from(i) + 0.5) / 12.0;
            let q = [a[0] + s * (b[0] - a[0]), a[1] + s * (b[1] - a[1])];
            let r = ((q[0] - at[0]).powi(2) + (q[1] - at[1]).powi(2) + thick * thick).sqrt();
            sum += C::new((k * r).cos(), -(k * r).sin()) * (1.0 / (pi4 * r * 12.0));
        }
        sum
    };
    let half_way = |a: [f64; 2], b: [f64; 2]| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
    let n = last - 1;
    let mut m: Vec<Vec<C>> = vec![vec![C::new(0.0, 0.0); n + 1]; n];
    for (r, row) in m.iter_mut().enumerate() {
        let i = r + 1;
        let (a, b) = (half_way(p[i - 1], p[i]), half_way(p[i], p[i + 1]));
        let d = [b[0] - a[0], b[1] - a[1]];
        for (s, slot) in row.iter_mut().enumerate().take(n) {
            let j = s + 1;
            let (e, f) = (half_way(p[j - 1], p[j]), half_way(p[j], p[j + 1]));
            let g = [f[0] - e[0], f[1] - e[1]];
            let thick = radius(j);
            let along = d[0] * g[0] + d[1] * g[1];
            let coil = potential(p[i], e, f, thick) * C::new(0.0, w * mu * along);
            // Charge sits on the pieces between the nodes.
            let charge = |at: [f64; 2], q: usize| potential(at, p[q], p[q + 1], radius(q));
            let push = (charge(b, j) - charge(b, j - 1)) - (charge(a, j) - charge(a, j - 1));
            *slot = coil + push * C::new(0.0, -1.0 / (w * eps));
        }
        if feeds.contains(&i) {
            row[n] = C::new(1.0, 0.0);
        }
    }
    for i in 0..n {
        let best = (i..n)
            .max_by(|&x, &y| m[x][i].norm().total_cmp(&m[y][i].norm()))
            .unwrap();
        m.swap(i, best);
        let pivot = m[i][i];
        for x in &mut m[i][i..] {
            *x /= pivot;
        }
        let row = m[i].clone();
        for (r, other) in m.iter_mut().enumerate() {
            let by = other[i];
            if r != i && by.norm() > 0.0 {
                for (x, y) in other[i..].iter_mut().zip(&row[i..]) {
                    *x -= by * *y;
                }
            }
        }
    }
    let amps: Vec<C> = m.iter().map(|r| r[n]).collect();
    let mut most = 0.0_f64;
    for turn in 0..24 {
        let phi = f64::from(turn) * std::f64::consts::PI / 12.0;
        for high in 0..13 {
            let at = [
                3.0 * phi.cos(),
                3.0 * phi.sin(),
                1.0 + 0.25 * f64::from(high),
            ];
            let mut e = [C::new(0.0, 0.0); 3];
            for (s, amp) in amps.iter().enumerate() {
                let i = s + 1;
                let (a, b) = (half_way(p[i - 1], p[i]), half_way(p[i], p[i + 1]));
                let dl = [b[0] - a[0], 0.0, b[1] - a[1]];
                let r = [at[0] - p[i][0], at[1], at[2] - p[i][1]];
                let far = (r[0] * r[0] + r[1] * r[1] + r[2] * r[2]).sqrt();
                let u = r.map(|x| x / far);
                let on = u[0] * dl[0] + u[1] * dl[1] + u[2] * dl[2];
                let phase = C::new((k * far).cos(), -(k * far).sin()) * (1.0 / (pi4 * eps));
                let charge = *amp * C::new(0.0, -1.0 / w) * phase;
                let near = C::new(1.0 / far.powi(3), k / (far * far));
                for x in 0..3 {
                    e[x] += charge
                        * (near * (3.0 * u[x] * on - dl[x])
                            + C::new(k * k / far * (dl[x] - u[x] * on), 0.0));
                }
            }
            most = most.max(e[2].norm()).max(e[0].norm().hypot(e[1].norm()));
        }
    }
    most
}

#[test]
fn the_antenna_is_an_upper_bound_and_not_a_wild_one() {
    // Nobody knows how long the cable is, so the bound is for the worst up to 1 m.
    for board_m in [0.1, 0.2] {
        let mut off: Vec<f64> = Vec::new();
        for i in 0..12_u32 {
            let f = 40e6 * (500.0_f64 / 40.0).powf(f64::from(i) / 11.0);
            let ours = cable_field(f, Some(board_m), 0.0);
            let solved = (0..9)
                .map(|k| wire_field(f, 1.0 - 0.08 * f64::from(k), board_m, 0.015))
                .fold(0.0, f64::max);
            off.push(20.0 * (ours / solved).log10());
            println!(
                "{board_m} m, {:.0} MHz: {:.1} dB above",
                f / 1e6,
                off[off.len() - 1]
            );
        }
        let least = off.iter().copied().fold(f64::INFINITY, f64::min);
        let mean = off.iter().sum::<f64>() / 12.0;
        println!("{board_m}: least {least:.1}, mean {mean:.1}");
        assert!(least > -4.0 && mean < 12.0);
    }
}

#[test]
fn a_gap_in_the_plane_is_found_and_costs() {
    let q = EmissionQuestion {
        signals: clock(48e6, 3.3, 1e-9),
        ..EmissionQuestion::default()
    };
    let whole = ask(&board("CLK", 20.0, &[SOLID]), &q);
    let slotted = ask(&board("CLK", 20.0, &[SLOTTED]), &q);
    let split = ask(
        &board(
            "CLK",
            20.0,
            &[
                "(xy 0 0) (xy 49 0) (xy 49 60) (xy 0 60)",
                "(xy 51 0) (xy 100 0) (xy 100 60) (xy 51 60)",
            ],
        ),
        &q,
    );
    let bare = ask(&board("CLK", 20.0, &[]), &q);
    for (name, r) in [
        ("whole", &whole),
        ("slot", &slotted),
        ("split", &split),
        ("bare", &bare),
    ] {
        println!("{name}: {}\n  {} {}", r.headline, r.because, r.todo);
        for c in &r.nets[0].causes {
            println!("    {:.2} {} {:?}", c.share, c.text, c.at);
        }
        for f in &r.fixes {
            println!("    -> {} {:.1} of {:.0}", f.text, f.level_db, f.limit_db);
        }
    }
    let level = |r: &EmissionReport| r.nets[0].over_db();
    // Only a fault of the layout is called one.
    assert_eq!(whole.verdict, LoopVerdict::Risky);
    assert!(whole.nets[0].layout_db < 1.0 && whole.because.contains("near optimum"));
    for r in [&slotted, &split, &bare] {
        assert!(r.verdict == LoopVerdict::Bad && r.nets[0].layout_db > 6.0);
    }
    assert!(level(&whole) < level(&slotted) && level(&slotted) < level(&split));
    assert!(level(&bare) > level(&whole) + 10.0);
    let gap = slotted.nets[0]
        .causes
        .iter()
        .find(|c| c.text.contains("gap"))
        .unwrap();
    assert!(
        (gap.at[0] - 50.0).abs() < 1.5 && gap.text.contains("detours"),
        "{gap:?}"
    );
    assert!(split.nets[0].causes[0].text.contains("no return path"));
    assert!(bare.nets[0].causes[0].text.contains("no plane"));
    assert!(bare
        .notes
        .iter()
        .any(|n| n.contains("no ground or supply plane")));
    // Closing the gap gives the board without one.
    let bridge = Change {
        kind: ChangeKind::Bridge,
        net: "CLK".into(),
        edge_s: None,
    };
    let closed = ask(
        &board("CLK", 20.0, &[SLOTTED]),
        &EmissionQuestion {
            tried: vec![bridge],
            ..q
        },
    );
    assert!((level(&closed) - level(&whole)).abs() < 1.5);
}

#[test]
fn near_the_edge_is_worse_and_every_change_keeps_its_promise() {
    let q = EmissionQuestion {
        signals: clock(48e6, 3.3, 1e-9),
        cables: Some(cables(&["J1"])),
        ..EmissionQuestion::default()
    };
    let middle = ask(&board("CLK", 30.0, &[SOLID]), &q);
    let copper = board("CLK", 1.0, &[SOLID]);
    let edge = ask(&copper, &q);
    assert!(edge.nets[0].over_db() > middle.nets[0].over_db() + 2.0);
    assert!(edge.nets[0].causes[0].text.contains("along the edge"));
    assert!(edge.fixes.len() >= 3, "{:?}", edge.fixes);
    for f in &edge.fixes {
        let tried = ask(
            &copper,
            &EmissionQuestion {
                tried: vec![f.change.clone()],
                ..q.clone()
            },
        );
        let n = &tried.nets[0];
        assert!(
            (n.over_db() - (f.level_db - f.limit_db)).abs() < 1e-9,
            "{}",
            f.text
        );
        assert!(n.over_db() < edge.nets[0].over_db() - 1.0 && tried.tried == [f.text.clone()]);
    }
    let shares: f64 = edge.nets[0].causes.iter().map(|c| c.share).sum();
    assert!((shares - 1.0).abs() < 1e-6, "{shares}");
    let map = edge.map.unwrap();
    assert!(map.layers.len() == 1 && map.layers[0].1.iter().any(|v| *v > 0.0));
}

#[test]
fn it_never_promises_a_pass_and_says_what_it_lacks() {
    let quiet = ask(
        &board("CLK", 30.0, &[SOLID]),
        &EmissionQuestion {
            signals: clock(32768.0, 1.8, 1e-7),
            ..EmissionQuestion::default()
        },
    );
    assert_eq!(quiet.verdict, LoopVerdict::Good, "{}", quiet.because);
    let all = format!("{quiet:?}").to_lowercase();
    assert!(
        !all.contains("will pass")
            && !all.contains("compliant")
            && all.contains("does not replace a chamber test")
    );
    // Nothing is known: a question, not an answer.
    let r = ask(&board("CLK", 30.0, &[SOLID]), &EmissionQuestion::default());
    assert!(
        r.verdict == LoopVerdict::Open
            && r.unknown == ["CLK"]
            && r.todo.contains("Enter the frequency")
    );
    // A figure left out is assumed, and marked.
    let half = GivenSignal {
        hertz: Some(25e6),
        ..GivenSignal::default()
    };
    let q = EmissionQuestion {
        signals: [("CLK".to_string(), half)].into(),
        cables: Some(cables(&[])),
        ..EmissionQuestion::default()
    };
    let r = ask(&board("CLK", 30.0, &[SOLID]), &q);
    assert_eq!(r.nets[0].signal.assumed, ["voltage", "edge"]);
    assert!(r.nets[0].signal.origin == Origin::Given && r.because.contains("No cable"));
    for bad in [("NOPE", 1.0), ("CLK", -1.0)] {
        let g = GivenSignal {
            hertz: Some(bad.1),
            ..GivenSignal::default()
        };
        let q = EmissionQuestion {
            signals: [(bad.0.to_string(), g)].into(),
            ..EmissionQuestion::default()
        };
        assert!(EmissionStudy::new(&schematic("CLK"), &board("CLK", 30.0, &[]), None, &q).is_err());
    }
}

#[test]
fn limits_are_those_of_the_standards() {
    for (standard, want) in [
        (Standard::CisprB, [40.0, 40.0, 47.0]),
        (Standard::CisprA, [50.0, 50.0, 57.0]),
        (Standard::FccB, [40.0, 43.5, 46.0]),
        (Standard::FccA, [49.5, 54.0, 56.9]),
    ] {
        for (f, w) in [50e6, 150e6, 500e6].into_iter().zip(want) {
            assert!((standard.limit(f) - w).abs() < 0.2, "{standard:?} {f}");
        }
    }
}

#[test]
fn the_project_fills_in_what_the_question_leaves_out() {
    let doc = schematic("CLK");
    let mut given = Assumptions::default();
    for (name, v) in [(figure::HERTZ, 8e6), (figure::RISE_SECONDS, 3e-9)] {
        given.set(About::Net("CLK"), name, Some(Figure::Number(v)));
    }
    // A net that was renamed since doesn't stop the others.
    given.set(About::Net("OLD"), figure::HERTZ, Some(Figure::Number(1e6)));
    given.set(About::Part("J1"), figure::CABLE, Some(Figure::Flag(true)));
    given.set(About::Part("J2"), figure::CABLE, Some(Figure::Flag(false)));
    let limit = Figure::Text("fcc_a".into());
    given.set(About::Board, figure::EMISSION_LIMIT, Some(limit));
    let q = EmissionQuestion::default().with(&given, &doc);
    assert!(q.signals.len() == 1 && q.signals["CLK"].hertz == Some(8e6));
    assert!(q.signals["CLK"].edge_s == Some(3e-9) && q.signals["CLK"].volts.is_none());
    assert!(q.cables == Some(cables(&["J1"])) && q.standard == Some(Standard::FccA));
    let r = ask(&board("CLK", 30.0, &[SOLID]), &q);
    assert!((r.nets[0].signal.hertz - 8e6).abs() < 1.0);
    // What is asked comes first.
    let own = EmissionQuestion {
        signals: clock(1e6, 5.0, 1e-9),
        cables: Some(Vec::new()),
        ..EmissionQuestion::default()
    }
    .with(&given, &doc);
    assert!(own.signals["CLK"].hertz == Some(1e6) && own.cables == Some(Vec::new()));
}
