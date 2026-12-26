//! Supplies, regulators, and what each part is asked to take.

use probio_core::value::{parse_kicad_component_value, ESeries};
use probio_core::NetId;
use probio_kicad::part_data::{fixed_volts, package_heating, regulator_reference_volts};
use probio_kicad::{harvest_ratings, ComponentClass, SchematicComponent};

use super::{amps, change, list, volts, watts, Basis, Board, Draft, NOTE, PROBLEM, RISK};
use crate::deck::RailSource;
use crate::instruments::extract_real_component_vi;
use crate::regulators::{
    feedback_design, is_ground, neighbours, net_of_pin, ohms, pins_of, regulator_input,
    regulator_output, stated_volts, FeedbackDesign, RegulatorShape,
};
use crate::supply_names::is_signal;

/// Air inside a closed case, which is what a part really sits in.
pub(super) const AMBIENT_C: f64 = 40.0;

pub(super) fn check(board: &mut Board) {
    stress(board);
    let explained = regulators(board);
    supplies(board, &explained);
    leds(board);
    polarity(board);
    gate_voltage(board);
}

fn mean(ys: &[f64]) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let n = ys.len().max(1) as f64;
    ys.iter().sum::<f64>() / n
}

/// Every part against the limits it has.
fn stress(board: &mut Board) {
    let input = board.input;
    let mut unsure = Vec::new();
    for report in input.stress.iter().filter(|s| s.status != "SAFE") {
        let Some(comp) = board
            .doc
            .components
            .iter()
            .find(|c| c.reference == report.reference)
        else {
            continue;
        };
        let ratings = harvest_ratings(comp);
        let averaged = ComponentClass::classify(comp) == ComponentClass::Resistor;
        let over = report.max_stress_pct > 100.0;
        let (what, reached, limit) = if report.stress_reason.starts_with("WVDC") {
            ("voltage", volts(report.peak_v), ratings.v_max_v.map(volts))
        } else if report.stress_reason.starts_with("Imax") {
            ("current", amps(report.peak_i), ratings.i_max_a.map(amps))
        } else {
            (
                "power",
                watts(if averaged {
                    report.mean_p_w
                } else {
                    report.peak_p_w
                }),
                ratings.p_max_w.map(watts),
            )
        };
        if pins_of(board.doc, comp)
            .filter_map(|p| p.net)
            .any(|n| board.doubtful.contains(&n))
        {
            unsure.push(comp.reference.as_str());
            continue;
        }
        let by_size = what == "power" && ratings.p_max_from_size;
        let limit = limit.unwrap_or_default();
        let why = if by_size {
            format!("It takes {reached} on average. A resistor of its size usually takes {limit}.")
        } else if averaged && what == "power" {
            format!("It takes {reached} on average. Its limit is {limit}.")
        } else {
            format!("It reaches {reached}. Its limit is {limit}.")
        };
        let fix = match what {
            "voltage" => "Use a part rated for a higher voltage.",
            "current" => "Lower the current, or use a part rated for more.",
            _ if by_size => {
                "Use a larger resistor, or set its Power_Rating field if it takes more."
            }
            _ => "Lower the current or the voltage across it, or use a part that takes more power.",
        };
        board.report(Draft {
            rule: "stress",
            severity: if over { PROBLEM } else { RISK },
            basis: if by_size {
                Basis::Assumed
            } else {
                Basis::Simulated
            },
            reference: &comp.reference,
            headline: format!("{:.0}% of its {what} limit", report.max_stress_pct),
            why,
            fix: fix.to_string(),
        });
    }
    // A part without limits cannot fail, which must not look like a pass.
    let mut unlimited = Vec::new();
    let mut checked = 0;
    for (i, comp) in board.doc.components.iter().enumerate() {
        let class = board.class[i];
        if !input.plot.is_some_and(|p| !p.is_complex) || !board.fitted[i] {
            continue;
        }
        let r = harvest_ratings(comp);
        if r.v_max_v.is_some() || r.i_max_a.is_some() || r.p_max_w.is_some() {
            checked += 1;
        } else if class == ComponentClass::Capacitor {
            unlimited.push(comp.reference.as_str());
        }
    }
    let mut skipped = Vec::new();
    if !unlimited.is_empty() {
        skipped.push(format!(
            "{}: no voltage rating on the schematic",
            list(&unlimited)
        ));
    }
    if !unsure.is_empty() {
        skipped.push(format!(
            "{}: parts around them are not simulated",
            list(&unsure)
        ));
    }
    board.cover("Voltage, current and power limits", checked, skipped);
}

pub(super) struct Target {
    pub volts: f64,
    pub dropout: f64,
    pub design: Option<FeedbackDesign>,
}

/// What a regulator should make, from its resistors or its part number.
pub(super) fn target(board: &Board, comp: &SchematicComponent) -> Option<Target> {
    if let Some(d) = feedback_design(board.doc, comp, board.input.edits) {
        return Some(Target {
            volts: d.volts(),
            dropout: 1.1,
            design: Some(d),
        });
    }
    fixed_volts(comp).map(|(volts, dropout)| Target {
        volts,
        dropout,
        design: None,
    })
}

/// Returns the outputs whose voltage is already explained by a finding here.
fn regulators(board: &mut Board) -> Vec<NetId> {
    let doc = board.doc;
    let mut explained = Vec::new();
    let mut checked = 0;
    let mut skipped = Vec::new();
    for (i, comp) in doc.components.iter().enumerate() {
        if board.class[i] != ComponentClass::Regulator || !board.fitted[i] {
            continue;
        }
        let Some(target) = target(board, comp) else {
            let why = if net_of_pin(doc, comp, &["FB", "VFB", "ADJ"]).is_some()
                && regulator_reference_volts(comp).is_none()
            {
                "its reference voltage is not known. Set a Vref field on it"
            } else {
                "can't tell what voltage it is set to"
            };
            skipped.push(format!("{}: {why}", comp.reference));
            continue;
        };
        let Some(output) = target
            .design
            .as_ref()
            .map(|d| d.output)
            .or_else(|| regulator_output(doc, comp))
        else {
            skipped.push(format!(
                "{}: can't tell which pin is its output",
                comp.reference
            ));
            continue;
        };
        checked += 1;
        if wrong_setting(board, comp, &target, output) {
            explained.push(output);
        }
        if no_headroom(board, comp, &target, output) {
            explained.push(output);
        }
        heat(board, comp, &target, output);
    }
    board.cover("Regulator settings, headroom and heat", checked, skipped);
    explained
}

/// The output is set to something else than its net's name says.
fn wrong_setting(
    board: &mut Board,
    comp: &SchematicComponent,
    target: &Target,
    output: NetId,
) -> bool {
    let name = board.net_name(output);
    let Some(named) = stated_volts(name) else {
        return false;
    };
    let off = (target.volts - named) / named;
    if off.abs() < 0.05 {
        return false;
    }
    let resistors = target.design.as_ref().filter(|d| !d.is_fixed());
    let why = resistors.map_or_else(
        || format!("Its part number says {}.", volts(target.volts)),
        |d| {
            format!(
                "Its reference is {}, and {} over {} multiplies that by {:.2}.",
                volts(d.reference_volts),
                d.upper.0,
                d.lower.0,
                target.volts / d.reference_volts
            )
        },
    );
    let (fix, remedy) = resistors.map_or_else(
        || {
            let fix = "Use the version of the part for this voltage, or rename the net.";
            (fix.to_string(), Vec::new())
        },
        |d| {
            let ohms = d.lower.1 * (named / d.reference_volts - 1.0);
            if ohms > 0.0 {
                // The common values if one of them is close, else the finer ones.
                let ohms = Some(ESeries::E24.snap(ohms))
                    .filter(|near| (near / ohms - 1.0).abs() < 0.01)
                    .unwrap_or_else(|| ESeries::E96.snap(ohms));
                let gives = d.reference_volts * (1.0 + ohms / d.lower.1);
                let fix = format!(
                    "{} at {} would give {}.",
                    d.upper.0,
                    probio_core::value::format_engineering(ohms, probio_core::Unit::Ohm),
                    volts(gives)
                );
                (fix, vec![change(&d.upper.0, ohms)])
            } else {
                let fix = "The name asks for less than this regulator can make.";
                (fix.to_string(), Vec::new())
            }
        },
    );
    board.report_with(
        Draft {
            rule: "regulator-setting",
            // Up to a tenth is often on purpose, to make up for a diode or a cable.
            severity: match off.abs() {
                o if o > 0.2 => PROBLEM,
                o if o > 0.1 => RISK,
                _ => NOTE,
            },
            basis: Basis::Calculated,
            reference: &comp.reference,
            headline: format!("Set to {} on {name}", volts(target.volts)),
            why,
            fix,
        },
        remedy,
    );
    true
}

/// The input is too low for the output.
fn no_headroom(
    board: &mut Board,
    comp: &SchematicComponent,
    target: &Target,
    output: NetId,
) -> bool {
    let steps_up = target
        .design
        .as_ref()
        .is_some_and(|d| d.shape == RegulatorShape::StepUp);
    let Some(input) = regulator_input(board.doc, comp).filter(|_| !steps_up) else {
        return false;
    };
    let Some(level) = board.level(input).filter(|l| l.settled > 0.1) else {
        return false;
    };
    let room = level.settled - target.volts;
    if room >= target.dropout {
        return false;
    }
    let switching = target
        .design
        .as_ref()
        .is_some_and(|d| d.shape == RegulatorShape::StepDown);
    let impossible = room < 0.05;
    if switching && !impossible {
        return false;
    }
    board.report(Draft {
        rule: "regulator-headroom",
        severity: if impossible { PROBLEM } else { NOTE },
        basis: if impossible {
            level.basis
        } else {
            Basis::Assumed
        },
        reference: &comp.reference,
        headline: if impossible {
            format!(
                "Can't make {} from {}",
                volts(target.volts),
                volts(level.settled)
            )
        } else {
            format!("Only {} above its output", volts(room))
        },
        why: format!(
            "{} is at {} and {} should be at {}. {}",
            board.describe(input),
            volts(level.settled),
            board.describe(output),
            volts(target.volts),
            if impossible {
                "A regulator of this kind can only lower a voltage.".to_string()
            } else {
                format!(
                    "Common regulators need about {}; low-dropout ones less.",
                    volts(target.dropout)
                )
            }
        ),
        fix: if impossible {
            "Raise the input voltage, or use a step-up regulator."
        } else {
            "Check the dropout voltage in its datasheet."
        }
        .to_string(),
    });
    true
}

fn heat(board: &mut Board, comp: &SchematicComponent, target: &Target, output: NetId) {
    if target
        .design
        .as_ref()
        .is_some_and(|d| d.shape != RegulatorShape::Linear)
    {
        return;
    }
    let input = board.input;
    let Some(plot) = input.plot.filter(|p| !p.is_complex) else {
        return;
    };
    if input
        .model_notes
        .iter()
        .any(|n| n.left_out && n.component == comp.id)
    {
        return;
    }
    let Some(from) = regulator_input(board.doc, comp).and_then(|n| board.simulated(n)) else {
        return;
    };
    let Some(to) = board.simulated(output) else {
        return;
    };
    let (_, current) = extract_real_component_vi(board.doc, comp, plot, input.ammeter_branches);
    let current = mean(&current).abs();
    let power = (from.settled - to.settled).max(0.0) * current;
    let Some(per_watt) = comp.prop("Footprint").and_then(package_heating) else {
        return;
    };
    let hot = AMBIENT_C + power * per_watt;
    if hot < 100.0 {
        return;
    }
    let loads_missing = input.model_notes.iter().any(|n| n.left_out);
    board.report(Draft {
        rule: "regulator-heat",
        severity: if hot > 150.0 { PROBLEM } else { RISK },
        basis: Basis::Assumed,
        reference: &comp.reference,
        headline: format!("Gets to about {hot:.0} °C"),
        why: format!(
            "It drops {} at {}, which is {} of heat{}. Its package warms by about {per_watt:.0} °C per watt, in {AMBIENT_C:.0} °C air.",
            volts(from.settled - to.settled),
            amps(current),
            watts(power),
            if loads_missing { ", and some loads are not simulated" } else { "" }
        ),
        fix: "Lower its input voltage, use a larger package with more copper, or a switching regulator.".to_string(),
    });
}

/// Supplies against the voltage in their name.
fn supplies(board: &mut Board, explained: &[NetId]) {
    if !board.input.plot.is_some_and(|p| !p.is_complex) {
        return;
    }
    let mut checked = 0;
    let mut skipped = Vec::new();
    for net in board.doc.nets.iter().filter(|n| !n.is_ground) {
        let rail = board.rail(net.id);
        // Held at a voltage by its name or by the user: nothing to compare.
        if rail.is_some_and(|r| {
            matches!(
                r.from,
                RailSource::Name | RailSource::Added | RailSource::Part
            )
        }) {
            continue;
        }
        if board.is_dead(net.id) {
            if rail.is_some_and(|r| r.from == RailSource::Unknown) {
                skipped.push(format!("{}: nothing feeds it", net.name));
            }
            continue;
        }
        let Some(named) = stated_volts(&net.name).filter(|_| !is_signal(&net.name)) else {
            continue;
        };
        let Some(level) = board.simulated(net.id) else {
            skipped.push(format!(
                "{}: a part that sets it is not simulated",
                net.name
            ));
            continue;
        };
        checked += 1;
        let off = (level.settled - named) / named;
        if off.abs() < 0.1 || explained.contains(&net.id) {
            continue;
        }
        let Some(pin) = board
            .fitted_pins_on(net.id)
            .next()
            .and_then(|p| board.doc.components.get(p.component.0 as usize))
        else {
            continue;
        };
        board.report(Draft {
            rule: "supply-voltage",
            severity: if off.abs() > 0.25 { PROBLEM } else { RISK },
            basis: Basis::Simulated,
            reference: &pin.reference,
            headline: format!("{} is at {}", net.name, volts(level.settled)),
            why: format!(
                "Its name says {}. During the run it is between {} and {}.",
                volts(named),
                volts(level.min),
                volts(level.max)
            ),
            fix: "Check what feeds it and how much current is drawn from it.".to_string(),
        });
    }
    board.cover("Supply voltages against their names", checked, skipped);
}

fn leds(board: &mut Board) {
    let input = board.input;
    let Some(plot) = input.plot.filter(|p| !p.is_complex) else {
        return;
    };
    let mut checked = 0;
    for (i, comp) in board.doc.components.iter().enumerate() {
        if board.class[i] != ComponentClass::Led || !board.fitted[i] {
            continue;
        }
        if pins_of(board.doc, comp)
            .filter_map(|p| p.net)
            .any(|n| board.doubtful.contains(&n))
        {
            continue;
        }
        checked += 1;
        if harvest_ratings(comp).i_max_a.is_some() {
            continue; // judged with the other limits
        }
        let (_, current) = extract_real_component_vi(board.doc, comp, plot, input.ammeter_branches);
        let average = mean(&current).abs();
        if average < 0.025 {
            continue;
        }
        // The one resistor it shares its current with, if there is just one.
        let mut series = pins_of(board.doc, comp)
            .filter_map(|p| p.net)
            .filter(|n| !is_ground(board.doc, *n) && board.rail(*n).is_none())
            .flat_map(|n| neighbours(board.doc, n, ComponentClass::Resistor));
        let remedy = match (series.next(), series.next()) {
            (Some((r, _)), None) => ohms(r, input.edits)
                .map(|now| change(&r.reference, ESeries::E24.at_least(now * average / 0.015)))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        };
        board.report_with(Draft {
            rule: "led-current",
            severity: if average > 0.1 { PROBLEM } else { RISK },
            basis: Basis::Assumed,
            reference: &comp.reference,
            headline: format!("{} through an LED", amps(average)),
            why: "Most small LEDs take 20 mA.".to_string(),
            fix: "Use a larger series resistor, or set its Current_Rating field if it takes more."
                .to_string(),
        }, remedy);
    }
    board.cover("LED currents", checked, Vec::new());
}

/// Electrolytic and tantalum capacitors the wrong way round.
fn polarity(board: &mut Board) {
    let mut checked = 0;
    for (i, comp) in board.doc.components.iter().enumerate() {
        let lib = comp.lib_id.to_ascii_uppercase();
        if board.class[i] != ComponentClass::Capacitor
            || !board.fitted[i]
            || !["POLARIZED", ":CP", "_POL"].iter().any(|k| lib.contains(k))
        {
            continue;
        }
        let pin = |wanted: [&str; 2]| {
            pins_of(board.doc, comp)
                .find(|p| wanted.contains(&p.name.as_str()) || wanted.contains(&p.number.as_str()))
                .and_then(|p| p.net)
        };
        let (Some(plus), Some(minus)) = (pin(["+", "1"]), pin(["-", "2"])) else {
            continue;
        };
        let at = |net| {
            board.level(net).filter(|l| {
                l.basis == Basis::Simulated || l.settled == 0.0 || board.rail(net).is_some()
            })
        };
        let (Some(p), Some(m)) = (at(plus), at(minus)) else {
            continue;
        };
        checked += 1;
        let across = p.settled - m.settled;
        if across > -0.5 {
            continue;
        }
        board.report(Draft {
            rule: "polarity",
            severity: PROBLEM,
            basis: Basis::Simulated,
            reference: &comp.reference,
            headline: format!("The wrong way round, at {}", volts(across)),
            why: format!(
                "Its plus side is on {} at {}, its minus side on {} at {}. A capacitor of this kind fails like that.",
                board.describe(plus),
                volts(p.settled),
                board.describe(minus),
                volts(m.settled)
            ),
            fix: "Turn it round.".to_string(),
        });
    }
    board.cover("Capacitor polarity", checked, Vec::new());
}

/// MOSFET gates are thin: most fail above 20 V.
fn gate_voltage(board: &mut Board) {
    let mut checked = 0;
    let input = board.input;
    let Some(plot) = input.plot.filter(|p| !p.is_complex) else {
        return;
    };
    for (i, comp) in board.doc.components.iter().enumerate() {
        if board.class[i] != ComponentClass::Mosfet || !board.fitted[i] {
            continue;
        }
        let ordered = crate::deck::resolve_ordered_pin_ids(board.doc, comp);
        let [_, gate, source, ..] = ordered[..] else {
            continue;
        };
        let net = |p: probio_core::PinId| board.doc.pins.get(p.0 as usize).and_then(|p| p.net);
        if [gate, source]
            .iter()
            .filter_map(|p| net(*p))
            .any(|n| board.doubtful.contains(&n))
        {
            continue;
        }
        checked += 1;
        let vg = crate::instruments::trace_for_pin(board.doc, plot, gate.0 as usize);
        let vs = crate::instruments::trace_for_pin(board.doc, plot, source.0 as usize);
        let most = vg
            .iter()
            .zip(vs.iter())
            .map(|(g, s)| (g - s).abs())
            .fold(0.0, f64::max);
        if most <= 20.0 {
            continue;
        }
        board.report(Draft {
            rule: "gate-voltage",
            severity: RISK,
            basis: Basis::Assumed,
            reference: &comp.reference,
            headline: format!("{} between gate and source", volts(most)),
            why: "Most MOSFETs take at most 20 V there.".to_string(),
            fix: "Limit the gate voltage with a divider or a Zener diode, or check the datasheet."
                .to_string(),
        });
    }
    board.cover("MOSFET gate voltages", checked, Vec::new());
}

/// Fitted capacitors on a net, and on what links of 0 Ω join it to.
pub(super) fn capacitors_on(board: &Board, net: NetId) -> usize {
    let fitted = |c: &SchematicComponent| board.fitted[c.id.0 as usize];
    let on = |net: NetId| {
        neighbours(board.doc, net, ComponentClass::Capacitor)
            .filter(|(c, _)| fitted(c))
            .count()
    };
    let is_link = |c: &SchematicComponent| {
        let text = c.short_value.as_ref().unwrap_or(&c.value);
        parse_kicad_component_value(text, true).is_ok_and(|v| v.value == 0.0)
    };
    let joined = neighbours(board.doc, net, ComponentClass::Resistor)
        .filter(|(c, far)| fitted(c) && *far != net && is_link(c))
        .map(|(_, far)| on(far));
    on(net) + joined.sum::<usize>()
}
