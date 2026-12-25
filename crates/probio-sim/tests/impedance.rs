//! Track impedance on boards whose answer is known.

#![allow(clippy::format_push_string)]

use std::path::Path;

use probio_kicad::layout::read_layout;
use probio_kicad::{figure, About, Figure};
use probio_kicad::{parse_kicad_sch_str, SchematicDocument};
use probio_sim::copper::classes::Asked;
use probio_sim::copper::impedance::{
    choices, judge, partner_name, ImpedanceQuestion, ImpedanceReport,
};
use probio_sim::copper::switching::LoopVerdict;
use probio_sim::copper::BoardCopper;

fn schematic(nets: &[&str]) -> SchematicDocument {
    let pins = r#"(pin passive line (at 0 0 0) (length 0) (name "A") (number "1")) (pin passive line (at 0 10 0) (length 0) (name "B") (number "2"))"#;
    let mut text = format!(
        r#"(kicad_sch (version 20231120) (lib_symbols (symbol "Chip:Two" (symbol "s_1_1" {pins})))"#
    );
    for (k, net) in nets.iter().enumerate() {
        for (j, name) in [format!("U{}", 2 * k + 1), format!("U{}", 2 * k + 2)]
            .iter()
            .enumerate()
        {
            let x = 100 * (2 * k + j + 1);
            text += &format!(
                r#"(symbol (lib_id "Chip:Two") (at {x} 200 0) (unit 1) (uuid "{name}") (property "Reference" "{name}") (property "Value" "X"))
                   (label "{net}" (at {x} 200 0) (uuid "{name}a")) (label "GND" (at {x} 190 0) (uuid "{name}b"))"#
            );
        }
    }
    text += ")";
    parse_kicad_sch_str(&text, Path::new("t.kicad_sch")).unwrap()
}

struct Line<'a> {
    net: &'a str,
    y: f64,
    width: f64,
    layer: &'a str,
}

/// Four layers with 0.2 mm to the planes inside, and tracks from x = 10 to 90.
fn board(lines: &[Line], planes: &[(&str, &str)], stackup: bool) -> BoardCopper {
    let copper = |name: &str| format!(r#"(layer "{name}" (type "copper") (thickness 0.035))"#);
    let sheet = |n: u32, thick: f64| {
        format!(
            r#"(layer "dielectric {n}" (type "core") (thickness {thick}) (epsilon_r 4.3) (loss_tangent 0.02))"#
        )
    };
    let setup = format!(
        "(setup (stackup {} {} {} {} {} {} {}))",
        copper("F.Cu"),
        sheet(1, 0.2),
        copper("In1.Cu"),
        sheet(2, 1.0),
        copper("In2.Cu"),
        sheet(3, 0.2),
        copper("B.Cu")
    );
    let mut text = format!(
        r#"(kicad_pcb (general (thickness 1.6)) (layers (0 "F.Cu" signal) (1 "In1.Cu" signal) (2 "In2.Cu" signal) (31 "B.Cu" signal)) {}
        (gr_rect (start 0 0) (end 100 60) (layer "Edge.Cuts"))"#,
        if stackup { setup } else { String::new() }
    );
    for (k, l) in lines.iter().enumerate() {
        for (j, x) in [(1, 10.0), (2, 90.0)] {
            text += &format!(
                r#"(footprint "p" (layer "{side}") (at {x} {y}) (property "Reference" "U{n}")
                   (pad "1" smd rect (at 0 0) (size 0.2 0.2) (layers "{side}") (net "{net}")))"#,
                side = l.layer,
                y = l.y,
                n = 2 * k + j,
                net = l.net
            );
        }
        text += &format!(
            r#"(segment (start 10 {y}) (end 90 {y}) (width {w}) (layer "{layer}") (net "{net}"))"#,
            y = l.y,
            w = l.width,
            layer = l.layer,
            net = l.net
        );
    }
    for (layer, outline) in planes {
        text += &format!(
            r#"(zone (net "GND") (net_name "GND") (layer "{layer}") (filled_polygon (layer "{layer}") (pts {outline})))"#
        );
    }
    text += ")";
    BoardCopper::new(read_layout(&text).unwrap())
}

const SOLID: &str = "(xy 0 0) (xy 100 0) (xy 100 60) (xy 0 60)";
const HALF: &str = "(xy 0 0) (xy 50 0) (xy 50 60) (xy 0 60)";

fn line(net: &str, y: f64, width: f64) -> Line<'_> {
    Line {
        net,
        y,
        width,
        layer: "F.Cu",
    }
}

fn ask(nets: &[&str], copper: &BoardCopper, q: &ImpedanceQuestion) -> ImpedanceReport {
    let r = judge(&schematic(nets), copper, q).unwrap();
    println!(
        "{}\n  {} {}\n  {:?}",
        r.headline, r.because, r.todo, r.sections
    );
    r
}

fn fifty() -> ImpedanceQuestion {
    ImpedanceQuestion {
        target_ohm: Some(50.0),
        ..ImpedanceQuestion::default()
    }
}

#[test]
fn without_a_target_only_its_end_matters() {
    let copper = board(&[line("DATA", 30.0, 0.2)], &[("In1.Cu", SOLID)], true);
    let r = ask(&["DATA"], &copper, &ImpedanceQuestion::default());
    assert!(r.verdict == LoopVerdict::Risky && r.target_ohm.is_none() && r.fixes.is_empty());
    assert!(r.headline.contains("may ring") && r.todo.contains("39 Ω in series"));
    assert!(r.is_edge_assumed && r.because.contains("slower than"));
    // A simulated edge takes the place of the assumed one.
    let q = ImpedanceQuestion {
        measured_edge_s: Some(20e-9),
        ..ImpedanceQuestion::default()
    };
    let r = ask(&["DATA"], &copper, &q);
    assert!(r.verdict == LoopVerdict::Good && !r.is_edge_assumed);
    let holes = board(&[line("DATA", 30.0, 0.2)], &[("In1.Cu", HALF)], true);
    let r = ask(&["DATA"], &holes, &ImpedanceQuestion::default());
    assert!(r.verdict == LoopVerdict::Risky && r.headline.contains("no plane"));
}

#[test]
fn a_width_off_target_is_named_and_the_right_one_does() {
    // 0.2 mm over 0.2 mm of FR-4 with mask is about 65 Ω.
    let copper = board(&[line("SCK", 30.0, 0.2)], &[("In1.Cu", SOLID)], true);
    let r = ask(&["SCK"], &copper, &fifty());
    let z = r.ohm.unwrap()[0];
    assert!((62.0..68.0).contains(&z), "{z}");
    assert_eq!(r.verdict, LoopVerdict::Bad);
    assert!((r.length_mm - 80.0).abs() < 0.01 && r.sections.len() == 1);
    assert!((r.sections[0].height_mm.unwrap() - 0.2).abs() < 1e-9);
    // About 6 ps/mm over a plane on the outside.
    assert!((5.5..6.5).contains(&(r.picoseconds / r.length_mm)));
    let f = &r.fixes[0];
    assert!(
        (0.3..0.4).contains(&f.width) && f.blocked_by.is_none(),
        "{f:?}"
    );
    let wider = copper.with_widths(&f.sources.iter().map(|&s| (s, f.width)).collect::<Vec<_>>());
    let after = ask(&["SCK"], &wider, &fifty());
    assert_eq!(after.verdict, LoopVerdict::Good, "{}", after.headline);
    assert!((after.ohm.unwrap()[0] - 50.0).abs() < 1.0 && after.fixes.is_empty());
    assert!(r.loss_db.is_some_and(|db| (0.05..2.0).contains(&db)));
    assert_eq!(r.series_ohm, Some(39.0));
}

#[test]
fn a_short_track_does_not_matter() {
    let copper = board(&[line("SCK", 30.0, 0.2)], &[("In1.Cu", SOLID)], true);
    let slow = ImpedanceQuestion {
        edge_s: Some(10e-9),
        ..ImpedanceQuestion::default()
    };
    let r = ask(&["SCK"], &copper, &slow);
    assert!(r.verdict == LoopVerdict::Good && r.headline.contains("short enough"));
    assert!(r.fixes.is_empty() && r.todo.is_empty());
}

#[test]
fn where_the_plane_ends_there_is_no_line() {
    let copper = board(&[line("SCK", 30.0, 0.35)], &[("In1.Cu", HALF)], true);
    let r = ask(&["SCK"], &copper, &ImpedanceQuestion::default());
    assert!(r.verdict == LoopVerdict::Bad && r.headline.contains("no plane"));
    let open: f64 = r
        .sections
        .iter()
        .filter(|s| s.ohm.is_none())
        .map(|s| s.length_mm)
        .sum();
    assert!((open - 40.0).abs() <= 1.0, "{open}");
}

#[test]
fn a_pair_is_solved_as_one() {
    let lines = [line("USB_DP", 30.0, 0.25), line("USB_DM", 30.45, 0.25)];
    let copper = board(&lines, &[("In1.Cu", SOLID)], true);
    let nets = ["USB_DP", "USB_DM"];
    let r = ask(&nets, &copper, &ImpedanceQuestion::default());
    assert!(r.partner.is_some() && r.target_ohm == Some(90.0));
    let gap = r.sections[0].gap_mm.unwrap();
    assert!((gap - 0.2).abs() < 1e-6, "{gap}");
    // Less than two tracks of 58 Ω on their own.
    let z = r.ohm.unwrap()[0];
    assert!((88.0..106.0).contains(&z), "{z}");
    // From either half, the same.
    let other = ask(
        &nets,
        &copper,
        &ImpedanceQuestion {
            net: Some("USB_DM".into()),
            ..ImpedanceQuestion::default()
        },
    );
    assert!((other.ohm.unwrap()[0] - z).abs() < 1e-9);
    let strict = ImpedanceQuestion {
        target_ohm: Some(80.0),
        ..ImpedanceQuestion::default()
    };
    let f = &ask(&nets, &copper, &strict).fixes[0];
    assert!(f.sources == [0, 1] && f.text.contains("both"), "{f:?}");
    let wider = copper.with_widths(&[(0, f.width), (1, f.width)]);
    let after = ask(&nets, &wider, &strict).ohm.unwrap()[0];
    assert!((after - 80.0).abs() < 1.5, "{after}");
    assert_eq!(choices(&schematic(&nets), &copper).len(), 1);
}

#[test]
fn it_works_on_any_layer_and_says_what_it_guesses() {
    let on = |layer: &'static str, planes: &[(&str, &str)], stackup| {
        let l = Line {
            net: "SCK",
            y: 30.0,
            width: 0.2,
            layer,
        };
        ask(&["SCK"], &board(&[l], planes, stackup), &fifty())
    };
    let top = on("F.Cu", &[("In1.Cu", SOLID)], true);
    let bottom = on("B.Cu", &[("In2.Cu", SOLID)], true);
    let z = |r: &ImpedanceReport| r.ohm.unwrap()[0];
    assert!(
        (z(&top) - z(&bottom)).abs() < 0.01,
        "{} {}",
        z(&top),
        z(&bottom)
    );
    // Between planes 0.2 and 1.27 mm away, less than on the outside.
    let inner = on("In1.Cu", &[("F.Cu", SOLID), ("B.Cu", SOLID)], true);
    assert!(
        z(&inner) < z(&top) - 5.0 && z(&inner) > 40.0,
        "{}",
        z(&inner)
    );
    // The nearest plane counts, wherever it is.
    let far = on("F.Cu", &[("B.Cu", SOLID)], true);
    assert!(z(&far) > z(&top) + 40.0, "{}", z(&far));
    let guessed = on("F.Cu", &[("In1.Cu", SOLID)], false);
    assert!(guessed.verdict == LoopVerdict::Risky && guessed.todo.contains("stackup"));
}

#[test]
fn ground_beside_a_track_counts() {
    let beside = "(xy 0 0) (xy 100 0) (xy 100 29.7) (xy 0 29.7)";
    let q = ImpedanceQuestion::default();
    let plain = board(&[line("SCK", 30.0, 0.2)], &[("B.Cu", SOLID)], true);
    let near = board(
        &[line("SCK", 30.0, 0.2)],
        &[("B.Cu", SOLID), ("F.Cu", beside)],
        true,
    );
    let only = board(&[line("SCK", 30.0, 0.2)], &[("F.Cu", beside)], true);
    let z = |c: &BoardCopper| ask(&["SCK"], c, &q).ohm.unwrap()[0];
    assert!(z(&near) < z(&plain) - 10.0);
    assert!(z(&only) > z(&near));
}

#[test]
fn halves_of_pairs_and_wrong_questions() {
    for (a, b) in [
        ("USB_DP", "USB_DM"),
        ("/ETH/TX+", "/ETH/TX-"),
        ("CLK_P", "CLK_N"),
    ] {
        assert_eq!(partner_name(a).as_deref(), Some(b));
        assert_eq!(partner_name(b).as_deref(), Some(a));
    }
    assert_eq!(partner_name("SCK"), None);
    let doc = schematic(&["SCK"]);
    let copper = board(&[line("SCK", 30.0, 0.2)], &[("In1.Cu", SOLID)], true);
    for q in [
        ImpedanceQuestion {
            net: Some("NOPE".into()),
            ..ImpedanceQuestion::default()
        },
        ImpedanceQuestion {
            target_ohm: Some(0.0),
            ..ImpedanceQuestion::default()
        },
    ] {
        assert!(judge(&doc, &copper, &q).is_err());
    }
}

#[test]
fn a_target_in_the_project_counts_unless_another_is_asked_for() {
    let copper = board(&[line("SCK", 30.0, 0.2)], &[("In1.Cu", SOLID)], true);
    let mut q = ImpedanceQuestion::default();
    let mut say = |name, v| {
        q.given
            .set(About::Net("SCK"), name, Some(Figure::Number(v)));
    };
    say(figure::OHMS, 50.0);
    say(figure::RISE_SECONDS, 2e-9);
    q.measured_edge_s = Some(9e-9);
    let r = ask(&["SCK"], &copper, &q);
    assert!(r.target_ohm == Some(50.0) && (r.edge_s - 2e-9).abs() < 1e-15 && !r.is_edge_assumed);
    q.target_ohm = Some(65.0);
    assert_eq!(ask(&["SCK"], &copper, &q).target_ohm, Some(65.0));
}

/// The eight layers and the pairs of an open baseboard for the Jetson Orin by Antmicro. Its net
/// classes, such as `85Ohm-diff_PCIE`, say what its designers meant each of them to have.
#[test]
fn pairs_of_a_published_board_have_what_its_designers_meant() {
    let names = [
        "F.Cu", "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "In5.Cu", "In6.Cu", "B.Cu",
    ];
    let sheets = [0.12, 0.2, 0.24, 0.2, 0.24, 0.2, 0.12];
    let mut stackup = String::new();
    let mut layers = String::new();
    for (k, name) in names.iter().enumerate() {
        layers += &format!(r#"({k} "{name}" signal)"#);
        stackup += &format!(r#"(layer "{name}" (type "copper") (thickness 0.035))"#);
        if let Some(thick) = sheets.get(k) {
            let er = if [0, 6].contains(&k) { 4.3 } else { 4.39 };
            stackup += &format!(
                r#"(layer "dielectric {k}" (type "core") (thickness {thick}) (epsilon_r {er}) (loss_tangent 0.02))"#
            );
        }
    }
    for (layer, width, gap, meant) in [
        ("F.Cu", 0.155, 0.138, 85.0),
        ("B.Cu", 0.155, 0.138, 85.0),
        ("In3.Cu", 0.16, 0.138, 85.0),
        ("F.Cu", 0.125, 0.12, 100.0),
        ("B.Cu", 0.125, 0.12, 100.0),
    ] {
        let mut text = format!("(kicad_pcb (layers {layers}) (setup (stackup {stackup}))");
        for (net, y) in [("TX_P", 30.0), ("TX_N", 30.0 + width + gap)] {
            text += &format!(
                r#"(segment (start 10 {y}) (end 90 {y}) (width {width}) (layer "{layer}") (net "{net}"))"#
            );
            for (x, end) in [(10.0, "A"), (90.0, "B")] {
                text += &format!(
                    r#"(footprint "p" (layer "F.Cu") (at {x} {y}) (property "Reference" "U{net}{end}")
                       (pad "1" thru_hole circle (at 0 0) (size 0.1 0.1) (drill 0.05) (layers "*.Cu") (net "{net}")))"#
                );
            }
        }
        for plane in ["In1.Cu", "In2.Cu", "In4.Cu", "In6.Cu"] {
            text += &format!(
                r#"(zone (net "GND") (net_name "GND") (layer "{plane}") (filled_polygon (layer "{plane}") (pts {SOLID})))"#
            );
        }
        text += ")";
        let mut copper = BoardCopper::new(read_layout(&text).unwrap());
        assert!(copper.layout.has_stackup);
        let class = format!("{meant}Ohm");
        for net in 0..copper.layout.nets.len() {
            let asked = Asked {
                ohm: meant,
                class: class.clone(),
            };
            copper.asked.insert(net, asked);
        }
        let r = ask(&["TX_P", "TX_N"], &copper, &ImpedanceQuestion::default());
        assert_eq!(r.target_ohm, Some(meant));
        assert_eq!(r.verdict, LoopVerdict::Good, "{layer}: {}", r.headline);
        assert!(r.notes[0].contains(&class), "{:?}", r.notes);
        let [low, high] = r.ohm.unwrap();
        assert!(
            low > 0.9 * meant && high < 1.1 * meant,
            "{layer}: {low} {high}"
        );
    }
}
