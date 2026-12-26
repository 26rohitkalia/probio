//! Crosstalk on boards where theory or common sense gives the answer.

#![allow(clippy::format_push_string)]

use std::path::Path;

use probio_core::signal::{PlotData, Trace, TraceValues};
use probio_core::{TraceId, Unit};
use probio_kicad::layout::read_layout;
use probio_kicad::{figure, parse_kicad_sch_str, About, Assumptions, Figure, SchematicDocument};
use probio_sim::copper::crosstalk::{
    judge, judge_while, Change, ChangeKind, CrosstalkQuestion, CrosstalkReport,
};
use probio_sim::copper::review::{review, Area, Reviewed, Tried};
use probio_sim::copper::route::route;
use probio_sim::copper::switching::LoopVerdict;
use probio_sim::copper::BoardCopper;
use probio_sim::copper::STOPPED;

/// Each net goes from an output of `U1` to an input of `U2`, or is held by a resistor to ground instead.
/// A bus has both.
fn schematic(nets: &[(&str, Option<&str>)]) -> SchematicDocument {
    schematic_with(nets, "output")
}

/// `kind` is what the symbol of `U1` says about its pins.
fn schematic_with(nets: &[(&str, Option<&str>)], kind: &str) -> SchematicDocument {
    let mut symbols = String::new();
    let mut text = String::new();
    for (chip, kind, x) in [("U1", kind, 100), ("U2", "input", 200)] {
        let mut pins =
            String::from(r#"(pin power_in line (at 0 -10 0) (length 0) (name "G") (number "99"))"#);
        for (k, (net, held)) in nets.iter().enumerate() {
            if held.is_some() && chip == "U1" && !net.contains("SCL") {
                continue;
            }
            let y = 10 * k;
            pins += &format!(
                r#"(pin {kind} line (at 0 {y} 0) (length 0) (name "P{k}") (number "{}"))"#,
                k + 1
            );
            text += &format!(
                r#"(label "{net}" (at {x} {} 0) (uuid "{chip}{k}"))"#,
                200_i64 - i64::try_from(y).unwrap()
            );
        }
        symbols += &format!(r#"(symbol "Chip:{chip}" (symbol "s_1_1" {pins}))"#);
        text += &format!(
            r#"(symbol (lib_id "Chip:{chip}") (at {x} 200 0) (unit 1) (uuid "{chip}") (property "Reference" "{chip}") (property "Value" "X")) (label "GND" (at {x} 210 0) (uuid "{chip}g"))"#
        );
    }
    symbols += r#"(symbol "Device:R" (symbol "R_1_1" (pin passive line (at 0 0 0) (length 0) (name "~") (number "1")) (pin passive line (at 0 5 0) (length 0) (name "~") (number "2"))))"#;
    for (k, (net, held)) in nets.iter().enumerate() {
        let Some(value) = held else { continue };
        let y = 100 - 20 * k;
        text += &format!(
            r#"(symbol (lib_id "Device:R") (at 300 {y} 0) (unit 1) (uuid "r{k}") (property "Reference" "R{k}") (property "Value" "{value}"))
               (label "{net}" (at 300 {y} 0) (uuid "r{k}a")) (label "GND" (at 300 {} 0) (uuid "r{k}b"))"#,
            y - 5
        );
    }
    parse_kicad_sch_str(
        &format!("(kicad_sch (version 20231120) (lib_symbols {symbols}) {text})"),
        Path::new("t.kicad_sch"),
    )
    .unwrap()
}

struct Track<'a> {
    net: &'a str,
    y: f64,
    /// Where it starts and ends.
    x: [f64; 2],
    is_held: bool,
}

fn track(net: &str, y: f64) -> Track<'_> {
    Track {
        net,
        y,
        x: [10.0, 90.0],
        is_held: false,
    }
}

/// Two layers 0.2 mm apart with a plane on the lower one, and 0.2 mm tracks.
fn board(tracks: &[Track], more: &str) -> BoardCopper {
    let mut text = String::from(
        r#"(kicad_pcb (general (thickness 0.27)) (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
        (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035)) (layer "dielectric 1" (type "core") (thickness 0.2) (epsilon_r 4.3) (loss_tangent 0.02)) (layer "B.Cu" (type "copper") (thickness 0.035))))
        (gr_rect (start 0 0) (end 100 60) (layer "Edge.Cuts"))"#,
    );
    for (k, t) in tracks.iter().enumerate() {
        let (net, y) = (t.net, t.y);
        let first = if t.is_held {
            (format!("R{k}"), 1)
        } else {
            ("U1".into(), k + 1)
        };
        for ((part, pin), x) in [first, ("U2".into(), k + 1)].into_iter().zip(t.x) {
            text += &format!(
                r#"(footprint "p" (layer "F.Cu") (at {x} {y}) (property "Reference" "{part}") (pad "{pin}" smd rect (at 0 0) (size 0.2 0.2) (layers "F.Cu") (net "{net}")))"#
            );
        }
        text += &format!(
            r#"(segment (start {} {y}) (end {} {y}) (width 0.2) (layer "F.Cu") (net "{net}"))"#,
            t.x[0], t.x[1]
        );
    }
    text += r#"(zone (net "GND") (net_name "GND") (layer "B.Cu") (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 100 0) (xy 100 60) (xy 0 60))))"#;
    text += more;
    text += ")";
    BoardCopper::new(read_layout(&text).unwrap())
}

fn ask(doc: &SchematicDocument, copper: &BoardCopper, q: &CrosstalkQuestion) -> CrosstalkReport {
    let r = judge(doc, copper, None, q).unwrap();
    println!("{}: {} {}\n  {:?}", r.headline, r.because, r.todo, r.fixes);
    r
}

fn about(net: &str) -> CrosstalkQuestion {
    CrosstalkQuestion {
        net: Some(net.into()),
        ..CrosstalkQuestion::default()
    }
}

const TWO: [(&str, Option<&str>); 2] = [("CLK", None), ("DATA", None)];

/// U1 has no model, so nothing moves in a run. That is no reason to call its nets quiet.
#[test]
fn a_net_whose_chip_was_not_simulated_is_not_quiet() {
    let doc = schematic(&TWO);
    let copper = board(&[track("CLK", 10.0), track("DATA", 10.4)], "");
    let run = |volts: [f64; 2]| {
        let traces = ["CLK", "DATA"].iter().zip(0..).map(|(name, i)| Trace {
            id: TraceId(i),
            name: (*name).to_string(),
            unit: Unit::Volt,
            values: TraceValues::Real(volts.to_vec()),
        });
        PlotData {
            title: String::new(),
            plot_name: "tran1".into(),
            is_complex: false,
            x_name: "time".into(),
            x_unit: Unit::Second,
            x: vec![0.0, 1e-3],
            traces: traces.collect(),
        }
    };
    let q = CrosstalkQuestion::default();
    let without = judge(&doc, &copper, None, &q).unwrap();
    assert!(without.volts > 0.1);
    let with = judge(&doc, &copper, Some(&run([0.0, 0.0])), &q).unwrap();
    assert_eq!(
        (with.volts, &with.headline),
        (without.volts, &without.headline)
    );
    // It can be stopped, and says how far it is until then.
    let mut heard = Vec::new();
    let stopped = judge_while(&doc, &copper, None, &q, &mut |share| {
        heard.push(share);
        false
    });
    assert_eq!(stopped.unwrap_err(), STOPPED);
    assert_eq!(heard, [0.0]);
    // What did move counts with its own swing.
    let moved = judge(&doc, &copper, Some(&run([0.0, 1.0])), &about("CLK")).unwrap();
    assert!((moved.neighbours[0].swing_v - 1.0).abs() < 1e-9);
}

#[test]
fn closer_longer_and_faster_is_worse() {
    let doc = schematic(&TWO);
    let of = |gap: f64, length: f64, edge: f64| {
        let mut t = [track("CLK", 30.0), track("DATA", 30.2 + gap)];
        t[1].x = [10.0, 10.0 + length];
        let q = CrosstalkQuestion {
            edge_s: Some(edge),
            ..about("DATA")
        };
        ask(&doc, &board(&t, ""), &q).volts
    };
    let base = of(0.15, 80.0, 1e-9);
    // Of 3.3 V, a few percent to a few tens of them.
    assert!((0.1..1.0).contains(&base), "{base}");
    assert!(of(0.6, 80.0, 1e-9) < 0.4 * base);
    assert!(of(0.15, 20.0, 1e-9) < 0.6 * base);
    assert!(of(0.15, 80.0, 5e-9) < 0.5 * base);
}

#[test]
fn a_net_that_only_a_resistor_holds_takes_far_more() {
    let doc = schematic(&[("CLK", None), ("SENSE", Some("100k"))]);
    let mut t = [track("CLK", 30.0), track("SENSE", 30.4)];
    t[1].is_held = true;
    let r = ask(&doc, &board(&t, ""), &CrosstalkQuestion::default());
    // CLK is held by its driver, so SENSE is the one that suffers.
    assert_eq!(r.net, "SENSE");
    assert_eq!(r.verdict, LoopVerdict::Bad);
    assert!(r.held_by == "R1" && (r.held_ohm - 1e5).abs() < 1.0 && r.because.contains("100 kΩ"));
    let firm = ask(&doc, &board(&t, ""), &about("CLK"));
    assert!(firm.neighbours.is_empty(), "SENSE has no edges of its own");
    let c = r
        .fixes
        .iter()
        .find(|f| f.change.kind == ChangeKind::Capacitor)
        .unwrap();
    assert!(c.volts < 0.4 * r.volts);
}

#[test]
fn what_a_fix_promises_is_what_it_gives() {
    let doc = schematic(&TWO);
    let near = board(&[track("CLK", 30.0), track("DATA", 30.3)], "");
    let q = CrosstalkQuestion {
        limit_v: Some(0.1),
        ..about("DATA")
    };
    let r = ask(&doc, &near, &q);
    assert!(r.verdict == LoopVerdict::Bad && !r.fixes.is_empty());
    for f in &r.fixes {
        let after = ask(
            &doc,
            &near,
            &CrosstalkQuestion {
                tried: vec![f.change.clone()],
                ..q.clone()
            },
        );
        assert!((after.volts / f.volts - 1.0).abs() < 1e-6 && after.volts < r.volts);
        assert!(after.tried.iter().eq([&f.text]));
    }
    // And moving it on the board does what the change says.
    let apart = r
        .fixes
        .iter()
        .find(|f| f.change.kind == ChangeKind::Apart)
        .unwrap();
    let moved = board(
        &[track("CLK", 30.0), track("DATA", 30.2 + apart.change.value)],
        "",
    );
    let real = ask(&doc, &moved, &q).volts;
    assert!(
        (real / apart.volts - 1.0).abs() < 0.05,
        "{real} {}",
        apart.volts
    );
}

#[test]
fn ground_between_keeps_them_apart() {
    let doc = schematic(&TWO);
    let t = [track("CLK", 30.0), track("DATA", 31.0)];
    let strip = r#"(zone (net "GND") (net_name "GND") (layer "F.Cu") (filled_polygon (layer "F.Cu") (pts (xy 0 30.3) (xy 100 30.3) (xy 100 30.7) (xy 0 30.7))))"#;
    let open = ask(&doc, &board(&t, ""), &about("DATA")).volts;
    let shut = ask(&doc, &board(&t, strip), &about("DATA")).volts;
    assert!(shut < 0.8 * open, "{shut} {open}");
}

#[test]
fn the_halves_of_a_pair_and_tracks_far_away_are_left_out() {
    let doc = schematic(&[("USB_DP", None), ("USB_DM", None), ("SLOW", None)]);
    let copper = board(
        &[
            track("USB_DP", 30.0),
            track("USB_DM", 30.4),
            track("SLOW", 50.0),
        ],
        "",
    );
    for net in ["USB_DP", "SLOW"] {
        let r = ask(&doc, &copper, &about(net));
        assert!(r.neighbours.is_empty() && r.verdict == LoopVerdict::Good);
        assert!(r.headline.contains("No coupling"));
    }
    for q in [
        about("NOPE"),
        CrosstalkQuestion {
            edge_s: Some(-1.0),
            ..about("SLOW")
        },
    ] {
        assert!(judge(&doc, &copper, None, &q).is_err());
    }
    let nonsense = Change {
        kind: ChangeKind::Apart,
        net: "SLOW".into(),
        value: f64::NAN,
    };
    assert!(judge(
        &doc,
        &copper,
        None,
        &CrosstalkQuestion {
            tried: vec![nonsense],
            ..about("SLOW")
        }
    )
    .is_err());
}

#[test]
fn a_way_goes_through_vias_and_past_branches() {
    let copper = {
        let more = r#"
            (segment (start 90 30) (end 90 40) (width 0.2) (layer "F.Cu") (net "CLK"))
            (via (at 90 40) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "CLK"))
            (segment (start 90 40) (end 50 40) (width 0.2) (layer "B.Cu") (net "CLK"))
            (segment (start 50 30.05) (end 50 25) (width 0.2) (layer "F.Cu") (net "CLK"))
            (footprint "p" (layer "B.Cu") (at 50 40) (property "Reference" "U3") (pad "1" smd rect (at 0 0) (size 0.4 0.4) (layers "B.Cu") (net "CLK")))
            (footprint "p" (layer "F.Cu") (at 50 25) (property "Reference" "U4") (pad "1" smd rect (at 0 0) (size 0.4 0.4) (layers "F.Cu") (net "CLK")))"#;
        board(&[track("CLK", 30.0)], more)
    };
    let l = &copper.layout;
    let net = l.nets.iter().position(|n| n == "CLK").unwrap();
    let pad = |part: &str| l.pads.iter().position(|p| p.reference == part).unwrap();
    let w = route(l, net, &[pad("U1")]).unwrap();
    assert_eq!(w.ends, [pad("U1"), pad("U3")]);
    assert!((w.mm() - 130.0).abs() < 0.1, "{}", w.mm());
    assert!(
        w.vias.len() == 1 && (w.aside_mm - 5.05).abs() < 0.1,
        "{w:?}"
    );
    // One after the other.
    assert!(w
        .steps
        .windows(2)
        .all(|s| (s[0].to[0] - s[1].from[0]).abs() < 0.11));
    let back = w.clone().reversed();
    assert!((back.mm() - w.mm()).abs() < 1e-9 && back.ends == [pad("U3"), pad("U1")]);
    // Nothing joins two pads.
    let ground = l.nets.iter().position(|n| n == "GND").unwrap();
    assert!(route(l, ground, &[]).is_none());
}

#[test]
fn what_the_project_says_counts_for_its_net_only() {
    let doc = schematic(&TWO);
    let copper = board(&[track("CLK", 30.0), track("DATA", 30.4)], "");
    let usual = ask(&doc, &copper, &about("DATA"));
    let with = |net: &str, name: &str, v: f64| {
        let mut q = about("DATA");
        q.given.set(About::Net(net), name, Some(Figure::Number(v)));
        ask(&doc, &copper, &q)
    };
    let slow = with("CLK", figure::RISE_SECONDS, 5e-9);
    assert!(slow.volts < 0.5 * usual.volts);
    assert!((slow.neighbours[0].edge_s - 5e-9).abs() < 1e-15);
    assert_eq!(slow.neighbours[0].assumed, ["swing"]);
    let own = with("DATA", figure::RISE_SECONDS, 5e-9);
    assert!((own.volts - usual.volts).abs() < 1e-12);
    let strict = with("DATA", figure::MAY_MOVE_VOLTS, 0.01);
    assert!((strict.limit_v - 0.01).abs() < 1e-12 && strict.verdict == LoopVerdict::Bad);
    assert!((with("CLK", figure::MAY_MOVE_VOLTS, 0.01).limit_v - 0.4).abs() < 1e-12);
    // Nonsense in the file is as if it weren't there.
    let odd = with("CLK", figure::RISE_SECONDS, -1.0);
    assert!((odd.volts - usual.volts).abs() < 1e-12);
    // Most critical on the board is the one furthest over what it may take.
    let mut q = CrosstalkQuestion::default();
    for (net, v) in [("CLK", 0.01), ("DATA", 3.0)] {
        q.given.set(
            About::Net(net),
            figure::MAY_MOVE_VOLTS,
            Some(Figure::Number(v)),
        );
    }
    assert_eq!(ask(&doc, &copper, &q).net, "CLK");
}

#[test]
fn the_worst_net_is_the_one_that_all_neighbours_move_most() {
    // One close neighbour gives A more than any single one gives B, but B has two.
    let doc = schematic(&[
        ("A", None),
        ("C1", None),
        ("B", None),
        ("C2", None),
        ("C3", None),
    ]);
    let t = [
        track("A", 10.0),
        track("C1", 10.36),
        track("C2", 30.0),
        track("B", 30.4),
        track("C3", 30.8),
    ];
    let mut q = CrosstalkQuestion::default();
    // Only the C nets have edges that matter.
    for quiet in ["A", "B"] {
        q.given
            .set(About::Net(quiet), figure::VOLTS, Some(Figure::Number(0.01)));
    }
    let copper = board(&t, "");
    let r = ask(&doc, &copper, &q);
    assert_eq!(r.net, "B");
    let own = |net: &str| {
        let q = CrosstalkQuestion {
            net: Some(net.into()),
            ..q.clone()
        };
        ask(&doc, &copper, &q)
    };
    let (a, b) = (own("A"), own("B"));
    assert!(a.neighbours[0].volts.abs() > b.neighbours[0].volts.abs() && b.volts > a.volts);
    // The list says the same as a look at the net itself.
    for o in &r.others {
        assert!((o.volts - own(&o.net).volts).abs() < 1e-9, "{o:?}");
    }
}

/// A bus rests on its resistor, but its edges come from the chip that pulls it down.
#[test]
fn a_bus_on_a_large_resistor_still_disturbs_its_neighbours() {
    let of = |net: &str, held: Option<&str>| {
        let doc = schematic(&[(net, held), ("DATA", None)]);
        let copper = board(&[track(net, 30.0), track("DATA", 30.4)], "");
        ask(&doc, &copper, &about("DATA"))
    };
    let (plain, bus) = (of("CLK", None), of("I3C_SCL", Some("357k")));
    assert!(plain.volts > 0.1);
    // Either end of a bus may pull it down, and the worse one counts.
    let more = bus.volts / plain.volts;
    assert!((0.99..1.4).contains(&more), "{more}");
    // I²C falls no faster than its standard allows, so it does less.
    let slow = of("I2C_SCL", Some("4.7k"));
    assert!((slow.neighbours[0].edge_s - 12e-9).abs() < 1e-12);
    assert!(slow.volts < 0.5 * plain.volts);
}

/// Only some nets are solved when none is asked about, and the worst must be among them.
#[test]
fn the_worst_net_is_found_among_many() {
    let names: Vec<String> = (0..27).map(|k| format!("N{k}")).collect();
    // Long and loose ones, and short tight groups of three, whose middle has two neighbours.
    let nets: Vec<(&str, Option<&str>)> = names.iter().map(|n| (n.as_str(), None)).collect();
    let doc = schematic(&nets);
    let mut y = 2.0;
    let tracks: Vec<Track> = names
        .iter()
        .enumerate()
        .map(|(k, n)| {
            let is_tight = k >= 18;
            let is_first = if is_tight { k % 3 == 0 } else { k % 2 == 0 };
            y += match (is_first, is_tight) {
                (true, _) => 2.5,
                (false, true) => 0.32,
                (false, false) => 0.6,
            };
            let mut t = track(n, y);
            if is_tight {
                t.x = [10.0, 45.0];
            }
            t
        })
        .collect();
    let copper = board(&tracks, "");
    let found = ask(&doc, &copper, &CrosstalkQuestion::default());
    let most = names
        .iter()
        .map(|n| judge(&doc, &copper, None, &about(n)).unwrap().volts)
        .fold(0.0, f64::max);
    assert!(most > 0.1);
    assert!(
        (found.volts / most - 1.0).abs() < 1e-6,
        "{} of {most}",
        found.volts
    );
}

/// A bus gives one line for each of the worst nets in the review, and one for all the others.
#[test]
fn a_bus_does_not_flood_the_review() {
    let names: Vec<String> = (0..8).map(|k| format!("D{k}")).collect();
    let nets: Vec<(&str, Option<&str>)> = names.iter().map(|n| (n.as_str(), None)).collect();
    let doc = schematic(&nets);
    let tracks: Vec<Track> = names
        .iter()
        .zip(0_u8..)
        .map(|(n, k)| track(n, 20.0 + 0.35 * f64::from(k)))
        .collect();
    let copper = board(&tracks, "");
    let given = Assumptions::default();
    let of = Reviewed {
        tried: Tried::NOTHING,
        doc: &doc,
        copper: &copper,
        flows: None,
        plot: None,
        given: &given,
    };
    let r = review(Area::Crosstalk, of, &mut || true).unwrap();
    assert_eq!(r.judged.len(), 5);
    let last = r.judged.last().unwrap();
    assert!(last.net.is_none() && last.verdict != LoopVerdict::Good);
    assert_eq!(last.headline, "Coupling into 4 more nets");
}

/// Where a symbol doesn't say which pins are outputs, nothing is worse than risky, in the list too.
#[test]
fn an_unknown_driver_is_never_worse_than_risky() {
    let nets = [("A", None), ("B", None), ("C", None)];
    let tracks = [track("A", 30.0), track("B", 30.35), track("C", 30.7)];
    let copper = board(&tracks, "");
    for (kind, worst) in [
        ("output", LoopVerdict::Bad),
        ("passive", LoopVerdict::Risky),
    ] {
        let q = CrosstalkQuestion {
            limit_v: Some(0.05),
            ..CrosstalkQuestion::default()
        };
        let r = ask(&schematic_with(&nets, kind), &copper, &q);
        assert_eq!(r.verdict, worst);
        assert_eq!(r.others.len(), 3);
        assert!(r.others.iter().all(|o| o.verdict == worst));
    }
}

/// Six layers with a plane on each that is named, and a track on two of the others, `aside` mm apart.
fn deep_board(planes: &[usize], on: [usize; 2], aside: f64) -> BoardCopper {
    let names = ["F.Cu", "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "B.Cu"];
    let mut stack = String::new();
    let mut copper = String::new();
    for (k, name) in names.iter().enumerate() {
        stack += &format!(r#"(layer "{name}" (type "copper") (thickness 0.035))"#);
        if k < 5 {
            stack += &format!(
                r#"(layer "dielectric {k}" (type "core") (thickness 0.15) (epsilon_r 4.3) (loss_tangent 0.02))"#
            );
        }
        if planes.contains(&k) {
            copper += &format!(
                r#"(zone (net "GND") (net_name "GND") (layer "{name}") (filled_polygon (layer "{name}") (pts (xy 0 0) (xy 100 0) (xy 100 60) (xy 0 60))))"#
            );
        }
    }
    for (k, (net, layer)) in ["CLK", "DATA"].iter().zip(on).enumerate() {
        let layer = names[layer];
        #[allow(clippy::cast_precision_loss)]
        let y = 10.0 + aside * k as f64;
        for (part, x) in [("U1", 10), ("U2", 90)] {
            copper += &format!(
                r#"(footprint "p" (layer "F.Cu") (at {x} {y}) (property "Reference" "{part}") (pad "{}" smd rect (at 0 0) (size 0.2 0.2) (layers "{layer}") (net "{net}")))"#,
                k + 1
            );
        }
        copper += &format!(
            r#"(segment (start 10 {y}) (end 90 {y}) (width 0.2) (layer "{layer}") (net "{net}"))"#
        );
    }
    let text = format!(
        r#"(kicad_pcb (general (thickness 0.96)) (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (8 "In3.Cu" signal) (10 "In4.Cu" signal) (2 "B.Cu" signal))
        (setup (stackup {stack})) (gr_rect (start 0 0) (end 100 60) (layer "Edge.Cuts")) {copper})"#
    );
    BoardCopper::new(read_layout(&text).unwrap())
}

#[test]
fn tracks_on_two_layers_couple_unless_a_plane_is_between() {
    let doc = schematic(&TWO);
    let volts = |board: &BoardCopper, net: &str| {
        let r = ask(&doc, board, &about(net));
        (r.neighbours.first().map_or(0.0, |n| n.volts.abs()), r)
    };
    let above = deep_board(&[0, 3, 5], [1, 2], 0.0);
    let (moved, r) = volts(&above, "DATA");
    assert_eq!(r.neighbours[0].layer_name, "In2.Cu and In1.Cu");
    assert!((r.neighbours[0].gap_mm - 0.15).abs() < 1e-6 && r.neighbours[0].beside_mm > 78.0);
    assert!(r.because.contains("through the laminate"), "{}", r.because);
    // The drawing is the same from both sides, and so is what one does to the other.
    let (back, _) = volts(&above, "CLK");
    assert!(
        moved > 0.05 && (moved / back - 1.0).abs() < 0.02,
        "{moved} {back}"
    );
    // To the side it fades.
    let (aside, _) = volts(&deep_board(&[0, 3, 5], [1, 2], 0.6), "DATA");
    assert!(aside < 0.6 * moved, "{aside}");
    // A plane between them stops it.
    let (shielded, _) = volts(&deep_board(&[0, 2, 5], [1, 3], 0.0), "DATA");
    assert!(shielded < 1e-9, "{shielded}");
    // With no plane at all nothing is claimed.
    let (bare, r) = volts(&deep_board(&[], [1, 2], 0.0), "DATA");
    assert!(bare < 1e-9 && r.notes.iter().any(|n| n.contains("without any plane")));
}
