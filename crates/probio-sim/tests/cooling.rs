//! Which part of a board gets too hot, why, and whether what is offered helps.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use probio_kicad::layout::read_layout;
use probio_kicad::{parse_kicad_sch_str, SchematicDocument};
use probio_sim::checks::{BoardFlows, NetFlow};
use probio_sim::copper::cooling::{BoardHeat, HeatFix, Pulse, Surroundings};
use probio_sim::copper::switching::LoopVerdict;
use probio_sim::copper::BoardCopper;

fn schematic(parts: &[(&str, &str)]) -> SchematicDocument {
    let mut text = r#"(kicad_sch (version 20231120) (lib_symbols (symbol "X:P" (symbol "s_1_1" (pin passive line (at 0 0 0) (length 0) (name "1") (number "1")))))"#.to_string();
    for (k, (name, footprint)) in parts.iter().enumerate() {
        let _ = write!(
            text,
            r#"(symbol (lib_id "X:P") (at {} 0 0) (unit 1) (uuid "{name}") (property "Reference" "{name}") (property "Value" "V") (property "Footprint" "{footprint}"))"#,
            100 * k
        );
    }
    text += ")";
    parse_kicad_sch_str(&text, Path::new("t.kicad_sch")).unwrap()
}

/// 50 × 40 mm of two layers with a SOT-223 in the middle, and what else is asked for.
fn board(more: &str) -> BoardCopper {
    let pad = |n: u8, x: f64, y: f64, h: f64, net: &str| {
        format!(r#"(pad "{n}" smd rect (at {x} {y}) (size 2 {h}) (layers "F.Cu") (net "{net}"))"#)
    };
    let text = format!(
        r#"(kicad_pcb (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
           (gr_rect (start 0 0) (end 50 40) (layer "Edge.Cuts"))
           (footprint "SOT-223" (layer "F.Cu") (at 25 20) (property "Reference" "U1") {} {} {} {}) {more})"#,
        pad(1, -3.15, -2.3, 1.5, "GND"),
        pad(2, -3.15, 0.0, 1.5, "+3V3"),
        pad(3, -3.15, 2.3, 1.5, "+5V"),
        pad(4, 3.15, 0.0, 3.8, "+3V3"),
    );
    BoardCopper::new(read_layout(&text).unwrap())
}

fn given(watts: &[(&str, f64)]) -> Surroundings {
    Surroundings {
        watts: watts.iter().map(|(p, w)| ((*p).to_string(), *w)).collect(),
        ..Surroundings::default()
    }
}

const SOT: &[(&str, &str)] = &[("U1", "Package_TO_SOT_SMD:SOT-223-3_TabPin2")];

fn fixes(heat: &BoardHeat) -> Vec<HeatFix> {
    heat.improve(&mut |_| true).unwrap()
}

#[test]
fn a_hot_regulator_is_named_and_copper_around_it_helps() {
    let (doc, copper) = (schematic(SOT), board(""));
    let none = BoardFlows::default();
    let hot = BoardHeat::new(&doc, &copper, &none, given(&[("U1", 1.0)]));
    let r = &hot.report;
    let u1 = &r.parts[0];
    let (on, inside) = (u1.board_c.unwrap(), u1.inside_c.unwrap());
    assert!((inside - on - 17.0).abs() < 1e-9);
    // LM317's data sheet has 140 °C/W for a SOT-223 with only its own pads.
    assert!((110.0..200.0).contains(&(inside - 25.0)), "{inside}");
    assert_eq!(r.verdict, LoopVerdict::Bad);
    assert!(r.headline.contains("U1"), "{}", r.headline);
    assert!((r.watts - 1.0).abs() < 1e-6);

    let found = fixes(&hot);
    assert!(found.len() >= 2, "{found:?}");
    for f in &found {
        assert!(f.c < inside - 5.0, "{}: {}", f.text, f.c);
        assert!(!f.outline.is_empty());
    }
    // Both sides and vias do more than one side.
    assert!(found[0].text.contains("vias") && found[0].c < found.last().unwrap().c);
    assert!(found[0].c < 100.0, "{} {}", found[0].text, found[0].c);
    // Stopped by the user.
    assert!(hot.improve(&mut |_| false).is_none());

    let cool = BoardHeat::new(&doc, &copper, &none, given(&[("U1", 0.1)]));
    assert_eq!(cool.report.verdict, LoopVerdict::Good);
    assert!(fixes(&cool).is_empty());
}

#[test]
fn new_copper_stays_away_from_what_is_there() {
    let other = r#"(segment (start 30 12) (end 40 28) (width 0.5) (layer "F.Cu") (net "SIG"))
        (via (at 33 25) (size 0.8) (drill 0.4) (layers "F.Cu" "B.Cu") (net "SIG"))"#;
    let (doc, copper) = (schematic(SOT), board(other));
    let hot = BoardHeat::new(&doc, &copper, &BoardFlows::default(), given(&[("U1", 1.0)]));
    let found = fixes(&hot);
    assert!(!found.is_empty());
    let (t, v) = (&copper.layout.tracks[0], &copper.layout.vias[0]);
    for p in found
        .iter()
        .filter(|f| f.layer == 0)
        .flat_map(|f| f.outline.iter().flatten())
    {
        let d = [t.to[0] - t.from[0], t.to[1] - t.from[1]];
        let k =
            ((p[0] - t.from[0]) * d[0] + (p[1] - t.from[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1]);
        let k = k.clamp(0.0, 1.0);
        let off = (p[0] - t.from[0] - k * d[0]).hypot(p[1] - t.from[1] - k * d[1]);
        assert!(off > 0.25 + 0.19, "{p:?} is {off} from the track");
        assert!((p[0] - v.at[0]).hypot(p[1] - v.at[1]) > 0.4 + 0.19, "{p:?}");
        assert!((0.4..49.6).contains(&p[0]) && (0.4..39.6).contains(&p[1]));
    }
}

#[test]
fn a_neighbour_that_warms_a_part_is_blamed() {
    let near = r#"(footprint "R" (layer "F.Cu") (at 25 26) (property "Reference" "R1")
        (pad "1" smd rect (at -1.5 0) (size 1.1 1.8) (layers "F.Cu") (net "A"))
        (pad "2" smd rect (at 1.5 0) (size 1.1 1.8) (layers "F.Cu") (net "B")))"#;
    let doc = schematic(&[SOT[0], ("R1", "Resistor_SMD:R_1206_3216Metric")]);
    let copper = board(near);
    let hot = BoardHeat::new(
        &doc,
        &copper,
        &BoardFlows::default(),
        given(&[("U1", 0.05), ("R1", 1.2)]),
    );
    let r = &hot.report;
    assert_eq!(r.parts[0].part, "R1");
    let u1 = r.parts.iter().find(|p| p.part == "U1").unwrap();
    // It gives off next to nothing itself.
    assert!(u1.board_c.unwrap() > 40.0, "{u1:?}");
}

#[test]
fn what_is_not_known_is_said() {
    let doc = schematic(&[("U1", "Package_DFN_QFN:QFN-32")]);
    let copper = board("");
    let flows = BoardFlows {
        unknown: vec!["U2".to_string()],
        ..BoardFlows::default()
    };
    let nothing = BoardHeat::new(&doc, &copper, &flows, Surroundings::default());
    assert_eq!(nothing.report.verdict, LoopVerdict::Open);
    assert!(
        nothing.report.because.contains("U2"),
        "{}",
        nothing.report.because
    );
    let some = BoardHeat::new(&doc, &copper, &flows, given(&[("U1", 1.0)]));
    let u1 = &some.report.parts[0];
    assert!(u1.board_c.is_some() && u1.inside_c.is_none());
    assert!(some.report.because.contains("its package does not tell"));
    for (air, limit, watts) in [(200.0, 250.0, 1.0), (25.0, 20.0, 1.0), (25.0, 125.0, -1.0)] {
        let wrong = Surroundings {
            air_c: air,
            limit_c: limit,
            ..given(&[("U1", watts)])
        };
        assert!(wrong.checked().is_err());
    }
}

#[test]
fn a_part_that_stands_free_does_not_warm_the_board() {
    let doc = schematic(&[("U1", "Package_TO_SOT_THT:TO-220-3_Vertical")]);
    let copper = board("");
    let hot = BoardHeat::new(&doc, &copper, &BoardFlows::default(), given(&[("U1", 2.0)]));
    let u1 = &hot.report.parts[0];
    assert_eq!((u1.board_c, u1.inside_c), (None, Some(149.0)));
    assert!(hot.report.todo.contains("heatsink"), "{}", hot.report.todo);
}

#[test]
fn a_hot_track_is_offered_more_width() {
    let end = |name: &str, x: u8| {
        format!(
            r#"(footprint "p" (layer "F.Cu") (at {x} 5) (property "Reference" "{name}")
               (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (net "PWR")))"#
        )
    };
    let line = r#"(segment (start 5 5) (end 45 5) (width 0.2) (layer "F.Cu") (net "PWR"))"#;
    let copper = board(&(end("J1", 5) + &end("J2", 45) + line));
    let layout = &copper.layout;
    let net = layout.nets.iter().position(|n| n == "PWR").unwrap();
    let pads: Vec<usize> = (0..layout.pads.len())
        .filter(|&p| layout.pads[p].net == Some(net))
        .collect();
    let solved = copper
        .net(net)
        .as_ref()
        .as_ref()
        .unwrap()
        .solve(&[(pads[1], 2.5)], pads[0]);
    let flows = BoardFlows {
        nets: vec![NetFlow {
            net,
            name: "PWR".to_string(),
            source: "J1".to_string(),
            drop: Arc::new(solved.unwrap()),
        }],
        ..BoardFlows::default()
    };
    let hot = BoardHeat::new(&schematic(SOT), &copper, &flows, Surroundings::default());
    let r = &hot.report;
    assert!(r.headline.contains("PWR"), "{}", r.headline);
    // 2.5 A over 40 mm of 0.2 mm: 0.63 W cold.
    assert!((0.63..1.0).contains(&r.copper_watts), "{}", r.copper_watts);
    assert_eq!(r.tracks.len(), 1);
    let found = fixes(&hot);
    assert!(
        found[0].text.contains("0.8 mm wide over 40 mm"),
        "{found:?}"
    );
    assert!(found[0].c < 60.0 && found[0].verdict == LoopVerdict::Good);
}

#[test]
fn a_short_load_stays_below_a_limit_that_a_long_one_reaches() {
    let (doc, copper) = (schematic(SOT), board(""));
    let hot = BoardHeat::new(&doc, &copper, &BoardFlows::default(), given(&[("U1", 1.0)]));
    let on = |on_s, period_s| {
        hot.in_time(Pulse { on_s, period_s }.checked().unwrap())
            .unwrap()
    };
    let always = on(None, None);
    let u1 = &always.places[0];
    println!("{} | {}", always.headline, always.because);
    assert_eq!((u1.name.as_str(), always.places.len()), ("U1", 1));
    assert_eq!(always.verdict, LoopVerdict::Bad);
    let (early, likely) = (u1.limit_earliest_s.unwrap(), u1.limit_after_s.unwrap());
    assert!(
        0.5 < early && early < likely && likely < 300.0,
        "{early} {likely}"
    );
    assert!(always.headline.contains("after about"));
    // Where it settles is what the view without time says, near the limit.
    let settled = hot.report.parts[0].inside_c.unwrap();
    assert!(
        (u1.settled_c / settled - 1.0).abs() < 0.12,
        "{} {settled}",
        u1.settled_c
    );
    // The curve crosses the limit then.
    let k = always.seconds.iter().position(|t| *t >= likely).unwrap();
    assert!(always.c[k - 1] <= u1.limit_c && always.c[k] >= u1.limit_c - 1e-6);

    let once = on(Some(1.0), None);
    let often = on(Some(1.0), Some(5.0));
    println!("{} | {}", once.headline, once.because);
    println!("{} | {}", often.headline, often.because);
    assert_eq!(once.verdict, LoopVerdict::Good);
    let peaks = [&once, &often, &always].map(|t| t.places[0].highest_c);
    assert!(peaks[0] < peaks[1] && peaks[1] < peaks[2], "{peaks:?}");
    // More than the mean of the pulses alone.
    assert!(peaks[1] > 25.0 + 0.2 * (settled - 25.0));

    for wrong in [
        (None, Some(1.0)),
        (Some(2.0), Some(1.0)),
        (Some(0.0), None),
        (Some(f64::NAN), None),
    ] {
        assert!(Pulse {
            on_s: wrong.0,
            period_s: wrong.1
        }
        .checked()
        .is_err());
    }
}

#[test]
fn an_overload_is_followed_to_its_limit() {
    // It would end far beyond what a board survives. How long it takes goes about as the square of
    // the heat while heat only spreads, and at least in proportion.
    let (doc, copper) = (schematic(SOT), board(""));
    let after = |w: f64| {
        let heat = BoardHeat::new(&doc, &copper, &BoardFlows::default(), given(&[("U1", w)]));
        let t = heat.in_time(Pulse::default()).unwrap();
        println!("{w} W: {}", t.headline);
        t.places[0].limit_after_s.unwrap()
    };
    let (two, four) = (after(2.0), after(4.0));
    assert!(four < two / 2.0, "{two} {four}");
}
