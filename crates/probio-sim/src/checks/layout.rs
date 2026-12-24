//! How the board is laid out where it matters for noise: the way back for fast signals, the loop a
//! regulator switches, and how far capacitors are from what they serve.
//!
//! These are habits that keep a board quiet, not a measurement. Nothing here says that a board
//! would pass an emissions test, so all of it is a note, never a problem.

use std::collections::HashMap;

use probio_core::dsp::measure_waveform;
use probio_core::{NetId, Unit};
use probio_kicad::layout::{distance, is_inside, BoardLayout, Fill, Point};
use probio_kicad::ComponentClass;

use super::copper::{find_on_board, regulators, OnBoard};
use super::{volts, Basis, Board, Draft, NOTE};
use crate::copper::BoardCopper;
use crate::deck::sanitize_node_name;
use crate::regulators::{is_ground, neighbours, pin_name, RegulatorShape};

/// Edges slower than this are not fast enough to care where the current returns.
const FAST_S: f64 = 20e-9;
/// Copper under a track may be missing for this long, as between the pads of a part.
const GAP_MM: f64 = 3.0;
/// A ground via this near takes the return current along to the other layer.
const VIA_MM: f64 = 5.0;
/// Further from a chip than this, a capacitor's track undoes much of what it is there for.
const CAPACITOR_MM: f64 = 12.0;
/// The most notes of one kind. The worst come first.
const MOST: usize = 4;

type Pads<'a> = HashMap<(&'a str, &'a str), Vec<usize>>;

/// A signal that switches fast.
struct Fast {
    net: NetId,
    /// Volts per second, or 0 if only its name says that it is fast.
    speed: f64,
    why: String,
    basis: Basis,
}

/// Clocks and pairs that are fast by what they are.
fn is_fast_by_name(name: &str) -> bool {
    let name = name.rsplit('/').next().unwrap_or(name).to_ascii_uppercase();
    let words: Vec<&str> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let is_clock = words.iter().any(|w| {
        matches!(
            *w,
            "CLK" | "CLOCK" | "SCK" | "SCLK" | "MCLK" | "BCLK" | "REFCLK" | "HSCLK"
        )
    });
    let is_bus = |w: &&str| matches!(*w, "USB" | "HDMI" | "LVDS" | "ETH");
    let is_pair = words.iter().any(is_bus)
        && (name.ends_with(['+', '-'])
            || words
                .last()
                .is_some_and(|w| matches!(*w, "P" | "N" | "DP" | "DM" | "DN")));
    is_clock || is_pair
}

fn fast_nets(board: &Board) -> Vec<Fast> {
    let mut out = Vec::new();
    let plot = board
        .input
        .plot
        .filter(|p| !p.is_complex && p.x_unit == Unit::Second);
    for net in board.doc.nets.iter().filter(|n| !n.is_ground) {
        let trace = plot.and_then(|p| {
            let node = sanitize_node_name(&net.name);
            p.find_trace(&net.name).or_else(|| p.find_trace(&node))
        });
        let level = board.simulated(net.id);
        let swings = level.is_some_and(|l| l.max - l.min > 0.5);
        if let (Some(plot), Some(trace), true) = (plot, trace, swings) {
            let Ok(m) = measure_waveform(&plot.x, &trace.values.as_real()) else {
                continue;
            };
            let edge = [m.rise_time_s, m.fall_time_s].into_iter().flatten();
            let edge = edge.fold(f64::INFINITY, f64::min);
            // Once at power-up is not switching.
            if edge < FAST_S && m.freq_hz.is_some() {
                out.push(Fast {
                    net: net.id,
                    speed: m.vpp / edge.max(1e-12),
                    why: format!(
                        "It switches {} in {}",
                        volts(m.vpp),
                        probio_core::value::format_engineering(edge, Unit::Second)
                    ),
                    basis: Basis::Simulated,
                });
            }
        } else if is_fast_by_name(&net.name) {
            out.push(Fast {
                net: net.id,
                speed: 0.0,
                why: "Its name says that it is a fast signal".to_string(),
                basis: Basis::Assumed,
            });
        }
    }
    out.sort_by(|a, b| b.speed.total_cmp(&a.speed));
    out
}

/// The zones a return current can use, by layer.
struct Planes<'a> {
    fills: Vec<(&'a Fill, [Point; 2])>,
}

impl<'a> Planes<'a> {
    fn new(layout: &'a BoardLayout, nets: &[usize]) -> Self {
        let fills = layout
            .fills
            .iter()
            .filter(|f| nets.contains(&f.net))
            .map(|f| {
                let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
                for p in &f.outline {
                    for k in 0..2 {
                        low[k] = low[k].min(p[k]);
                        high[k] = high[k].max(p[k]);
                    }
                }
                (f, [low, high])
            })
            .collect();
        Self { fills }
    }

    /// There is a plane on some other layer here.
    fn under(&self, p: Point, layer: usize) -> bool {
        self.fills.iter().any(|(f, [low, high])| {
            f.layer != layer
                && (low[0]..=high[0]).contains(&p[0])
                && (low[1]..=high[1]).contains(&p[1])
                && is_inside(&f.outline, p)
        })
    }
}

/// The length of a net's tracks that has no plane under it though the rest does, and where.
fn uncovered(layout: &BoardLayout, planes: &Planes, net: usize) -> Option<(f64, Point)> {
    const STEP: f64 = 0.4;
    let (mut bare, mut all) = (0.0, 0.0);
    let mut longest: (f64, Point) = (0.0, [0.0; 2]);
    for t in layout.tracks.iter().filter(|t| t.net == net) {
        let length = distance(t.from, t.to);
        all += length;
        let steps = (1..=5000)
            .find(|&n| length / f64::from(n) <= STEP)
            .unwrap_or(5000);
        let mut missing = 0.0;
        for k in 0..steps {
            let k = (f64::from(k) + 0.5) / f64::from(steps);
            let at = [
                t.from[0] + (t.to[0] - t.from[0]) * k,
                t.from[1] + (t.to[1] - t.from[1]) * k,
            ];
            if !planes.under(at, t.layer) {
                missing += length / f64::from(steps);
            }
        }
        bare += missing;
        if missing > longest.0 {
            let middle = [(t.from[0] + t.to[0]) / 2.0, (t.from[1] + t.to[1]) / 2.0];
            longest = (missing, middle);
        }
    }
    // A net that never had a plane is another kind of board, not a mistake at one place.
    (bare > GAP_MM && bare < 0.7 * all).then_some((bare, longest.1))
}

/// Pads of a part on a net.
fn pads_of<'p>(board: &Board, on: &'p OnBoard, part: &str) -> Vec<&'p usize> {
    on.pads
        .iter()
        .filter(|(pin, _)| board.doc.components[pin.component.0 as usize].part == part)
        .flat_map(|(_, pads)| pads)
        .collect()
}

/// Distance between the nearest pads of two parts on a net, and the middle between them.
fn apart(
    board: &Board,
    layout: &BoardLayout,
    on: &OnBoard,
    a: &str,
    b: &str,
) -> Option<(f64, Point)> {
    let (first, second) = (pads_of(board, on, a), pads_of(board, on, b));
    let pairs = first
        .iter()
        .flat_map(|p| second.iter().map(move |q| (p, q)));
    pairs
        .map(|(&&p, &&q)| {
            let (p, q) = (layout.pads[p].at, layout.pads[q].at);
            (distance(p, q), [(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0])
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

/// The capacitor between a net and ground that is nearest to a part, on both sides together.
fn nearest_capacitor<'a>(
    board: &Board<'a>,
    layout: &BoardLayout,
    pads: &Pads,
    copper: &BoardCopper,
    part: &str,
    net: NetId,
) -> Option<(f64, Point, &'a str)> {
    let on = find_on_board(board, pads, copper, net)?;
    neighbours(board.doc, net, ComponentClass::Capacitor)
        .filter(|(_, far)| is_ground(board.doc, *far))
        .filter_map(|(c, _)| {
            let (far, middle) = apart(board, layout, &on, part, &c.part)?;
            Some((far, middle, c.part.as_str()))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

pub(super) fn check(board: &mut Board) {
    let Some(copper) = board.input.copper else {
        return;
    };
    let layout = &copper.layout;
    if layout.tracks.is_empty() {
        return;
    }
    let mut pads: Pads = HashMap::new();
    for (i, pad) in layout.pads.iter().enumerate() {
        pads.entry((&pad.reference, &pad.number))
            .or_default()
            .push(i);
    }
    let mut found: Vec<(Draft, Point)> = Vec::new();
    let mut skipped = Vec::new();
    let mut checked = 0;

    let grounds: Vec<usize> = board
        .doc
        .nets
        .iter()
        .filter(|n| n.is_ground)
        .filter_map(|n| Some(find_on_board(board, &pads, copper, n.id)?.net))
        .collect();
    let planes = Planes::new(layout, &grounds);
    let fast = fast_nets(board);
    if planes.fills.is_empty() {
        if !fast.is_empty() {
            skipped.push(
                "There is no filled ground zone, so nothing to follow the fast signals over"
                    .to_string(),
            );
        }
    } else {
        let (mut gaps, mut turns) = (0, 0);
        for f in &fast {
            let Some(on) = find_on_board(board, &pads, copper, f.net) else {
                continue;
            };
            checked += 1;
            let Some((pin, _)) = on.pads.first() else {
                continue;
            };
            let part = board.doc.components[pin.component.0 as usize].part.as_str();
            let name = board.net_name(f.net);
            if let Some((bare, at)) = uncovered(layout, &planes, on.net).filter(|_| gaps < MOST) {
                gaps += 1;
                found.push((
                    Draft {
                        rule: "return-gap",
                        severity: NOTE,
                        basis: f.basis,
                        reference: part,
                        headline: format!("{name} runs {bare:.0} mm without ground under it"),
                        why: format!("{}. Its return current has to go round the gap, and that loop gives off noise.", f.why),
                        fix: "Close the gap in the ground zone, or lead the track around it.".to_string(),
                    },
                    at,
                ));
            }
            let lonely = layout
                .vias
                .iter()
                .filter(|v| v.net == on.net)
                .map(|v| {
                    let ways = layout.vias.iter().filter(|g| grounds.contains(&g.net));
                    let through = layout.pads.iter().filter(|p| {
                        p.layers.len() > 1 && p.net.is_some_and(|n| grounds.contains(&n))
                    });
                    let near = ways
                        .map(|g| distance(g.at, v.at))
                        .chain(through.map(|p| distance(p.at, v.at)))
                        .fold(f64::INFINITY, f64::min);
                    (near, v.at)
                })
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .filter(|(near, _)| *near > VIA_MM && near.is_finite() && turns < MOST);
            if let Some((near, at)) = lonely {
                turns += 1;
                found.push((
                    Draft {
                        rule: "lonely-via",
                        severity: NOTE,
                        basis: f.basis,
                        reference: part,
                        headline: format!("{name} changes layer {near:.0} mm from the nearest ground via"),
                        why: format!("{}. Its return current changes layer as well, and has to go to that via to do it.", f.why),
                        fix: "Put a ground via next to it.".to_string(),
                    },
                    at,
                ));
            }
        }
    }

    let regulators = regulators(board);
    for r in regulators
        .iter()
        .filter(|r| r.shape != RegulatorShape::Linear)
    {
        // A step-up regulator pulses its output, a step-down one its input.
        let (net, side) = match r.shape {
            RegulatorShape::StepUp => (r.output, "output"),
            _ => (r.input, "input"),
        };
        let Some((far, at, capacitor)) =
            nearest_capacitor(board, layout, &pads, copper, r.part, net)
        else {
            continue;
        };
        checked += 1;
        if far > CAPACITOR_MM {
            found.push((
                Draft {
                    rule: "switching-loop",
                    severity: NOTE,
                    basis: Basis::Calculated,
                    reference: r.part,
                    headline: format!("The nearest capacitor on its {side} is {far:.0} mm away"),
                    why: format!("The current it switches flows in the loop between {} and {capacitor}. The larger that loop, the more noise it gives off and the more its switch rings.", r.part),
                    fix: format!("Move {capacitor} next to its {side} and ground pins."),
                },
                at,
            ));
        }
    }

    let mut distant: Vec<(f64, Point, &str, &str, NetId, String)> = Vec::new();
    for chip in &board.chips {
        let is_regulator = regulators.iter().any(|r| r.part == chip.part);
        let mut seen: Vec<NetId> = Vec::new();
        for pin in chip.pins(board.doc).filter(|p| board.is_supply_pin(p)) {
            let Some(net) = pin.net.filter(|n| !is_regulator && !seen.contains(n)) else {
                continue;
            };
            seen.push(net);
            if let Some((far, at, capacitor)) =
                nearest_capacitor(board, layout, &pads, copper, chip.part, net)
            {
                checked += 1;
                if far > CAPACITOR_MM {
                    distant.push((far, at, chip.part, capacitor, net, pin_name(pin)));
                }
            }
        }
    }
    distant.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (far, at, part, capacitor, net, pin) in distant.into_iter().take(MOST) {
        found.push((
            Draft {
                rule: "far-capacitor",
                severity: NOTE,
                basis: Basis::Calculated,
                reference: part,
                headline: format!("The nearest capacitor to its {pin} pin is {far:.0} mm away"),
                why: format!("{capacitor} on {} is there for the short bursts of current it takes. A long track holds those back.", board.describe(net)),
                fix: format!("Move a capacitor next to {part}, or add one."),
            },
            at,
        ));
    }
    for (draft, at) in found {
        board.report_at(draft, at);
    }
    board.cover("Layout that keeps the board quiet", checked, skipped);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_is_known_by_its_name() {
        for name in ["/SPI_CLK", "CLK", "MCU/SCK", "USB_D+", "/usb/USB_DP"] {
            assert!(is_fast_by_name(name), "{name}");
        }
        for name in [
            "BLOCK",
            "CLKEN_N",
            "USB_VBUS",
            "+5V",
            "Net-(R1-Pad1)",
            "USB_EN",
        ] {
            assert!(!is_fast_by_name(name), "{name}");
        }
    }
}
