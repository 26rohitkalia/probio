//! Pairs on boards that are right, and on ones with a single thing wrong.

#![allow(clippy::format_push_string)]

use std::path::Path;

use probio_kicad::layout::read_layout;
use probio_kicad::{figure, parse_kicad_sch_str, About, Figure, SchematicDocument};
use probio_sim::copper::pairs::{judge, PairKind, PairQuestion, PairReport};
use probio_sim::copper::switching::LoopVerdict;
use probio_sim::copper::BoardCopper;

/// `U1` to `J1` by a pair, with resistors after the chip if their value is given, or capacitors.
fn schematic(names: [&str; 2], series: Option<&str>, chip: &str) -> SchematicDocument {
    let pins = r#"(pin passive line (at 0 0 0) (length 0) (name "A") (number "1")) (pin passive line (at 0 -10 0) (length 0) (name "B") (number "2")) (pin power_in line (at 0 -20 0) (length 0) (name "G") (number "3"))"#;
    let two = |name: &str| {
        format!(
            r#"(symbol "{name}" (symbol "s_1_1" (pin passive line (at 0 0 0) (length 0) (name "~") (number "1")) (pin passive line (at 10 0 0) (length 0) (name "~") (number "2"))))"#
        )
    };
    let (r, c) = (two("Device:R"), two("Device:C"));
    let mut text = format!(
        r#"(kicad_sch (version 20231120) (lib_symbols (symbol "{chip}" (symbol "s_1_1" {pins})) (symbol "Conn:Plug" (symbol "s_1_1" {pins}))
        {r} {c})"#
    );
    for (part, lib, x) in [("U1", chip, 100), ("J1", "Conn:Plug", 200)] {
        text += &format!(
            r#"(symbol (lib_id "{lib}") (at {x} 100 0) (unit 1) (uuid "{part}") (property "Reference" "{part}") (property "Value" "X")) (label "GND" (at {x} 120 0) (uuid "{part}g"))"#
        );
        for (k, name) in names.iter().enumerate() {
            let inner = if part == "U1" && series.is_some() {
                format!("IN{k}")
            } else {
                (*name).to_string()
            };
            text += &format!(
                r#"(label "{inner}" (at {x} {} 0) (uuid "{part}{k}"))"#,
                100 + 10 * k
            );
        }
    }
    if let Some(value) = series {
        for (k, name) in names.iter().enumerate() {
            let y = 200 + 20 * k;
            let lib = if value.ends_with('n') { "C" } else { "R" };
            text += &format!(
                r#"(symbol (lib_id "Device:{lib}") (at 100 {y} 0) (unit 1) (uuid "R{k}") (property "Reference" "{lib}{k}") (property "Value" "{value}"))
                (label "IN{k}" (at 100 {y} 0) (uuid "r{k}a")) (label "{name}" (at 110 {y} 0) (uuid "r{k}b"))"#
            );
        }
    }
    text += ")";
    parse_kicad_sch_str(&text, Path::new("t.kicad_sch")).unwrap()
}

const USB: [&str; 2] = ["USB_DP", "USB_DM"];
const SOLID: &str = "(xy 0 0) (xy 200 0) (xy 200 60) (xy 0 60)";

/// Track of one net through some points.
fn line(net: &str, width: f64, points: &[[f64; 2]]) -> String {
    let mut text = String::new();
    for w in points.windows(2) {
        text += &format!(
            r#"(segment (start {} {}) (end {} {}) (width {width}) (layer "F.Cu") (net "{net}"))"#,
            w[0][0], w[0][1], w[1][0], w[1][1]
        );
    }
    text
}

fn pad(part: &str, number: usize, net: &str, at: [f64; 2]) -> String {
    format!(
        r#"(footprint "p" (layer "F.Cu") (at {} {}) (property "Reference" "{part}") (pad "{number}" smd rect (at 0 0) (size 0.2 0.2) (layers "F.Cu") (net "{net}")))"#,
        at[0], at[1]
    )
}

/// 0.2 mm above a plane, where 0.27 mm wide tracks 0.2 mm apart have about 90 Ω.
fn board(copper: &str, plane: &str) -> BoardCopper {
    let text = format!(
        r#"(kicad_pcb (general (thickness 0.27)) (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
        (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035)) (layer "dielectric 1" (type "core") (thickness 0.2) (epsilon_r 4.3) (loss_tangent 0.02)) (layer "B.Cu" (type "copper") (thickness 0.035))))
        (gr_rect (start 0 0) (end 200 60) (layer "Edge.Cuts")) {copper}
        (zone (net "GND") (net_name "GND") (layer "B.Cu") (filled_polygon (layer "B.Cu") (pts {plane}))))"#
    );
    BoardCopper::new(read_layout(&text).unwrap())
}

const W: f64 = 0.27;
const APART: f64 = 0.47;

/// Straight from `x = 10`, this long.
fn straight(names: [&str; 2], long: f64, width: f64, apart: f64) -> String {
    names
        .iter()
        .enumerate()
        .map(|(k, net)| {
            let y = if k == 0 { 30.0 } else { 30.0 + apart };
            let (a, b) = ([10.0, y], [10.0 + long, y]);
            pad("U1", k + 1, net, a) + &pad("J1", k + 1, net, b) + &line(net, width, &[a, b])
        })
        .collect()
}

fn ask(doc: &SchematicDocument, copper: &BoardCopper, kind: PairKind) -> PairReport {
    let q = PairQuestion {
        net: Some(USB[1].into()),
        kind: Some(kind),
        ..PairQuestion::default()
    };
    let r = judge(doc, copper, &q).unwrap();
    println!(
        "{}: {} {}\n  eye {:?} common {:?} skew {}",
        r.row.headline, r.because, r.todo, r.row.eye, r.common, r.skew_ps
    );
    for c in &r.checks {
        println!(
            "  {} {} [{}] {:?} {}",
            c.name, c.value, c.limit, c.verdict, c.text
        );
    }
    r
}

fn verdict(r: &PairReport, name: &str) -> LoopVerdict {
    r.checks.iter().find(|c| c.name == name).unwrap().verdict
}

#[test]
fn a_good_pair_passes_with_an_open_eye() {
    let doc = schematic(USB, None, "Chip:Hub");
    let r = ask(
        &doc,
        &board(&straight(USB, 80.0, W, APART), SOLID),
        PairKind::UsbHigh,
    );
    assert!(r.row.verdict == LoopVerdict::Good && r.todo.is_empty() && r.fixes.is_empty());
    assert!(r.row.eye.unwrap() > 0.93 && r.common.unwrap() < 0.02 && r.skew_ps < 0.1);
    assert!((r.length_mm[0] - 80.0).abs() < 0.01);
    // 32 patterns between the two levels.
    assert_eq!(r.traces.len(), 32);
    let most = r
        .traces
        .iter()
        .flatten()
        .fold(0.0_f64, |m, p| m.max(p[1].abs()));
    assert!((0.95..1.2).contains(&most), "{most}");
}

#[test]
fn one_that_is_longer_is_named_and_makes_common_noise() {
    let doc = schematic(USB, None, "Chip:Hub");
    let mut copper = pad("U1", 1, USB[0], [10.0, 30.0]) + &pad("J1", 1, USB[0], [90.0, 30.0]);
    copper += &line(
        USB[0],
        W,
        &[
            [10.0, 30.0],
            [40.0, 30.0],
            [40.0, 24.0],
            [41.0, 24.0],
            [41.0, 30.0],
            [90.0, 30.0],
        ],
    );
    let y = 30.0 + APART;
    copper += &(pad("U1", 2, USB[1], [10.0, y]) + &pad("J1", 2, USB[1], [90.0, y]));
    copper += &line(USB[1], W, &[[10.0, y], [90.0, y]]);
    let r = ask(&doc, &board(&copper, SOLID), PairKind::UsbHigh);
    assert!((r.length_mm[0] - r.length_mm[1] - 12.0).abs() < 0.01);
    assert!((60.0..90.0).contains(&r.skew_ps));
    assert!(
        verdict(&r, "Length match") != LoopVerdict::Good
            && r.todo.contains("USB_DM 12.0 mm longer")
    );
    // By hand: 69 ps at the steepest part of the edge are 6.4 %.
    assert!((0.05..0.07).contains(&r.common.unwrap()));
    // It works all the same, so it is no fault.
    assert_eq!(r.row.verdict, LoopVerdict::Risky);
}

#[test]
fn wrong_width_comes_with_the_right_one() {
    let doc = schematic(USB, None, "Chip:Hub");
    let thin = board(&straight(USB, 150.0, 0.1, 0.8), SOLID);
    let r = ask(&doc, &thin, PairKind::UsbHigh);
    let good = ask(
        &doc,
        &board(&straight(USB, 150.0, W, APART), SOLID),
        PairKind::UsbHigh,
    );
    assert!(verdict(&r, "Impedance") != LoopVerdict::Good && !r.fixes.is_empty());
    assert!(r.row.eye.unwrap() < good.row.eye.unwrap() - 0.02);
    let f = &r.fixes[0];
    let wider = thin.with_widths(&f.sources.iter().map(|&s| (s, f.width)).collect::<Vec<_>>());
    let after = ask(&doc, &wider, PairKind::UsbHigh);
    assert!(verdict(&after, "Impedance") == LoopVerdict::Good && after.row.eye > r.row.eye);
}

#[test]
fn a_hole_in_the_plane_and_a_branch_are_found() {
    let doc = schematic(USB, None, "Chip:Hub");
    let half = "(xy 0 0) (xy 60 0) (xy 60 60) (xy 0 60)";
    let r = ask(
        &doc,
        &board(&straight(USB, 80.0, W, APART), half),
        PairKind::UsbHigh,
    );
    assert!(verdict(&r, "Plane") != LoopVerdict::Good && r.todo.contains("ground beneath"));
    let stub = straight(USB, 80.0, W, APART) + &line(USB[0], W, &[[50.0, 30.0], [50.0, 22.0]]);
    let r = ask(&doc, &board(&stub, SOLID), PairKind::UsbHigh);
    let c = r.checks.iter().find(|c| c.name == "Branches").unwrap();
    assert!(
        c.verdict != LoopVerdict::Good && c.value == "8.0 mm",
        "{}",
        c.value
    );
}

#[test]
fn a_branch_closes_the_eye_of_a_fast_link_and_not_that_of_a_slow_one() {
    let names = USB;
    let doc = schematic(names, None, "Chip:Hub");
    let eye = |branch: f64, kind| {
        let mut copper = straight(names, 80.0, W, APART);
        if branch > 0.0 {
            for (k, name) in names.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let (y, way) = (30.0 + APART * k as f64, [-1.0, 1.0][k]);
                copper += &line(name, W, &[[50.0, y], [50.0, y + way * branch]]);
            }
        }
        ask(&doc, &board(&copper, SOLID), kind).row.eye.unwrap()
    };
    // There and back on the long one takes one bit.
    let fast = [0.0, 3.0, 16.0].map(|mm| eye(mm, PairKind::Pcie));
    println!("{fast:?}");
    assert!(
        fast[0] > fast[1] + 0.01 && fast[1] > fast[2] + 0.1,
        "{fast:?}"
    );
    let slow = [0.0, 16.0].map(|mm| eye(mm, PairKind::UsbHigh));
    assert!(slow[0] - slow[1] < 0.05, "{slow:?}");
}

/// From the chip over 10 mm to a small part, and from there to the plug, `long` mm in all but its 1.
fn through_parts(names: [&str; 2], kind: &str, long: f64) -> BoardCopper {
    let mut copper = String::new();
    let end = 11.0 + long;
    for (k, net) in names.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let y = 30.0 + APART * k as f64;
        let inner = format!("IN{k}");
        copper += &(pad("U1", k + 1, &inner, [10.0, y])
            + &pad(&format!("{kind}{k}"), 1, &inner, [20.0, y]));
        copper +=
            &(pad(&format!("{kind}{k}"), 2, net, [21.0, y]) + &pad("J1", k + 1, net, [end, y]));
        copper +=
            &(line(&inner, W, &[[10.0, y], [20.0, y]]) + &line(net, W, &[[21.0, y], [end, y]]));
    }
    board(&copper, SOLID)
}

#[test]
fn a_fast_link_is_followed_through_its_capacitors_and_loses_strength() {
    let names = ["PCIE_TX_P", "PCIE_TX_N"];
    let doc = schematic(names, Some("100n"), "Chip:Hub");
    let [short, long] = [40.0, 180.0].map(|long| {
        judge(
            &doc,
            &through_parts(names, "C", long),
            &PairQuestion::default(),
        )
        .unwrap()
    });
    assert!(short.row.kind == PairKind::Pcie && short.is_kind_guess && short.pairs.len() == 1);
    assert!(
        (short.length_mm[0] - 40.0).abs() < 0.05,
        "{:?}",
        short.length_mm
    );
    let (a, b) = (short.row.eye.unwrap(), long.row.eye.unwrap());
    assert!(a > 0.8 && b < a - 0.1 && b > 0.3, "{a} {b}");
    assert_ne!(verdict(&long, "Length"), LoopVerdict::Good);
    // Too small to pass the signal on.
    let doc = schematic(names, Some("1n"), "Chip:Hub");
    let r = judge(
        &doc,
        &through_parts(names, "C", 40.0),
        &PairQuestion::default(),
    )
    .unwrap();
    assert!(r.length_mm[0] < 31.0);
}

#[test]
fn resistors_in_the_way_are_followed() {
    let doc = schematic(USB, Some("22"), "MCU_ST:STM32");
    let copper = through_parts(USB, "R", 59.0);
    let r = judge(&doc, &copper, &PairQuestion::default()).unwrap();
    assert!((r.length_mm[0] - 59.0).abs() < 0.05, "{:?}", r.length_mm);
    // A microcontroller, so 12 Mbit/s, where nearly any layout does.
    assert!(
        r.row.kind == PairKind::UsbFull && r.is_kind_guess && r.row.verdict == LoopVerdict::Good
    );
    assert!(r.row.eye.unwrap() > 0.9 && r.pairs.len() == 1);
}

#[test]
fn boards_without_a_pair_and_wrong_names_say_so() {
    let doc = schematic(["A", "B"], None, "Chip:Hub");
    let copper = board(&straight(["A", "B"], 50.0, W, APART), SOLID);
    let none = judge(&doc, &copper, &PairQuestion::default()).unwrap_err();
    assert!(none.contains("No pair"));
    // Names of a pair, but each goes its own way.
    let names = ["RAW_P", "RAW_N"];
    let doc = schematic(names, None, "Chip:Hub");
    let apart = board(&straight(names, 50.0, W, 12.0), SOLID);
    assert!(judge(&doc, &apart, &PairQuestion::default())
        .unwrap_err()
        .contains("run together"));
    let beside = judge(
        &doc,
        &board(&straight(names, 50.0, W, APART), SOLID),
        &PairQuestion::default(),
    )
    .unwrap();
    assert!(beside.notes.iter().any(|n| n.contains("assumed, neither")) && beside.together > 0.9);
    let doc = schematic(USB, None, "Chip:Hub");
    let copper = board(&straight(USB, 50.0, W, APART), SOLID);
    let q = PairQuestion {
        net: Some("GND".into()),
        kind: None,
        ..PairQuestion::default()
    };
    assert!(judge(&doc, &copper, &q).is_err());
    // What the project says about either half counts, and is no guess.
    let mut q = PairQuestion::default();
    let full = Figure::Text("usb_full".into());
    q.given
        .set(About::Net("USB_DM"), figure::CARRIES, Some(full));
    let r = judge(&doc, &copper, &q).unwrap();
    assert!(r.row.kind == PairKind::UsbFull && !r.is_kind_guess);
    // Without a word it is taken to be the fast kind.
    let r = judge(&doc, &copper, &PairQuestion::default()).unwrap();
    assert!(r.row.kind == PairKind::UsbHigh && r.row.net == "USB_DP");
}

/// A thick board of six layers. The pair dives to the third one and comes back up.
fn thick_board(names: [&str; 2], thick: f64) -> BoardCopper {
    let core = thick - 0.8;
    let layers = ["F.Cu", "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "B.Cu"];
    let gaps = [0.2, 0.2, core, 0.2, 0.2];
    let mut stack = String::new();
    for (k, name) in layers.iter().enumerate() {
        stack += &format!(r#"(layer "{name}" (type "copper") (thickness 0.035))"#);
        if let Some(gap) = gaps.get(k) {
            stack += &format!(
                r#"(layer "dielectric {k}" (type "core") (thickness {gap}) (epsilon_r 3.8) (loss_tangent 0.01))"#
            );
        }
    }
    let mut copper = String::new();
    let apart = 1.0;
    for (k, net) in names.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let y = 30.0 + apart * k as f64;
        copper += &(pad("U1", k + 1, net, [10.0, y]) + &pad("J1", k + 1, net, [90.0, y]));
        copper += &(line(net, 0.2, &[[10.0, y], [15.0, y]])
            + &line(net, 0.2, &[[85.0, y], [90.0, y]])
            + &line(net, 0.2, &[[15.0, y], [85.0, y]]).replace("F.Cu", "In2.Cu"));
        for x in [15.0, 85.0] {
            copper += &format!(
                r#"(via (at {x} {y}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "{net}"))"#
            );
        }
    }
    // Planes with an octagon left out around each via, cut in with a slit.
    for layer in ["In1.Cu", "In3.Cu", "In4.Cu"] {
        // Slits from the upper and lower edge, where no track is.
        let hole = |x: f64, y: f64, edge: f64| {
            let mut points = format!(" (xy {x} {edge})");
            let side = if edge < y { -0.48 } else { 0.48 };
            for n in 0..=8 {
                let (s, c) = (f64::from(n) * std::f64::consts::PI / 4.0).sin_cos();
                points += &format!(" (xy {} {})", x + side * s, y + side * c);
            }
            points + &format!(" (xy {x} {edge})")
        };
        let mut points = String::from("(xy 0 0)");
        points += &(hole(15.0, 30.0, 0.0) + &hole(85.0, 30.0, 0.0));
        points += " (xy 200 0) (xy 200 60)";
        points += &(hole(85.0, 31.0, 60.0) + &hole(15.0, 31.0, 60.0));
        points += " (xy 0 60)";
        copper += &format!(
            r#"(zone (net "GND") (net_name "GND") (layer "{layer}") (filled_polygon (layer "{layer}") (pts {points})))"#
        );
    }
    let text = format!(
        r#"(kicad_pcb (general (thickness {thick})) (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (8 "In3.Cu" signal) (10 "In4.Cu" signal) (2 "B.Cu" signal))
        (setup (stackup {stack})) (gr_rect (start 0 0) (end 200 60) (layer "Edge.Cuts")) {copper})"#
    );
    BoardCopper::new(read_layout(&text).unwrap())
}

#[test]
fn stubs_of_vias_count_where_the_board_is_thick_and_the_link_fast() {
    let names = ["PCIE_TX_P", "PCIE_TX_N"];
    let doc = schematic(names, None, "Chip:Hub");
    let find = |thick: f64, kind| {
        let q = PairQuestion {
            kind: Some(kind),
            ..PairQuestion::default()
        };
        let r = judge(&doc, &thick_board(names, thick), &q).unwrap();
        for v in &r.vias {
            println!("  {v:?}");
        }
        println!(
            "{thick} mm {:?} drilled {:?}: {}",
            r.row.eye, r.drilled_eye, r.todo
        );
        r
    };
    let thick = find(6.0, PairKind::Pcie);
    let thin = find(1.6, PairKind::Pcie);
    let slow = find(6.0, PairKind::UsbHigh);
    assert_eq!(thick.vias.len(), 4);
    assert!(thick
        .vias
        .iter()
        .all(|v| !v.is_left_out && matches!(v.layers, [0, 2] | [2, 0])));
    // Two of 5.2 mm, which is a quarter of a wave below 7 GHz.
    let notch = thick.vias[0].notch_ghz.unwrap();
    assert!((3.0..7.0).contains(&notch), "{notch}");
    assert!(thin.vias[0].notch_ghz.unwrap() > 2.0 * notch);
    assert!(thick.drilled_eye.unwrap() > thick.row.eye.unwrap() + 0.05);
    assert!(
        verdict(&thick, "Via stubs") != LoopVerdict::Good && thick.todo.contains("before In2.Cu")
    );
    assert!(thin.drilled_eye.is_none() && verdict(&thin, "Via stubs") == LoopVerdict::Good);
    assert!(slow.drilled_eye.is_none());
}

#[test]
fn vias_solved_in_3d_agree_with_round_ones_where_the_board_is_as_simple() {
    let doc = schematic(USB, None, "Chip:Hub");
    let copper = thick_board(USB, 1.6);
    let of = |in_3d: bool| {
        let q = PairQuestion {
            net: Some(USB[0].into()),
            kind: Some(PairKind::Pcie),
            in_3d,
            ..PairQuestion::default()
        };
        judge(&doc, &copper, &q).unwrap()
    };
    let (round, solid) = (of(false), of(true));
    for r in [&round, &solid] {
        println!("{:?} {:?}", r.row.eye, r.common);
        for v in &r.vias {
            println!("  {} {:?} {:?}", v.net, v.notch_ghz, v.window);
        }
    }
    assert!(round.vias.iter().all(|v| v.window.is_none()));
    let eyes = [&round, &solid].map(|r| r.row.eye.unwrap());
    assert!((eyes[0] - eyes[1]).abs() < 0.05, "{eyes:?}");
    // Both halves are alike, so nothing turns into common noise.
    assert!(solid.common.unwrap() < 0.02);
    for v in &solid.vias {
        let [low, high] = v.window.as_ref().unwrap().loss_db.unwrap();
        assert!(low > 0.0 && high > low && high < 6.0);
    }
    assert!(solid.notes[0].contains("4 of 4 vias are solved in 3D"));
    // Without a net there is nothing to choose it by.
    let q = PairQuestion {
        in_3d: true,
        ..PairQuestion::default()
    };
    assert!(judge(&doc, &copper, &q).is_err());
}

/// A four-port file: halves enter at 1 and 3 and leave at 2 and 4, later by `ns` and weaker by the
/// square root of frequency.
fn cable_file(name: &str, ns: f64, db_at_1_ghz: f64) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("probio_cable_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut text = String::from("! made for a test\n# GHz S DB R 50\n");
    for k in 1..=800 {
        let ghz = 0.025 * f64::from(k);
        let db = db_at_1_ghz * ghz.sqrt();
        // The same root turns the phase, or it would answer too early.
        let turn = -360.0 * ghz * ns - (db / 8.686).to_degrees();
        let (gone, through) = ("-200 0", format!("-{db} {turn}"));
        text += &format!("{ghz} {gone} {through} {gone} {gone}\n {through} {gone} {gone} {gone}\n {gone} {gone} {gone} {through}\n {gone} {gone} {through} {gone}\n");
    }
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn a_cable_from_a_file_closes_the_eye_by_its_loss() {
    let doc = schematic(USB, None, "Chip:Hub");
    let copper = board(&straight(USB, 80.0, W, APART), SOLID);
    let with = |file: Option<std::path::PathBuf>| {
        let q = PairQuestion {
            net: Some(USB[0].into()),
            kind: Some(PairKind::Pcie),
            cable_file: file.map(|f| f.to_string_lossy().into_owned()),
            ..PairQuestion::default()
        };
        let r = judge(&doc, &copper, &q).unwrap();
        println!("{:?}", r.row.eye);
        for c in r.checks.iter().filter(|c| c.name == "Cable") {
            println!("  {} {:?} {}", c.value, c.verdict, c.text);
        }
        r
    };
    let bare = with(None).row.eye.unwrap();
    let through = with(Some(cable_file("through.s4p", 0.05, 0.0)));
    assert!((through.row.eye.unwrap() - bare).abs() < 0.02);
    let short = with(Some(cable_file("short.s4p", 1.0, 2.0)))
        .row
        .eye
        .unwrap();
    let long = with(Some(cable_file("long.s4p", 5.0, 9.0)));
    assert!(short < bare - 0.05 && long.row.eye.unwrap() < short - 0.2);
    // The square root of 2.5 GHz.
    let row = long.checks.iter().find(|c| c.name == "Cable").unwrap();
    assert!(row.value == "-14.2 dB", "{}", row.value);
    // Without the file, the answer is said to be incomplete.
    let gone = with(Some("nowhere.s4p".into()));
    assert!((gone.row.eye.unwrap() - bare).abs() < 1e-9);
    assert_eq!(verdict(&gone, "Cable"), LoopVerdict::Open);
    assert_ne!(gone.row.verdict, LoopVerdict::Good);
    let other = with(Some("notes.txt".into()));
    assert!(other
        .checks
        .iter()
        .any(|c| c.text.contains("not a Touchstone file")));
}

#[test]
fn the_path_of_a_pair_lists_everything_on_its_way() {
    use probio_sim::copper::signal_path::path_of;
    use probio_sim::copper::signal_path::ElementKind::{self, Pad, Track, Via};
    let names = ["PCIE_TX_P", "PCIE_TX_N"];
    let doc = schematic(names, None, "Chip:Hub");
    let path = path_of(&doc, &thick_board(names, 1.6), names[0]).unwrap();
    for e in &path {
        println!("{e:?}");
    }
    let kinds: Vec<ElementKind> = path.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [Pad, Track, Via, Track, Via, Track, Pad]);
    assert!(path[0].name == "U1.1" && path[6].name == "J1.1");
    assert!(path[2].name == "F.Cu to In2.Cu" && path[4].name == "In2.Cu to F.Cu");
    assert!((path[2].stub_mm.unwrap() - 1.305).abs() < 1e-6);
    assert!((path[3].mm - 70.0).abs() < 1.0 && path[3].ohm.is_some());
    // Through what is in its way.
    let names = ["PCIE_TX_P", "PCIE_TX_N"];
    let doc = schematic(names, Some("100n"), "Chip:Hub");
    let path = path_of(&doc, &through_parts(names, "C", 40.0), names[1]).unwrap();
    let kinds: Vec<ElementKind> = path.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [Pad, Track, ElementKind::Series, Track, Pad]);
    assert_eq!(path[2].name, "C1");
    assert!(path_of(&doc, &through_parts(names, "C", 40.0), "GND").is_err());
}
