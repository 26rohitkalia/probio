//! What a chip sees of its supply: finding chips and capacitors, their ways over the board, and the
//! fewest capacitors that do.

use std::fmt::Write as _;
use std::path::Path;

use probio_kicad::layout::read_layout;
use probio_kicad::{parse_kicad_sch_str, SchematicDocument};
use probio_sim::copper::supply::{
    loads, Load, Need, SupplyCopper, SupplyReport, SupplyVerdict, UP_TO_HZ,
};
use probio_sim::copper::BoardCopper;

/// A chip on +3V3 fed through a plug, with capacitors by reference, value and footprint.
fn schematic(capacitors: &[(&str, &str, &str)]) -> SchematicDocument {
    let two = r#"(pin passive line (at 0 0 0) (length 0) (name "1") (number "1")) (pin passive line (at 0 10 0) (length 0) (name "2") (number "2"))"#;
    let chip = r#"(pin power_in line (at 0 0 0) (length 0) (name "VDD") (number "1")) (pin power_in line (at 0 10 0) (length 0) (name "GND") (number "2")) (pin input line (at 0 20 0) (length 0) (name "IN") (number "3"))"#;
    let mut text = format!(
        r#"(kicad_sch (version 20231120) (lib_symbols
          (symbol "MCU:Thing" (symbol "s_1_1" {chip})) (symbol "Device:C" (symbol "s_1_1" {two})) (symbol "Conn:Two" (symbol "s_1_1" {two}))
          (symbol "power:+3V3" (power) (symbol "s_1_1" (pin power_in line (at 0 0 0) (length 0) (name "+3V3") (number "1")))))
          (symbol (lib_id "power:+3V3") (at 0 200 0) (unit 1) (uuid "pwr") (property "Reference" "\#PWR1") (property "Value" "+3V3"))
          (label "+3V3" (at 0 200 0) (uuid "lp"))"#
    )
    .replace("\\#", "#");
    let mut place = |x: usize, lib: &str, name: &str, value: &str, footprint: &str| {
        let _ = write!(
            text,
            r#"(symbol (lib_id "{lib}") (at {x} 200 0) (unit 1) (uuid "{name}") (property "Reference" "{name}") (property "Value" "{value}") (property "Footprint" "{footprint}"))
               (label "+3V3" (at {x} 200 0) (uuid "{name}a")) (label "GND" (at {x} 190 0) (uuid "{name}b"))"#
        );
    };
    place(100, "MCU:Thing", "U1", "Thing", "");
    place(200, "Conn:Two", "J1", "Plug", "");
    for (k, (name, value, footprint)) in capacitors.iter().enumerate() {
        place(300 + 100 * k, "Device:C", name, value, footprint);
    }
    text += ")";
    parse_kicad_sch_str(&text, Path::new("t.kicad_sch")).unwrap()
}

/// Four layers with ground and +3V3 inside, the chip in the middle, and every capacitor so many
/// millimetres to its right, each pad with a via beside it.
fn board(capacitors: &[(&str, f64)], is_routed: bool) -> BoardCopper {
    let mut text = r#"(kicad_pcb (general (thickness 1.6)) (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal) (2 "B.Cu" signal))"#.to_string();
    let mut part = |name: &str, x: f64| {
        let _ = write!(
            text,
            r#"(footprint "p" (layer "F.Cu") (at {x} 30) (property "Reference" "{name}")
               (pad "1" smd rect (at 0 -0.8) (size 0.8 0.8) (layers "F.Cu") (net "+3V3"))
               (pad "2" smd rect (at 0 0.8) (size 0.8 0.8) (layers "F.Cu") (net "GND")))"#
        );
        if !is_routed {
            return;
        }
        for (net, y, side) in [("+3V3", 29.2, -0.9), ("GND", 30.8, 0.9)] {
            let to = y + side;
            let _ = write!(
                text,
                r#"(segment (start {x} {y}) (end {x} {to}) (width 0.5) (layer "F.Cu") (net "{net}"))
                   (via (at {x} {to}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net "{net}"))"#
            );
        }
    };
    part("U1", 30.0);
    for (name, far) in capacitors {
        part(name, 30.0 + far);
    }
    for (net, layer) in [("GND", "In1.Cu"), ("+3V3", "In2.Cu")] {
        let _ = write!(
            text,
            r#"(zone (net_name "{net}") (net "{net}") (layer "{layer}") (filled_polygon (layer "{layer}") (pts (xy 5 5) (xy 95 5) (xy 95 55) (xy 5 55))))"#
        );
    }
    text += ")";
    BoardCopper::new(read_layout(&text).unwrap())
}

const SMALL: &str = "Capacitor_SMD:C_0603_1608Metric";

fn need(ohm: f64) -> Need {
    Need {
        volts: Some(3.3),
        target_ohm: ohm,
        up_to_hz: UP_TO_HZ,
    }
}

fn load(doc: &SchematicDocument) -> Load {
    let all = loads(doc);
    assert_eq!(all.len(), 1, "{all:?}");
    all[0].clone()
}

fn ask(
    capacitors: &[(&str, &str, &str)],
    places: &[(&str, f64)],
    ohm: f64,
) -> (SupplyCopper, SupplyReport, BoardCopper) {
    let doc = schematic(capacitors);
    let copper = board(places, true);
    let found = SupplyCopper::new(&doc, Some(&copper), &load(&doc), Some(3.3), &mut |_| true);
    let supply = found.unwrap();
    let report = supply.judge(need(ohm));
    (supply, report, copper)
}

#[test]
fn chips_and_what_feeds_them_are_found() {
    let doc = schematic(&[("C1", "100n", SMALL), ("C2", "10u", SMALL)]);
    let l = load(&doc);
    assert_eq!((l.part.as_str(), l.net.as_str()), ("U1", "+3V3"));
    assert_eq!((l.volts, l.capacitors), (Some(3.3), 2));
    let supply = SupplyCopper::new(&doc, None, &l, Some(3.3), &mut |_| true).unwrap();
    let r = supply.judge(need(0.5));
    assert_eq!(r.source.as_deref(), Some("J1"));
    assert!(r.because.contains("no board"), "{}", r.because);
    assert!(r.capacitors.iter().all(|c| c.estimated));
    let big = r.capacitors.iter().find(|c| c.model.part == "C2").unwrap();
    assert!(
        big.model.farads[1] < 9.5e-6 && big.model.farads[0] > 2e-6,
        "{big:?}"
    );
}

#[test]
fn a_capacitor_further_away_is_worth_less() {
    let one = [("C1", "1u", SMALL)];
    let nh = |far: f64| ask(&one, &[("C1", far)], 0.5).1.capacitors[0].nanohenries;
    let (near, middle, far) = (nh(3.0), nh(10.0), nh(30.0));
    println!("{near:.2}, {middle:.2}, {far:.2} nH");
    assert!(near < middle && middle < far);
    // The planes as a cavity (see `planes_spread_current_like_a_cavity`) take 0.57 nH more for
    // 27 mm more. Over a track it would be more than 10.
    assert!((far - near - 0.57).abs() < 0.2, "{near} {far}");
    // Where the parts lie on the grid hardly matters.
    for more in [0.1, 0.17] {
        let moved = nh(30.0 + more);
        assert!((moved / far - 1.0).abs() < 0.06, "{far} {moved}");
    }
}

#[test]
fn more_capacitors_never_hurt_much_and_the_fewest_are_found() {
    let many = [
        ("C1", "10u", SMALL),
        ("C2", "100n", SMALL),
        ("C3", "100n", SMALL),
        ("C4", "100n", SMALL),
        ("C5", "100n", SMALL),
    ];
    let places = [
        ("C1", 4.0),
        ("C2", 6.0),
        ("C3", 8.0),
        ("C4", 10.0),
        ("C5", 12.0),
    ];
    let (_, r, _) = ask(&many, &places, 1.6);
    assert_eq!(
        r.verdict,
        SupplyVerdict::Good,
        "{} {}",
        r.headline,
        r.because
    );
    assert!((r.holds_to_hz.unwrap() / UP_TO_HZ - 1.0).abs() < 1e-3);
    let spare: Vec<&str> = r
        .capacitors
        .iter()
        .filter(|c| c.spare)
        .map(|c| c.model.part.as_str())
        .collect();
    assert!((1..5).contains(&spare.len()), "{spare:?}");
    // Without those it still holds.
    let kept: Vec<_> = many
        .iter()
        .copied()
        .filter(|c| !spare.contains(&c.0))
        .collect();
    let there: Vec<_> = places
        .iter()
        .copied()
        .filter(|c| !spare.contains(&c.0))
        .collect();
    let (_, r, _) = ask(&kept, &there, 1.6);
    assert_eq!(r.verdict, SupplyVerdict::Good, "{}", r.because);
    let shares: f64 = r.capacitors.iter().map(|c| c.share).sum();
    assert!((shares - 1.0).abs() < 1e-6);
}

#[test]
fn what_only_good_capacitors_meet_is_marginal() {
    let one = [("C1", "10u", SMALL)];
    let at = |ohm: f64| ask(&one, &[("C1", 3.0)], ohm).1;
    let (least, most): (f64, f64) = (0.05, 50.0);
    // From a target that nothing meets to one that everything meets, marginal lies between.
    let seen: Vec<(SupplyVerdict, bool)> = (0..40)
        .map(|k| at(least * (most / least).powf(f64::from(k) / 39.0)))
        .map(|r| (r.verdict, r.marginal))
        .collect();
    let first = seen.iter().position(|s| s.1).expect("a marginal one");
    assert!(seen[..first].iter().all(|s| s.0 != SupplyVerdict::Good));
    assert!(seen
        .iter()
        .filter(|s| s.1)
        .all(|s| s.0 == SupplyVerdict::Risky));
    assert_eq!(seen[39], (SupplyVerdict::Good, false));
}

#[test]
fn too_little_is_seen_and_made_good() {
    let (supply, r, copper) = ask(&[("C1", "100n", SMALL)], &[("C1", 20.0)], 0.8);
    // What feeds it is assumed, so it is not called worse than risky.
    assert_eq!(r.verdict, SupplyVerdict::Risky, "{}", r.because);
    assert!(r.because.contains("assumed for J1"), "{}", r.because);
    let fixes = supply.improve(&copper, need(0.8), &mut |_| true).unwrap();
    assert_eq!(fixes.len(), 1);
    println!("{}: {:?}", fixes[0].text, fixes[0].weakest);
    assert!(fixes[0].weakest.times < 0.5 * r.weakest.times);
    assert_eq!(fixes[0].ohms.len(), r.hertz.len());
    assert_eq!(fixes[0].outline.len(), 2 * fixes[0].farads.len());
    assert!(fixes[0].text.contains("next to U1"));
    // Nothing to do where the target is met.
    assert_eq!(
        supply.improve(&copper, need(500.0), &mut |_| true).unwrap(),
        []
    );
}

#[test]
fn what_is_missing_is_said() {
    let doc = schematic(&[("C1", "100n", SMALL)]);
    let l = load(&doc);
    let loose = board(&[("C1", 5.0)], false);
    let supply = SupplyCopper::new(&doc, Some(&loose), &l, Some(3.3), &mut |_| true).unwrap();
    let r = supply.judge(need(0.5));
    assert_eq!((r.verdict, r.holds_to_hz), (SupplyVerdict::Open, None));
    assert_eq!(r.unrouted, ["C1"]);
    let bare = schematic(&[]);
    let supply = SupplyCopper::new(&bare, None, &load(&bare), None, &mut |_| true).unwrap();
    let r = supply.judge(need(0.5));
    assert_eq!(r.verdict, SupplyVerdict::Bad);
    assert!(r.headline.contains("No capacitor"), "{}", r.headline);
    let copper = board(&[("C1", 5.0)], true);
    assert!(SupplyCopper::new(&doc, Some(&copper), &l, None, &mut |_| false).is_none());
    assert!(need(0.0).checked().is_err() && need(1.0).checked().is_ok());
}

/// Two ways of solving the same copper: every loop in full, and the planes as cavities.
#[test]
fn planes_and_loops_agree_until_the_planes_resonate() {
    let parts = [("C1", "100n", SMALL), ("C2", "10u", SMALL)];
    let (supply, r, copper) = ask(&parts, &[("C1", 5.0), ("C2", 12.0)], 0.5);
    assert!(r.planes_to_hz.is_none());
    let supply = supply.with_planes(Some(&copper));
    let with = supply.judge(need(0.5));
    assert_eq!(with.planes_to_hz, Some(1e9));
    // 90 by 50 mm of FR-4: half a wave along the longer side.
    let first = with.planes_resonate_hz.unwrap();
    let want = 299.792e9 / 2.0 / 90.0 / 4.4_f64.sqrt();
    println!("{first:e} {want:e}");
    assert!((first / want - 1.0).abs() < 0.05);
    let ohms = |r: &SupplyReport, hertz: f64| {
        let k = r.hertz.iter().position(|f| *f >= hertz).unwrap();
        r.ohms[k]
    };
    for hertz in [5.2e7, 6e7, 8e7] {
        let (a, b) = (ohms(&r, hertz), ohms(&with, hertz));
        println!("{hertz:e} {a} {b}");
        assert!((b / a - 1.0).abs() < 0.12);
    }
    assert!(*with.hertz.last().unwrap() > 9e8);
}
