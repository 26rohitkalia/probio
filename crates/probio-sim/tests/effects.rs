//! What a proposed fix does elsewhere: for each kind of change, a board where it breaks something
//! and one where it doesn't.

use std::fmt::Write as _;
use std::sync::atomic::AtomicBool;

mod common;

use common::{sheet, worker_files};
use probio_kicad::layout::{read_layout, Fill};
use probio_kicad::{figure, About, Assumptions, Figure, SchematicDocument, SpecAssertion};
use probio_sim::checks::effects::{effects_of, Design, Effects, EffectsVerdict, Proposal};
use probio_sim::copper::impedance::{judge, ImpedanceQuestion};
use probio_sim::copper::patch::Patch;
use probio_sim::copper::switching::{improve, inspect, rail_volts, stages, FixKind, Given};
use probio_sim::copper::BoardCopper;
use probio_sim::{AddedCapacitor, AnalysisConfig, DeckOptions, ValueChange, WarmWorkerPool};

/// Ask for the side effects. None if they need ngspice and it isn't installed.
fn ask(
    doc: &SchematicDocument,
    copper: Option<&BoardCopper>,
    given: &Assumptions,
    proposal: &Proposal,
) -> Effects {
    let found = effects_of(
        &Design {
            doc,
            copper,
            flows: None,
            plot: None,
            given,
            limits: &[] as &[SpecAssertion],
            opts: &DeckOptions::default(),
            analysis: &AnalysisConfig::Transient {
                step_s: 1e-5,
                stop_s: 2e-3,
                start_s: 0.0,
                max_step_s: None,
                uic: false,
            },
            pool: &|| {
                let (bin, lib) = worker_files().ok_or("ngspice is not installed")?;
                WarmWorkerPool::spawn(&bin, Some(&lib), None, &[], Some(2))
                    .map_err(|e| e.to_string())
            },
            cancel: &AtomicBool::new(false),
        },
        proposal,
        &mut |_| true,
    )
    .unwrap();
    println!("{found:#?}");
    // It can be sent somewhere and comes back as it was.
    let text = serde_json::to_string(proposal).unwrap();
    assert_eq!(&serde_json::from_str::<Proposal>(&text).unwrap(), proposal);
    found
}

const CHIPS: &str = "
    U1 x:TX TX A:output=USB_DP B:output=USB_DM C:output=SIG GND:power_in=GND
    U2 x:RX RX A:input=USB_DP B:input=USB_DM C:input=SIG GND:power_in=GND";

/// A pair that is too thin for 90 Ω over a plane, and a third track so far from its middle.
fn pair_board(third_mm: f64) -> BoardCopper {
    let mut text = String::from(
        r#"(kicad_pcb (general (thickness 0.27)) (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
        (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035)) (layer "dielectric 1" (type "core") (thickness 0.2) (epsilon_r 4.3) (loss_tangent 0.02)) (layer "B.Cu" (type "copper") (thickness 0.035))))"#,
    );
    let tracks = [
        ("USB_DP", 9.75),
        ("USB_DM", 10.25),
        ("SIG", 10.0 + third_mm),
    ];
    for (k, (net, y)) in tracks.into_iter().enumerate() {
        for (part, x) in [("U1", 10.0), ("U2", 60.0)] {
            let _ = write!(
                text,
                r#"(footprint "p" (layer "F.Cu") (at {x} {y}) (property "Reference" "{part}") (pad "{}" smd rect (at 0 0) (size 0.12 0.12) (layers "F.Cu") (net "{net}")))"#,
                k + 1
            );
        }
        let _ = write!(
            text,
            r#"(segment (start 10 {y}) (end 60 {y}) (width 0.12) (layer "F.Cu") (net "{net}"))"#
        );
    }
    text += r#"(zone (net "GND") (net_name "GND") (layer "B.Cu") (filled_polygon (layer "B.Cu") (pts (xy 0 0) (xy 70 0) (xy 70 30) (xy 0 30)))))"#;
    BoardCopper::new(read_layout(&text).unwrap())
}

#[test]
fn a_wider_pair_may_come_too_close_to_its_neighbour() {
    let doc = sheet(CHIPS);
    let given = Assumptions::default();
    let widened = |third_mm: f64| {
        let copper = pair_board(third_mm);
        let question = ImpedanceQuestion {
            net: Some("USB_DP".into()),
            ..ImpedanceQuestion::default()
        };
        let r = judge(&doc, &copper, &question).unwrap();
        let fix = &r.fixes[0];
        println!("{} {:?}", fix.text, fix.blocked_by);
        ask(&doc, Some(&copper), &given, &fix.proposal)
    };
    let close = widened(0.62);
    assert_eq!(close.verdict, EffectsVerdict::Breaks);
    let e = &close.effects[0];
    // Its pin and its track are as far away as each other.
    assert_eq!(
        (e.check.as_str(), e.what.as_str()),
        ("Clearance", "U1 pin 3")
    );
    assert!(close.headline.starts_with("Not recommended"));

    let far = widened(4.0);
    assert_eq!(far.verdict, EffectsVerdict::Clear, "{far:?}");
    assert!(["Clearance", "Impedance", "Crosstalk"]
        .iter()
        .all(|c| far.checked.iter().any(|x| x == c)));
}

#[test]
fn a_supply_zone_takes_the_ground_from_a_clock() {
    let doc = sheet(CHIPS);
    let copper = pair_board(4.0);
    let mut given = Assumptions::default();
    for (name, value) in [(figure::HERTZ, 25e6), (figure::RISE_SECONDS, 1e-9)] {
        given.set(About::Net("SIG"), name, Some(Figure::Number(value)));
    }
    let zone = |low: f64, high: f64| {
        let mut then = copper.layout.clone();
        then.nets.push("VCC".into());
        let mut now = copper.layout.clone();
        now.nets.push("VCC".into());
        then.fills.push(Fill {
            net: now.nets.len() - 1,
            layer: 1,
            outline: vec![[20.0, low], [40.0, low], [40.0, high], [20.0, high]],
        });
        let proposal = Proposal::Copper {
            patch: Patch::between(&now, &then),
            adds: Vec::new(),
        };
        ask(&doc, Some(&BoardCopper::new(now)), &given, &proposal)
    };
    let under = zone(12.0, 16.0);
    assert_eq!(under.verdict, EffectsVerdict::Breaks);
    let e = under
        .effects
        .iter()
        .find(|e| e.check == "Return path")
        .unwrap();
    assert_eq!(
        (e.what.as_str(), e.will.as_str()),
        ("SIG", "20 mm above VCC")
    );
    let away = zone(20.0, 26.0);
    assert_eq!(away.verdict, EffectsVerdict::Clear);
}

/// A step-down chip whose input capacitor sits 18 mm away, beside another chip on the same supply.
fn shared(also: bool) -> Effects {
    let mut lines = String::from(
        "V1 Simulation_SPICE:VDC 12 1=+12V 2=GND
         U1 Regulator_Switching:TPS54302 TPS54302 VIN:power_in=+12V GND:power_in=GND SW:output=SW FB:input=FB
         L1 Device:L 10u 1=SW 2=+5V
         C1 Device:C 10u/25V 1=+12V 2=GND field:Footprint=C_1206_3216Metric",
    );
    let part = |name: &str, x: f64, y: f64, pads: [(&str, f64); 2]| {
        let mut text = format!(
            r#"(footprint "p" (layer "F.Cu") (at {x} {y}) (property "Reference" "{name}")"#
        );
        for (k, (net, dx)) in pads.iter().enumerate() {
            let _ = write!(
                text,
                r#"(pad "{}" smd rect (at {dx} 0) (size 0.8 0.8) (layers "F.Cu") (net "{net}"))"#,
                k + 1
            );
        }
        text + ")"
    };
    let input = [("+12V", 0.0), ("GND", 3.0)];
    let mut board = String::from(
        r#"(kicad_pcb (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal))"#,
    );
    board += &part("U1", 50.0, 50.0, input);
    board += &part("U1", 50.0, 55.0, [("SW", 0.0), ("FB", 3.0)])
        .replace("pad \"1\"", "pad \"3\"")
        .replace("pad \"2\"", "pad \"4\"");
    board += &part("L1", 50.0, 62.0, [("SW", 0.0), ("+5V", 3.0)]);
    board += &part("C1", 50.0, 32.0, input);
    let mut last = 50.0;
    if also {
        lines += "\n U2 x:DRV DRV VDD:power_in=+12V GND:power_in=GND A:input=A";
        board += &part("U2", 50.0, 28.0, input);
        last = 54.0;
    }
    for (net, x) in [("+12V", 50.0), ("GND", 53.0)] {
        let _ = write!(
            board,
            r#"(segment (start {x} 50) (end {x} {}) (width 0.8) (layer "F.Cu") (net "{net}"))"#,
            if last > 50.0 { 28.0 } else { 32.0 }
        );
    }
    board += ")";
    let doc = sheet(&lines);
    let copper = BoardCopper::new(read_layout(&board).unwrap());
    let stage = stages(&doc).remove(0);
    let given = Given {
        rail_volts: rail_volts(&doc, &stage),
        ..Given::default()
    };
    let report = inspect(&doc, Some(&copper), &stage, &given, &mut |_| true).unwrap();
    let fixes = improve(&doc, &copper, &report, &given, &mut |_| true).unwrap();
    for f in &fixes {
        println!("{:?} {} {:.2} nH", f.kind, f.what, f.nanohenries);
    }
    let moved = fixes.iter().find(|f| f.kind == FixKind::MoveCapacitor);
    let none = Assumptions::default();
    ask(&doc, Some(&copper), &none, &moved.unwrap().proposal)
}

#[test]
fn a_capacitor_is_missed_where_it_was() {
    let missed = shared(true);
    assert!(
        missed
            .effects
            .iter()
            .any(|e| e.check == "Supply impedance" && e.what == "U2 on +12V"),
        "{missed:?}"
    );
    let alone = shared(false);
    assert!(alone.effects.is_empty(), "{alone:?}");
    assert!(alone.checked.iter().any(|c| c == "Switching loop"));
}

#[test]
fn slower_edges_need_the_time_for_them() {
    let doc = sheet(CHIPS);
    let slowed = |hertz: f64| {
        let mut given = Assumptions::default();
        given.set(
            About::Net("SIG"),
            figure::HERTZ,
            Some(Figure::Number(hertz)),
        );
        let proposal = Proposal::Edge {
            net: "SIG".into(),
            seconds: 50e-9,
        };
        ask(&doc, None, &given, &proposal)
    };
    assert_eq!(slowed(25e6).verdict, EffectsVerdict::Breaks);
    assert_eq!(slowed(400e3).verdict, EffectsVerdict::Clear);
    // Nothing says how fast it is, so nothing is promised.
    let proposal = Proposal::Edge {
        net: "SIG".into(),
        seconds: 50e-9,
    };
    let open = ask(&doc, None, &Assumptions::default(), &proposal);
    assert_eq!(open.verdict, EffectsVerdict::Unknown);
    assert_eq!(open.not_checked.len(), 1);
}

const FOLLOWER: &str = "
    V1 Simulation_SPICE:VDC 9 1=VCC 2=GND
    V2 Simulation_SPICE:VDC 1 1=SIG 2=GND
    U1 Amplifier_Operational:LM358 LM358 +=SIG -=OUT V+:power_in=VCC V-:power_in=GND OUT:output=OUT
    R1 Device:R 10k 1=OUT 2=GND";

#[test]
fn a_capacitor_at_an_amplifier_costs_phase_margin() {
    if worker_files().is_none() {
        return;
    }
    let doc = sheet(FOLLOWER);
    let loaded = |farads: f64| {
        let proposal = Proposal::Load {
            net: "OUT".into(),
            farads,
            ohm: None,
        };
        ask(&doc, None, &Assumptions::default(), &proposal)
    };
    let much = loaded(1e-6);
    assert_eq!(much.verdict, EffectsVerdict::Breaks);
    assert_eq!(much.effects[0].check, "Loop gain");
    let little = loaded(1e-12);
    assert!(little.effects.is_empty(), "{little:?}");
    assert!(little.checked.iter().any(|c| c == "Loop gain"));
}

#[test]
fn another_value_may_overload_another_part() {
    if worker_files().is_none() {
        return;
    }
    let doc = sheet(
        "V1 Simulation_SPICE:VDC 12 1=VIN 2=GND
         R1 Device:R 10k 1=VIN 2=OUT
         R2 Device:R 5k 1=OUT 2=GND
         C1 Device:C 1uF/6.3V 1=OUT 2=GND",
    );
    let with = |value: &str| {
        let change = ValueChange {
            part: "R2".into(),
            value: value.into(),
        };
        let proposal = Proposal::Values {
            changes: vec![change],
        };
        ask(&doc, None, &Assumptions::default(), &proposal)
    };
    let high = with("100k");
    assert_eq!(high.verdict, EffectsVerdict::Breaks);
    assert_eq!(high.effects[0].what, "C1");
    assert_eq!(with("4k").verdict, EffectsVerdict::Clear);
}

#[test]
fn a_fix_for_another_board_is_refused() {
    let doc = sheet(CHIPS);
    let proposal = Proposal::Copper {
        patch: Patch::widths(&pair_board(3.0).layout, &[0], 0.3),
        adds: vec![AddedCapacitor {
            net: "SIG".into(),
            farads: 1e-9,
            ohm: 0.01,
        }],
    };
    let given = Assumptions::default();
    let copper = pair_board(4.0);
    let found = std::panic::catch_unwind(|| ask(&doc, Some(&copper), &given, &proposal));
    assert!(found.is_err());
}
