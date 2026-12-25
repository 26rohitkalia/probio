//! The loop a power stage switches: capacitor, upper switch, lower switch and back.
//!
//! Its current stops and starts in nanoseconds, so every nanohenry of it adds to the voltage the
//! switches have to take and to what the board gives off. The inductance of its copper is solved from
//! the board. What the insides of parts add is an estimate, and so are ringing and peak voltage,
//! which are only given as a range.

use std::f64::consts::PI;
use std::fmt::Write as _;

use probio_core::NetId;
use probio_field::peec::{Field, Port};
use probio_kicad::layout::{distance, is_inside, BoardLayout, Fill, Pad, Point, Track, Via};
use probio_kicad::{harvest_ratings, ComponentClass, SchematicComponent, SchematicDocument};
use serde::Serialize;

use super::room::{off_line, room_for};
use super::wiring::{around, places, Effort, ACCURACY, EDGE_HZ, MARGIN_MM};
use super::BoardCopper;
use crate::deck::resolve_ordered_pin_ids;
use crate::regulators::{
    is_ground, neighbours, net_of_pin, ohms, pins_of, GROUND, INPUT, OUTPUT, SWITCH,
};

/// A resistor that measures the current, and the net between it and the switch.
type Shunt = Option<(String, NetId)>;

/// A change to try: its kind and name, the board with it, its loop, and what to outline on which layer.
type Try = (FixKind, String, BoardLayout, Placed, Vec<Vec<Point>>, usize);

/// Capacitors beyond the nearest few carry next to nothing of a fast edge.
const MOST_CAPACITORS: usize = 4;
/// Nor do those this much further than twice as far as the nearest, there and back.
const FAR_MM: f64 = 12.0;
/// How far around it the copper of a loop is followed if it doesn't close nearby.
const WIDE_MM: f64 = 16.0;
/// A capacitor further from the switches than this isn't part of any loop.
const LOST_MM: f64 = 40.0;
/// Room a zone leaves around the copper of other nets.
const PLANE_GAP_MM: f64 = 0.2;
const AWAY: &str = "mm away";
/// A resistor this small between the lower switch and ground measures current.
const SHUNT_OHM: f64 = 0.5;
/// Distance kept from other copper by what is tried.
const CLEARANCE_MM: f64 = 0.2;
/// Inductance inside a part, per millimetre between the pads the current uses.
const BODY_NH_PER_MM: f64 = 0.4;
/// The body of a capacitor lies flat and wide.
const CAPACITOR_NH_PER_MM: f64 = 0.3;
/// Of one lead of a part that goes through the board.
const LEAD_NH: f64 = 6.0;
/// How much of a rail the peak may go above it if the ratings of the switches aren't known.
const USUAL_OVERSHOOT: f64 = 0.3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StageKind {
    StepDown,
    StepUp,
    HalfBridge,
}

/// Where a converter switches.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stage {
    /// The part that names it: the chip, or the lower switch.
    pub name: String,
    pub kind: StageKind,
    #[serde(skip)]
    pub rail: NetId,
    #[serde(skip)]
    pub switch: NetId,
    #[serde(skip)]
    pub back: NetId,
    /// Parts that join the switching node to the rail and to ground. One chip can be both.
    pub upper: String,
    pub lower: String,
    /// A resistor between the lower switch and ground, and the net between them.
    #[serde(skip)]
    pub shunt: Option<(String, NetId)>,
    /// Those between the rail and ground.
    pub capacitors: Vec<String>,
}

fn fitted(comp: &SchematicComponent) -> bool {
    !comp.dnp && ComponentClass::classify(comp) != ComponentClass::DnpMechanical
}

/// A resistor from this net to ground that is there to measure current.
fn shunt_of(doc: &SchematicDocument, net: NetId) -> Option<(String, NetId)> {
    neighbours(doc, net, ComponentClass::Resistor)
        .filter(|(r, far)| is_ground(doc, *far) && fitted(r))
        .find(|(r, _)| ohms(r, &std::collections::HashMap::new()).is_some_and(|o| o <= SHUNT_OHM))
        .map(|(r, far)| (r.part.clone(), far))
}

/// Parts on one net, each once.
fn parts_on(doc: &SchematicDocument, net: NetId) -> Vec<&SchematicComponent> {
    let mut out: Vec<&SchematicComponent> = Vec::new();
    let pins = doc.nets.get(net.0 as usize).map(|n| &n.pins);
    for pin in pins.into_iter().flatten() {
        let comp = doc
            .pins
            .get(pin.0 as usize)
            .and_then(|p| doc.components.get(p.component.0 as usize));
        if let Some(c) = comp.filter(|c| fitted(c)) {
            if !out.iter().any(|o| o.id == c.id) {
                out.push(c);
            }
        }
    }
    out
}

/// Every power stage on a schematic whose switching node, rail and ground can be told.
#[must_use]
pub fn stages(doc: &SchematicDocument) -> Vec<Stage> {
    doc.nets
        .iter()
        .filter(|n| !n.is_ground)
        .filter_map(|n| stage_at(doc, n.id))
        .collect()
}

#[allow(clippy::similar_names)]
fn stage_at(doc: &SchematicDocument, node: NetId) -> Option<Stage> {
    let coils: Vec<NetId> = neighbours(doc, node, ComponentClass::Inductor)
        .filter(|(c, _)| fitted(c))
        .map(|(_, far)| far)
        .collect();
    // From strongest to weakest: a transistor of its own, a diode, the inside of a chip.
    let mut uppers: Vec<(u8, &str, NetId)> = Vec::new();
    let mut lowers: Vec<(u8, &str, NetId, Shunt)> = Vec::new();
    let mut transistors = 0;
    for comp in parts_on(doc, node) {
        let class = ComponentClass::classify(comp);
        let part = comp.part.as_str();
        let mut add = |rank: u8, far: NetId, may_be_upper: bool, may_be_lower: bool| {
            if far == node {
            } else if is_ground(doc, far) {
                if may_be_lower {
                    lowers.push((rank, part, far, None));
                }
            } else if let Some(shunt) = shunt_of(doc, far).filter(|_| may_be_lower) {
                lowers.push((rank, part, shunt.1, Some((shunt.0, far))));
            } else if may_be_upper {
                uppers.push((rank, part, far));
            }
        };
        match class {
            ComponentClass::Mosfet | ComponentClass::Bjt => {
                let order = resolve_ordered_pin_ids(doc, comp);
                let net = |i: usize| doc.pins.get(order.get(i)?.0 as usize)?.net;
                if let (Some(a), Some(b)) = (net(0), net(2)) {
                    if a == node || b == node {
                        transistors += 1;
                        add(0, if a == node { b } else { a }, true, true);
                    }
                }
            }
            ComponentClass::Diode => {
                let order = resolve_ordered_pin_ids(doc, comp);
                let net = |i: usize| doc.pins.get(order.get(i)?.0 as usize)?.net;
                if let (Some(anode), Some(cathode)) = (net(0), net(1)) {
                    if anode == node {
                        add(1, cathode, true, false);
                    } else if cathode == node {
                        add(1, anode, false, true);
                    }
                }
            }
            ComponentClass::Regulator | ComponentClass::Subcircuit
                if net_of_pin(doc, comp, SWITCH) == Some(node)
                    || net_of_pin(doc, comp, OUTPUT) == Some(node) =>
            {
                let named = net_of_pin(doc, comp, SWITCH) == Some(node);
                if let Some(ground) = net_of_pin(doc, comp, GROUND).filter(|_| named) {
                    add(2, ground, false, true);
                }
                let input = net_of_pin(doc, comp, INPUT);
                // With the coil on its input side it steps up, out of its output pin.
                let rail = if input.is_some_and(|i| coils.contains(&i)) {
                    net_of_pin(doc, comp, OUTPUT)
                } else {
                    input
                };
                if let Some(rail) = rail {
                    add(2, rail, true, false);
                }
            }
            _ => {}
        }
    }
    uppers.sort_by_key(|u| u.0);
    lowers.sort_by_key(|l| l.0);
    let (_, upper, rail) = *uppers.first()?;
    let (_, lower, back, shunt) = lowers.first()?.clone();
    let is_bridge = transistors >= 2 && upper != lower;
    if coils.is_empty() && !is_bridge {
        return None;
    }
    // A diode to a rail and one to ground clamp a signal, they don't switch it.
    if uppers[0].0 == 1 && lowers[0].0 == 1 {
        return None;
    }
    // A coil beside its switch is a load, such as a relay.
    if coils.contains(&rail) {
        return None;
    }
    let kind = match (uppers[0].0, lowers[0].0) {
        (0, 0) => StageKind::HalfBridge,
        (1, _) => StageKind::StepUp,
        (2, 2) => {
            let steps_down = doc
                .components
                .iter()
                .any(|c| c.part == upper && net_of_pin(doc, c, INPUT) == Some(rail));
            if steps_down {
                StageKind::StepDown
            } else {
                StageKind::StepUp
            }
        }
        _ => StageKind::StepDown,
    };
    let mut capacitors: Vec<String> = Vec::new();
    for (c, far) in neighbours(doc, rail, ComponentClass::Capacitor) {
        if far == back && fitted(c) && !capacitors.contains(&c.part) {
            capacitors.push(c.part.clone());
        }
    }
    let name = if uppers[0].0 == 2 { upper } else { lower };
    Some(Stage {
        name: name.to_string(),
        kind,
        rail,
        switch: node,
        back,
        upper: upper.to_string(),
        lower: lower.to_string(),
        shunt,
        capacitors,
    })
}

/// From one group of pads to another on one net.
#[derive(Debug, Clone)]
struct Hop {
    net: NetId,
    from: Vec<usize>,
    to: Vec<usize>,
}

#[derive(Debug, Clone)]
struct Capacitor {
    part: String,
    rail: Vec<usize>,
    back: Vec<usize>,
}

/// A stage on a board.
#[derive(Debug, Clone)]
struct Placed {
    /// Between the switches, and on to the shunt.
    middle: Vec<Hop>,
    capacitors: Vec<Capacitor>,
    rail: (NetId, Vec<usize>),
    back: (NetId, Vec<usize>),
    /// Inductance inside the switches.
    bodies_nh: f64,
    /// The nearest capacitor and how far it is, even if that is too far.
    nearest_mm: Option<(f64, String)>,
}

fn nearest(layout: &BoardLayout, a: &[usize], b: &[usize]) -> Option<(f64, usize, usize)> {
    a.iter()
        .flat_map(|&p| b.iter().map(move |&q| (p, q)))
        .map(|(p, q)| (distance(layout.pads[p].at, layout.pads[q].at), p, q))
        .min_by(|x, y| x.0.total_cmp(&y.0))
}

impl Placed {
    /// Err names what isn't on the board.
    fn new(doc: &SchematicDocument, layout: &BoardLayout, stage: &Stage) -> Result<Self, String> {
        let places = places(doc, layout);
        let on = |net: NetId, part: &str| -> Result<Vec<usize>, String> {
            places
                .get(&net.0)
                .and_then(|t| t.iter().find(|t| t.part == part))
                .map(|t| t.pads.clone())
                .ok_or_else(|| part.to_string())
        };
        let mut middle = Vec::new();
        let mut bodies_nh = 0.0;
        let mut body = |a: &[usize], b: &[usize]| {
            if let Some((mm, p, q)) = nearest(layout, a, b) {
                bodies_nh += if layout.pads[p].hole > 0.0 || layout.pads[q].hole > 0.0 {
                    2.0 * LEAD_NH
                } else {
                    BODY_NH_PER_MM * mm
                };
            }
        };
        let upper_rail = on(stage.rail, &stage.upper)?;
        let lower_end = stage.shunt.as_ref().map_or(stage.back, |s| s.1);
        let lower_back = on(lower_end, &stage.lower)?;
        if stage.upper == stage.lower {
            body(&upper_rail, &lower_back);
        } else {
            let (from, to) = (
                on(stage.switch, &stage.upper)?,
                on(stage.switch, &stage.lower)?,
            );
            body(&upper_rail, &from);
            body(&to, &lower_back);
            middle.push(Hop {
                net: stage.switch,
                from,
                to,
            });
        }
        let back = if let Some((part, net)) = &stage.shunt {
            let to = on(*net, part)?;
            let far = on(stage.back, part)?;
            body(&to, &far);
            middle.push(Hop {
                net: *net,
                from: lower_back,
                to,
            });
            far
        } else {
            lower_back
        };
        let mut capacitors: Vec<(f64, Capacitor)> = stage
            .capacitors
            .iter()
            .filter_map(|part| {
                let c = Capacitor {
                    part: part.clone(),
                    rail: on(stage.rail, part).ok()?,
                    back: on(stage.back, part).ok()?,
                };
                let near = nearest(layout, &c.rail, &upper_rail)?.0;
                Some((near + nearest(layout, &c.back, &back)?.0, c))
            })
            .collect();
        capacitors.sort_by(|a, b| a.0.total_cmp(&b.0));
        // One across the board does nothing for an edge that is over in nanoseconds.
        let far = capacitors.first().map_or(0.0, |c| 2.0 * c.0 + FAR_MM);
        capacitors.retain(|c| c.0 <= far);
        capacitors.truncate(MOST_CAPACITORS);
        let nearest_mm = capacitors.first().map(|c| (c.0 / 2.0, c.1.part.clone()));
        capacitors.retain(|c| c.0 / 2.0 < LOST_MM);
        Ok(Self {
            middle,
            capacitors: capacitors.into_iter().map(|c| c.1).collect(),
            rail: (stage.rail, upper_rail),
            back: (stage.back, back),
            bodies_nh,
            nearest_mm,
        })
    }

    fn body_of(layout: &BoardLayout, c: &Capacitor) -> f64 {
        match nearest(layout, &c.rail, &c.back) {
            Some((_, p, _)) if layout.pads[p].hole > 0.0 => LEAD_NH * 2.0,
            Some((mm, _, _)) => CAPACITOR_NH_PER_MM * mm,
            None => 0.0,
        }
    }
}

/// How much of the loop one capacitor carries.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CapacitorShare {
    pub part: String,
    /// Of the copper to it and back, with no other capacitor there.
    pub nanohenries: f64,
    /// Of the current of a fast edge, from 0 to 1.
    pub share: f64,
}

/// Where the inductance of the loop is.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Piece {
    pub net: String,
    pub nanohenries: f64,
}

/// Current per millimetre where the loop runs, for one ampere in it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FlowMap {
    pub origin: Point,
    pub pitch: f64,
    pub columns: usize,
    /// By layer: its number, and a value for each cell, row by row.
    pub layers: Vec<(usize, Vec<f64>)>,
}

/// The copper of the loop.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoopCopper {
    /// Of all the copper together, with the current split between the capacitors as it does.
    pub nanohenries: f64,
    /// Of which in vias and plated holes.
    pub in_vias: f64,
    /// What is inside the capacitors, estimated from their size.
    pub capacitors_nh: f64,
    pub capacitors: Vec<CapacitorShare>,
    pub pieces: Vec<Piece>,
    pub milliohms: f64,
    pub grid_mm: f64,
    pub map: FlowMap,
    pub middle: Point,
}

fn invert(mut m: Vec<Vec<f64>>) -> Vec<Vec<f64>> {
    let n = m.len();
    let mut out = vec![vec![0.0; n]; n];
    for (i, row) in out.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for k in 0..n {
        let pivot = m[k][k];
        for j in 0..n {
            m[k][j] /= pivot;
            out[k][j] /= pivot;
        }
        for i in (0..n).filter(|&i| i != k) {
            let f = m[i][k];
            for j in 0..n {
                let (a, b) = (m[k][j], out[k][j]);
                m[i][j] -= f * a;
                out[i][j] -= f * b;
            }
        }
    }
    out
}

fn solve(
    doc: &SchematicDocument,
    layout: &BoardLayout,
    placed: &Placed,
    progress: &mut dyn FnMut(f64) -> bool,
) -> Result<LoopCopper, String> {
    // Most loops close within a few millimetres. Some only by a via further away.
    let near = solve_within(doc, layout, placed, MARGIN_MM, progress);
    match near {
        Err(why) if why.contains("not routed") => {
            solve_within(doc, layout, placed, WIDE_MM, progress)
        }
        found => found,
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn solve_within(
    doc: &SchematicDocument,
    layout: &BoardLayout,
    placed: &Placed,
    margin: f64,
    progress: &mut dyn FnMut(f64) -> bool,
) -> Result<LoopCopper, String> {
    // The way round, in the direction of the current: out of a capacitor on the rail, through the
    // switches, and back to it.
    let mut hops = placed.middle.clone();
    for c in &placed.capacitors {
        hops.push(Hop {
            net: placed.rail.0,
            from: c.rail.clone(),
            to: placed.rail.1.clone(),
        });
        hops.push(Hop {
            net: placed.back.0,
            from: placed.back.1.clone(),
            to: c.back.clone(),
        });
    }
    let pads: Vec<&Pad> = hops
        .iter()
        .flat_map(|h| h.from.iter().chain(&h.to))
        .map(|&p| &layout.pads[p])
        .collect();
    let nets = pads.iter().filter_map(|p| p.net).collect();
    let metal =
        around(layout, &pads, &nets, margin, effort()).ok_or("The loop is too large to solve")?;
    let field = Field::for_edges(&metal, EDGE_HZ);
    let nodes = |pads: &[usize]| {
        let mut all: Vec<u32> = Vec::new();
        for pad in pads.iter().map(|&p| &layout.pads[p]) {
            let (Some(net), Some(&layer)) = (pad.net, pad.layers.first()) else {
                continue;
            };
            let net = u32::try_from(net).unwrap_or(u32::MAX);
            all.extend(metal.nodes_near(net, layer, pad.at, pad.reach(), |p| pad.contains(p, 0.0)));
        }
        all.sort_unstable();
        all.dedup();
        all
    };
    let pads_net = |pads: &[usize]| pads.first().and_then(|&p| layout.pads[p].net);
    let name = |n: NetId| doc.nets[n.0 as usize].name.clone();
    let mut ports = Vec::new();
    // Which port a hop became. Pads on top of each other have nothing between them.
    let mut port_of: Vec<Option<usize>> = Vec::new();
    for h in &hops {
        let port = Port {
            plus: nodes(&h.from),
            minus: nodes(&h.to),
        };
        if port.plus.iter().any(|n| port.minus.contains(n)) {
            port_of.push(None);
            continue;
        }
        if !field.joins(&port) {
            let empty = pads_net(&h.from).is_some_and(|n| layout.unfilled.contains(&n));
            return Err(if empty {
                format!(
                    "The zone of {} is not filled. Press B in KiCad and save",
                    name(h.net)
                )
            } else {
                format!(
                    "{} is not routed between {} and {} yet",
                    name(h.net),
                    layout.pads[h.from[0]].reference,
                    layout.pads[h.to[0]].reference
                )
            });
        }
        port_of.push(Some(ports.len()));
        ports.push(port);
    }
    if ports.is_empty() {
        return Err("The loop is too small to solve".to_string());
    }
    if !progress(0.2) {
        return Err(String::new());
    }
    let count = ports.len() as f64;
    let fast = field
        .fast(&ports, ACCURACY, &mut |done| {
            progress(0.2 + 0.75 * done as f64 / count)
        })
        .ok_or_else(String::new)?;
    let l = |a: Option<usize>, b: Option<usize>| match (a, b) {
        (Some(a), Some(b)) => fast.nanohenries[a][b],
        _ => 0.0,
    };
    // Each capacitor closes a loop of its own, through what they share.
    let shared = placed.middle.len();
    let loops: Vec<Vec<Option<usize>>> = (0..placed.capacitors.len())
        .map(|c| {
            (0..shared)
                .chain([shared + 2 * c, shared + 2 * c + 1])
                .map(|h| port_of[h])
                .collect()
        })
        .collect();
    let between = |a: usize, b: usize| -> f64 {
        loops[a]
            .iter()
            .flat_map(|&p| loops[b].iter().map(move |&q| l(p, q)))
            .sum()
    };
    let bodies: Vec<f64> = placed
        .capacitors
        .iter()
        .map(|c| Placed::body_of(layout, c))
        .collect();
    let n = loops.len();
    let matrix: Vec<Vec<f64>> = (0..n)
        .map(|a| {
            (0..n)
                .map(|b| between(a, b) + if a == b { bodies[a].max(1e-3) } else { 0.0 })
                .collect()
        })
        .collect();
    let inverse = invert(matrix.clone());
    let taken: Vec<f64> = inverse.iter().map(|r| r.iter().sum()).collect();
    let all: f64 = taken.iter().sum();
    let share: Vec<f64> = taken.iter().map(|t| t / all).collect();
    let capacitors_nh: f64 = share.iter().zip(&bodies).map(|(s, b)| s * s * b).sum();
    // Current in every port for one ampere round the loop.
    let mut amps = vec![0.0; ports.len()];
    for (hops, s) in loops.iter().zip(&share) {
        for p in hops.iter().flatten() {
            amps[*p] += s;
        }
    }
    let part_of = |p: usize| -> f64 {
        amps[p]
            * (0..ports.len())
                .map(|q| amps[q] * fast.nanohenries[p][q])
                .sum::<f64>()
    };
    let mut pieces: Vec<Piece> = Vec::new();
    for (h, port) in hops.iter().zip(&port_of) {
        let Some(p) = *port else { continue };
        let net = name(h.net);
        match pieces.iter_mut().find(|x| x.net == net) {
            Some(x) => x.nanohenries += part_of(p),
            None => pieces.push(Piece {
                net,
                nanohenries: part_of(p),
            }),
        }
    }
    pieces.sort_by(|a, b| b.nanohenries.total_cmp(&a.nanohenries));
    let sum = |of: &[Vec<f64>], branch: usize| -> f64 {
        of.iter().zip(&amps).map(|(v, a)| v[branch] * a).sum()
    };
    let branches = fast.amps[0].len();
    let flat = branches - metal.risers.len();
    let in_vias = (flat..branches)
        .map(|b| sum(&fast.amps, b) * sum(&fast.flux, b))
        .sum();
    let milliohms = 1e3
        * (0..ports.len())
            .flat_map(|a| (0..ports.len()).map(move |b| (a, b)))
            .map(|(a, b)| amps[a] * amps[b] * fast.ohms[a][b])
            .sum::<f64>();

    // Current along both directions of every node, then as a coarser picture.
    let g = metal.grid;
    let mut along = vec![[0.0_f64; 2]; metal.nodes.len()];
    let links = metal.links.len();
    for b in 0..flat {
        let link = &metal.links[b % links];
        let i = sum(&fast.amps, b) / 2.0;
        for node in [link.from, link.to] {
            along[node as usize][usize::from(!link.along_x)] += i;
        }
    }
    let fold = g.nx.max(g.ny).div_ceil(90).max(1);
    let (columns, rows) = (g.nx.div_ceil(fold), g.ny.div_ceil(fold));
    let mut layers: Vec<(usize, Vec<f64>)> = Vec::new();
    for (node, i) in metal.nodes.iter().zip(&along) {
        let density = i[0].hypot(i[1]) / g.pitch;
        let layer = node.layer as usize;
        if layers.last().map_or(true, |x| x.0 != layer) {
            layers.push((layer, vec![0.0; columns * rows]));
        }
        if let Some((_, cells)) = layers.last_mut() {
            let cell = &mut cells[node.y as usize / fold * columns + node.x as usize / fold];
            *cell = cell.max((density * 1e4).round() / 1e4);
        }
    }
    layers.retain(|(_, cells)| cells.iter().any(|c| *c > 0.005));
    let middle = [0, 1].map(|k| pads.iter().map(|p| p.at[k]).sum::<f64>() / pads.len() as f64);
    Ok(LoopCopper {
        nanohenries: 1.0 / all - capacitors_nh,
        in_vias,
        capacitors_nh,
        capacitors: placed
            .capacitors
            .iter()
            .enumerate()
            .map(|(k, c)| CapacitorShare {
                part: c.part.clone(),
                nanohenries: between(k, k),
                share: share[k],
            })
            .collect(),
        pieces,
        milliohms,
        grid_mm: g.pitch,
        map: FlowMap {
            origin: g.origin,
            pitch: g.pitch * fold as f64,
            columns,
            layers,
        },
        middle,
    })
}

/// What the switching node does when the current changes over. Low and high ends of what is likely.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Ringing {
    pub megahertz: [f64; 2],
    /// Above ground, on a rail of `rail_volts`.
    pub peak_volts: [f64; 2],
    pub rail_volts: f64,
}

/// What isn't on the board: how fast the switches are and what they weigh the node down with.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Switches {
    pub edge_ns: [f64; 2],
    pub node_pf: [f64; 2],
    /// Inside the packages.
    pub bodies_nh: [f64; 2],
    pub edge_assumed: bool,
    pub node_assumed: bool,
}

impl Switches {
    /// Typical figures where nothing is given.
    fn new(doc: &SchematicDocument, stage: &Stage, bodies_nh: f64, given: &Given) -> Self {
        let in_chip = |part: &str| {
            doc.components
                .iter()
                .filter(|c| c.part == part)
                .all(|c| ComponentClass::classify(c) != ComponentClass::Mosfet)
        };
        let chip = in_chip(&stage.upper) && in_chip(&stage.lower);
        Self {
            edge_ns: given
                .edge_ns
                .map_or(if chip { [2.0, 8.0] } else { [5.0, 20.0] }, |e| [e, e]),
            node_pf: given
                .node_pf
                .map_or(if chip { [50.0, 300.0] } else { [150.0, 800.0] }, |c| {
                    [c, c]
                }),
            bodies_nh: [0.5 * bodies_nh, 1.5 * bodies_nh],
            edge_assumed: given.edge_ns.is_none(),
            node_assumed: given.node_pf.is_none(),
        }
    }

    /// The ends of the range, or its middle for a target.
    fn at(&self, end: End) -> (f64, f64, f64, f64) {
        let mid = |r: [f64; 2]| (r[0] * r[1]).sqrt();
        match end {
            End::Calm => (self.edge_ns[1], self.node_pf[0], self.bodies_nh[0], 0.6),
            End::Likely => (
                mid(self.edge_ns),
                mid(self.node_pf),
                mid(self.bodies_nh),
                0.75,
            ),
            End::Wild => (self.edge_ns[0], self.node_pf[1], self.bodies_nh[1], 0.9),
        }
    }

    /// Frequency in megahertz, and how far above the rail the node goes as a share of it.
    fn ring(&self, copper_nh: f64, end: End) -> (f64, f64) {
        let (edge, pf, bodies, kept) = self.at(end);
        let hertz = 1.0 / (2.0 * PI * ((copper_nh + bodies) * 1e-9 * pf * 1e-12).sqrt());
        (hertz / 1e6, kept * overshoot(hertz * edge * 1e-9))
    }

    /// The copper that keeps the likely peak within a share of the rail. 0 if even none would.
    fn most_copper(&self, share: f64) -> f64 {
        let (mut low, mut high) = (0.0, 200.0);
        if self.ring(1e-3, End::Likely).1 > share {
            return 0.0;
        }
        for _ in 0..60 {
            let mid = (low + high) / 2.0;
            if self.ring(mid, End::Likely).1 > share {
                high = mid;
            } else {
                low = mid;
            }
        }
        low
    }
}

#[derive(Debug, Clone, Copy)]
enum End {
    Calm,
    Likely,
    Wild,
}

/// How far a circuit without loss goes past a voltage that rises over `cycles` of its own ringing:
/// everything for a step, less for a slow edge. The most for any edge at least that long.
fn overshoot(cycles: f64) -> f64 {
    let x = PI * cycles;
    if x < PI / 2.0 {
        if x < 1e-9 {
            1.0
        } else {
            x.sin() / x
        }
    } else {
        1.0 / x
    }
}

/// What the user knows better than the usual figures.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Given {
    pub rail_volts: Option<f64>,
    pub edge_ns: Option<f64>,
    pub node_pf: Option<f64>,
}

impl Given {
    /// The same, or what is wrong with it.
    ///
    /// # Errors
    /// If a figure is not above zero.
    pub fn checked(self) -> Result<Self, String> {
        for (name, v) in [
            ("The voltage", self.rail_volts),
            ("The switching time", self.edge_ns),
            ("The capacitance of the switch node", self.node_pf),
        ] {
            if v.is_some_and(|v| !(v.is_finite() && v > 0.0)) {
                return Err(format!("{name} must be above zero"));
            }
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopVerdict {
    /// The worst of the range is within what the switches take.
    Good,
    /// Part of the range is not.
    Risky,
    /// Not even the best of the range is.
    Bad,
    /// There is no layout yet.
    Open,
}

/// Everything about one stage.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoopReport {
    pub stage: Stage,
    pub verdict: LoopVerdict,
    pub copper: Option<LoopCopper>,
    /// Why there is no `copper`.
    pub missing: Option<String>,
    pub switches: Switches,
    pub ringing: Option<Ringing>,
    /// The most the switches take, and the part it is known from.
    pub rating: Option<(f64, String)>,
    /// Copper to stay under.
    pub target_nh: Option<f64>,
    /// The answer, why, and what to do, in words.
    pub headline: String,
    pub because: String,
    pub todo: String,
    /// A resistor and a capacitor across the lower switch that would calm it, in ohms and farads.
    pub snubber: Option<(f64, f64)>,
}

/// Lowest voltage either switch is made for.
fn rating_of(doc: &SchematicDocument, stage: &Stage) -> Option<(f64, String)> {
    [&stage.upper, &stage.lower]
        .into_iter()
        .flat_map(|p| doc.components.iter().filter(move |c| c.part == *p))
        .filter_map(|c| Some((harvest_ratings(c).v_max_v?, c.part.clone())))
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

/// Solve the loop of a stage. None if `progress` says to stop.
pub fn inspect(
    doc: &SchematicDocument,
    copper: Option<&BoardCopper>,
    stage: &Stage,
    given: &Given,
    progress: &mut dyn FnMut(f64) -> bool,
) -> Option<LoopReport> {
    let layout = copper.map(|c| &c.layout);
    let placed = match layout {
        Some(layout) => Placed::new(doc, layout, stage)
            .map_err(|part| format!("{part} is not on the board yet"))
            .and_then(|p| match &p.nearest_mm {
                _ if !p.capacitors.is_empty() => Ok(p),
                Some((mm, part)) => Err(format!(
                    "The nearest capacitor between its rail and ground, {part}, is {mm:.0} {AWAY}"
                )),
                None if stage.capacitors.is_empty() => {
                    Err("The schematic has no capacitor between its rail and ground".to_string())
                }
                None => Err(format!(
                    "{} is not on the board yet",
                    stage.capacitors.join(", ")
                )),
            }),
        None => Err("There is no board yet".to_string()),
    };
    let bodies = placed.as_ref().map_or(1.0, |p| p.bodies_nh);
    let solved = match (layout, placed) {
        (Some(layout), Ok(p)) => solve(doc, layout, &p, progress),
        (_, Err(why)) => Err(why),
        (None, _) => Err(String::new()),
    };
    if matches!(&solved, Err(why) if why.is_empty()) {
        return None;
    }
    Some(judge(doc, stage, given, bodies, solved))
}

fn effort() -> Effort {
    Effort {
        coils: 0,
        cells: 30_000,
        finest_mm: 0.1,
    }
}

fn judge(
    doc: &SchematicDocument,
    stage: &Stage,
    given: &Given,
    bodies: f64,
    solved: Result<LoopCopper, String>,
) -> LoopReport {
    let switches = Switches::new(doc, stage, bodies, given);
    let rating = rating_of(doc, stage);
    let volts = given.rail_volts.filter(|v| *v > 0.0);
    let allowed = match (&rating, volts) {
        // A tenth is kept in hand.
        (Some((most, _)), Some(v)) => (0.9 * most / v - 1.0).max(0.0),
        _ => USUAL_OVERSHOOT,
    };
    let is_rated = rating.is_some() && volts.is_some();
    let (copper, missing) = match solved {
        Ok(c) => (Some(c), None),
        Err(why) => (None, Some(why)),
    };
    let ends = copper.as_ref().map(|c| {
        let nh = c.nanohenries + c.capacitors_nh;
        [switches.ring(nh, End::Calm), switches.ring(nh, End::Wild)]
    });
    let verdict = match ends {
        None if missing.as_deref().is_some_and(|m| m.contains(AWAY)) => LoopVerdict::Bad,
        None => LoopVerdict::Open,
        Some([calm, wild]) => {
            if wild.1 <= allowed {
                LoopVerdict::Good
            } else if calm.1 > allowed && is_rated {
                LoopVerdict::Bad
            } else if !is_rated
                && copper.as_ref().is_some_and(|c| {
                    switches
                        .ring(c.nanohenries + c.capacitors_nh, End::Likely)
                        .1
                        <= allowed
                })
            {
                LoopVerdict::Good
            } else {
                LoopVerdict::Risky
            }
        }
    };
    let capacitors = copper.as_ref().map_or(0.5, |c| c.capacitors_nh);
    let target = switches.most_copper(allowed) - capacitors;
    let snubber = copper.as_ref().map(|c| {
        let (_, pf, bodies, _) = switches.at(End::Likely);
        let nh = c.nanohenries + c.capacitors_nh + bodies;
        ((nh * 1e3 / pf).sqrt(), 3.0 * pf * 1e-12)
    });
    let ringing = ends.zip(volts).map(|([calm, wild], v)| Ringing {
        megahertz: [wild.0.min(calm.0), wild.0.max(calm.0)],
        peak_volts: [v * (1.0 + calm.1), v * (1.0 + wild.1)],
        rail_volts: v,
    });
    let mut out = LoopReport {
        stage: stage.clone(),
        verdict,
        copper,
        missing,
        switches,
        ringing,
        rating,
        target_nh: (target > 0.05).then_some(target),
        headline: String::new(),
        because: String::new(),
        todo: String::new(),
        snubber,
    };
    out.describe();
    out
}

impl LoopReport {
    fn describe(&mut self) {
        let target = self.target_nh.map(|t| format!("under {t:.1} nH"));
        let Some(copper) = &self.copper else {
            let missing = self.missing.as_deref().unwrap_or_default();
            self.headline = match &target {
                _ if self.verdict == LoopVerdict::Bad => "No capacitor near it".to_string(),
                Some(t) => format!("Keep this loop {t}"),
                None => "Not solved".to_string(),
            };
            self.because = format!("{missing}.");
            self.todo = format!(
                "Put a ceramic capacitor right at {}, with ground on the next layer.",
                self.beside()
            );
            return;
        };
        self.headline = match (self.verdict, &self.rating) {
            (LoopVerdict::Good, Some((v, part))) if self.ringing.is_some() => {
                format!("Stays within the {v} V of {part}")
            }
            (LoopVerdict::Good, _) => "Small enough".to_string(),
            (LoopVerdict::Bad, Some((v, part))) => format!("Rings beyond the {v} V of {part}"),
            _ => "May ring too high".to_string(),
        };
        let most = copper
            .pieces
            .first()
            .filter(|_| copper.pieces.len() > 1)
            .map_or_else(String::new, |p| {
                format!(", {:.1} nH of it on {}", p.nanohenries, p.net)
            });
        self.because = format!("Its copper is {:.1} nH{most}.", copper.nanohenries);
        if let Some(r) = &self.ringing {
            let _ = write!(
                self.because,
                " Estimate: rings at {:.0} to {:.0} MHz and peaks at {:.0} to {:.0} V on a rail of {} V.",
                r.megahertz[0], r.megahertz[1], r.peak_volts[0], r.peak_volts[1], r.rail_volts
            );
        }
        self.todo = match (self.verdict, target) {
            (LoopVerdict::Good, _) => match (&self.rating, &self.ringing) {
                (None, Some(r)) => {
                    format!(
                        "Check that {} can take {:.0} V.",
                        self.beside(),
                        r.peak_volts[1]
                    )
                }
                _ => String::new(),
            },
            (_, Some(t)) => format!("Bring its copper {t}."),
            (_, None) => {
                let ways = "Switch slower, or use a snubber";
                format!(
                    "{ways}: the leads of its parts alone ring too high for layout to settle it."
                )
            }
        };
    }

    /// The parts a capacitor belongs next to.
    fn beside(&self) -> String {
        if self.stage.upper == self.stage.lower {
            self.stage.upper.clone()
        } else {
            format!("{} and {}", self.stage.upper, self.stage.lower)
        }
    }
}

impl Fix {
    /// What to do, in words.
    #[must_use]
    pub fn describe(&self) -> String {
        match self.kind {
            FixKind::MoveCapacitor => format!("Move {} next to {}", self.what, self.beside),
            FixKind::AddCapacitor => format!("Add 100 nF next to {}", self.beside),
            FixKind::AddPlane => format!("Unbroken ground on {} under it", self.what),
        }
    }
}

/// Something that would make the loop smaller, already solved.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fix {
    pub kind: FixKind,
    /// The capacitor that moves, or the layer that gets a plane.
    pub what: String,
    /// The switch it goes next to.
    pub beside: String,
    pub nanohenries: f64,
    pub ringing: Option<Ringing>,
    pub verdict: LoopVerdict,
    /// Where it goes: pads of the capacitor, or the outline of the plane.
    pub outline: Vec<Vec<Point>>,
    pub layer: usize,
    pub map: FlowMap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FixKind {
    MoveCapacitor,
    AddCapacitor,
    AddPlane,
}

/// Room to try things in: the board near the loop.
fn nearby(layout: &BoardLayout, middle: Point, reach: f64) -> BoardLayout {
    let near = |p: Point| distance(p, middle) < reach;
    BoardLayout {
        tracks: layout
            .tracks
            .iter()
            .filter(|t| {
                let half = [(t.from[0] + t.to[0]) / 2.0, (t.from[1] + t.to[1]) / 2.0];
                distance(half, middle) < reach + distance(t.from, t.to) / 2.0
            })
            .cloned()
            .collect(),
        vias: layout.vias.iter().filter(|v| near(v.at)).cloned().collect(),
        pads: layout
            .pads
            .iter()
            .filter(|p| distance(p.at, middle) < reach + p.reach())
            .cloned()
            .collect(),
        fills: Vec::new(),
        ..layout.clone()
    }
}

/// A track of this net and width can go here without coming too close to anything.
fn is_clear(local: &mut BoardLayout, net: usize, layer: usize, [a, b]: [Point; 2], w: f64) -> bool {
    let blocked = |p: &Pad| {
        p.net != Some(net)
            && p.layers.contains(&layer)
            && (p.contains(a, CLEARANCE_MM) || p.contains(b, CLEARANCE_MM))
    };
    if local.pads.iter().any(blocked) {
        return false;
    }
    local.tracks.push(Track {
        net,
        layer,
        from: a,
        to: b,
        width: w,
        source: usize::MAX,
    });
    let room = room_for(local, &[local.tracks.len() - 1], CLEARANCE_MM);
    local.tracks.pop();
    room.map_or(true, |r| r.width >= w - 1e-9)
}

const VIA_SIZE_MM: f64 = 0.6;
const VIA_DRILL_MM: f64 = 0.3;

/// Up to two vias beside a pad, with the track to them.
fn add_vias(layout: &mut BoardLayout, local: &mut BoardLayout, pad: &Pad) -> usize {
    let (Some(net), Some(&layer)) = (pad.net, pad.layers.first()) else {
        return 0;
    };
    let last = layout.layers.len() - 1;
    let mut found = 0;
    for k in 0..16 {
        let (s, c) = (f64::from(k) * PI / 8.0).sin_cos();
        // Just outside the pad in this direction.
        let edge = (1..200)
            .map(|n| f64::from(n) * 0.05)
            .find(|r| !pad.contains([pad.at[0] + r * c, pad.at[1] + r * s], 0.0));
        let r = edge.unwrap_or(0.0) + VIA_SIZE_MM / 2.0;
        let at = [pad.at[0] + r * c, pad.at[1] + r * s];
        let far = layout
            .vias
            .iter()
            .all(|v| v.net != net || distance(v.at, at) > VIA_SIZE_MM + 0.1);
        let on_pad = local.pads.iter().any(|p| p.contains(at, 0.1));
        if !far || on_pad || !(0..=last).all(|l| is_clear(local, net, l, [at, at], VIA_SIZE_MM)) {
            continue;
        }
        let via = Via {
            net,
            at,
            size: VIA_SIZE_MM,
            drill: VIA_DRILL_MM,
            layers: (0, last),
        };
        let track = Track {
            net,
            layer,
            from: pad.at,
            to: at,
            width: VIA_SIZE_MM,
            source: usize::MAX,
        };
        for l in [&mut *layout, &mut *local] {
            l.vias.push(via.clone());
            l.tracks.push(track.clone());
        }
        found += 1;
        if found == 2 {
            break;
        }
    }
    found
}

/// A way for a track between two pads, straight or around one corner near the second.
fn route(local: &mut BoardLayout, from: &Pad, to: &Pad, layer: usize) -> Option<Vec<Track>> {
    let net = from.net?;
    let thin = |p: &Pad| 2.0 * p.half()[0].min(p.half()[1]);
    let width = thin(from).min(thin(to)).clamp(0.2, 1.5);
    let track = |a: Point, b: Point| Track {
        net,
        layer,
        from: a,
        to: b,
        width,
        source: usize::MAX,
    };
    if is_clear(local, net, layer, [from.at, to.at], width) {
        return Some(vec![track(from.at, to.at)]);
    }
    let mut corners: Vec<Point> = Vec::new();
    for r in [0.6, 1.0, 1.6, 2.4] {
        for k in 0..8 {
            let (s, c) = (f64::from(k) * PI / 4.0).sin_cos();
            corners.push([to.at[0] + r * c, to.at[1] + r * s]);
        }
    }
    let long = |p: &Point| distance(from.at, *p) + distance(*p, to.at);
    corners.sort_by(|a, b| long(a).total_cmp(&long(b)));
    let corner = corners.into_iter().find(|&p| {
        is_clear(local, net, layer, [p, to.at], width)
            && is_clear(local, net, layer, [from.at, p], width)
    })?;
    Some(vec![track(from.at, corner), track(corner, to.at)])
}

/// Put a capacitor of two pads as close as it fits to where the current leaves and comes back.
/// Gives its pads there, with the tracks to them.
fn fit(
    local: &mut BoardLayout,
    pads: [&Pad; 2],
    [out, home]: [&Pad; 2],
    own: &str,
    planes: &[Fill],
) -> Option<(f64, [Pad; 2], Vec<Track>)> {
    let layer = *out.layers.first()?;
    if out.hole > 0.0 || !home.layers.contains(&layer) {
        return None; // on opposite sides there is no "next to"
    }
    let back = layer > 0;
    let pivot = [0, 1].map(|k| (pads[0].at[k] + pads[1].at[k]) / 2.0);
    let centre = [0, 1].map(|k| (out.at[k] + home.at[k]) / 2.0);
    let mut spots: Vec<(f64, Point, f64)> = Vec::new();
    for x in -20..=20 {
        for y in -20..=20 {
            let to = [
                centre[0] + f64::from(x) * 0.4,
                centre[1] + f64::from(y) * 0.4,
            ];
            for turn in [0.0, 90.0, 180.0, 270.0] {
                let [a, b] = pads.map(|p| p.moved(pivot, to, turn).at);
                spots.push((distance(a, out.at) + distance(b, home.at), to, turn));
            }
        }
    }
    spots.sort_by(|a, b| a.0.total_cmp(&b.0));
    let others: Vec<[Point; 4]> = local
        .footprints
        .iter()
        .filter(|f| f.back == back && f.reference != own)
        .map(|f| f.corners)
        .collect();
    for (cost, to, turn) in spots {
        let placed = pads.map(|p| p.moved(pivot, to, turn));
        let corners: Vec<Point> = placed.iter().flat_map(Pad::rim).collect();
        let hits = |c: &[Point; 4]| {
            corners.iter().any(|p| is_inside(c, *p)) || c.iter().any(|p| distance(*p, to) < 0.5)
        };
        if others.iter().any(hits) {
            continue;
        }
        let clear = |local: &mut BoardLayout| {
            placed.iter().all(|p| {
                let Some(net) = p.net else { return false };
                // Its middle line, as a track as wide as its shorter side.
                let rim = p.rim();
                let long = usize::from(p.half()[1] > p.half()[0]);
                let ends = if long == 0 {
                    [rim[1], rim[2]]
                } else {
                    [rim[3], rim[4]]
                };
                let thin = p.half()[0].min(p.half()[1]);
                let whole = distance(ends[0], ends[1]).max(1e-6);
                let cut = |a: Point, b: Point| {
                    [0, 1].map(|k| a[k] + (b[k] - a[k]) * (thin / whole).min(0.5))
                };
                let line = [cut(ends[0], ends[1]), cut(ends[1], ends[0])];
                is_clear(local, net, layer, line, 2.0 * thin)
            })
        };
        if !clear(local) {
            continue;
        }
        let mut tracks = Vec::new();
        for (p, q) in [(&placed[0], out), (&placed[1], home)] {
            tracks.extend(route(local, p, q, layer).into_iter().flatten());
        }
        let is_led = |p: &Pad| tracks.iter().any(|t| Some(t.net) == p.net);
        // Ground can also be reached through a plane.
        let through = |p: &Pad| {
            let under = |f: &&Fill| Some(f.net) == p.net && f.layer != layer;
            planes
                .iter()
                .filter(under)
                .any(|f| is_inside(&f.outline, p.at))
                && add_vias(&mut local.clone(), &mut local.clone(), p) > 0
        };
        if is_led(&placed[0]) && (is_led(&placed[1]) || through(&placed[1])) {
            return Some((cost, placed, tracks));
        }
    }
    None
}

/// Changes to the board that would make a loop smaller, each solved like the board itself, best
/// first. Only those that help by a tenth or more. Nothing is written anywhere.
pub fn improve(
    doc: &SchematicDocument,
    copper: &BoardCopper,
    report: &LoopReport,
    given: &Given,
    progress: &mut dyn FnMut(f64) -> bool,
) -> Option<Vec<Fix>> {
    let layout = &copper.layout;
    let now = report.copper.as_ref();
    let Ok(placed) = Placed::new(doc, layout, &report.stage) else {
        return Some(Vec::new());
    };
    let Some((_, out, home)) = nearest(layout, &placed.rail.1, &placed.back.1) else {
        return Some(Vec::new());
    };
    // Chips have several pins to choose from.
    let mut ways: Vec<[&Pad; 2]> = placed
        .rail
        .1
        .iter()
        .flat_map(|&a| placed.back.1.iter().map(move |&b| [a, b]))
        .map(|w| w.map(|p| &layout.pads[p]))
        .collect();
    ways.sort_by(|a, b| distance(a[0].at, a[1].at).total_cmp(&distance(b[0].at, b[1].at)));
    ways.truncate(4);
    let (out, home) = (&layout.pads[out], &layout.pads[home]);
    let mut tries: Vec<Try> = Vec::new();
    let reach = 14.0 + MARGIN_MM;
    let side = out.layers.first().copied().unwrap_or(0);

    // The capacitor that carries the most, right at the switches, and else one more there.
    let first = now
        .into_iter()
        .flat_map(|n| &n.capacitors)
        .max_by(|a, b| a.share.total_cmp(&b.share))
        .and_then(|c| placed.capacitors.iter().position(|p| p.part == c.part));
    let mut capacitor = |kind: FixKind, pads: [&Pad; 2], part: String| {
        let mut changed = layout.clone();
        if kind == FixKind::MoveCapacitor {
            changed.pads.iter_mut().for_each(|p| {
                if p.reference == part {
                    p.net = None;
                    p.reference = String::new();
                }
            });
        }
        let mut local = nearby(&changed, out.at, reach);
        local
            .pads
            .retain(|p| p.net.is_some() || !p.reference.is_empty());
        let best = ways
            .iter()
            .filter_map(|&way| fit(&mut local, pads, way, &part, &layout.fills))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, new, tracks)) = best else {
            return;
        };
        let mut then = placed.clone();
        let outline: Vec<Vec<Point>> = new.iter().flat_map(Pad::shape).collect();
        changed.tracks.extend(tracks);
        let at = changed.pads.len();
        changed.pads.extend(new.clone());
        local.pads.extend(new.clone());
        for p in &new {
            if p.net == home.net {
                add_vias(&mut changed, &mut local, p);
            }
        }
        let c = Capacitor {
            part: part.clone(),
            rail: vec![at],
            back: vec![at + 1],
        };
        then.capacitors.retain(|p| p.part != part);
        then.capacitors.insert(0, c);
        then.capacitors.truncate(MOST_CAPACITORS);
        tries.push((kind, part, changed, then, outline, side));
    };
    if let Some(c) = first.map(|k| &placed.capacitors[k]) {
        let small = |p: usize| layout.pads[p].hole == 0.0;
        if c.rail.len() == 1 && c.back.len() == 1 && small(c.rail[0]) && small(c.back[0]) {
            let mut pads = [&layout.pads[c.rail[0]], &layout.pads[c.back[0]]].map(Clone::clone);
            for p in &mut pads {
                p.layers = vec![side];
            }
            capacitor(FixKind::MoveCapacitor, [&pads[0], &pads[1]], c.part.clone());
        }
    }
    if let (Some(rail), Some(back)) = (out.net, home.net) {
        // 0603, which comes with 100 nF for up to 50 V.
        let new = [(-0.8, rail), (0.8, back)]
            .map(|(x, net)| Pad::rectangle("+C", net, [x, 0.0], side, [0.4, 0.45]));
        capacitor(FixKind::AddCapacitor, [&new[0], &new[1]], "+C".to_string());
    }

    // Ground under the loop, on the layer next to it.
    let next = if side == 0 { 1 } else { side - 1 };
    if let Some(back) = home
        .net
        .filter(|_| layout.layers.len() > 1 && now.is_some())
    {
        let loop_pads: Vec<&Pad> = placed
            .capacitors
            .iter()
            .take(2)
            .flat_map(|c| c.rail.iter().chain(&c.back))
            .chain(&placed.rail.1)
            .chain(&placed.back.1)
            .map(|&p| &layout.pads[p])
            .collect();
        let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in &loop_pads {
            for k in 0..2 {
                low[k] = low[k].min(p.at[k] - p.reach() - 1.5);
                high[k] = high[k].max(p.at[k] + p.reach() + 1.5);
            }
        }
        let covered = |p: Point| {
            layout
                .fills
                .iter()
                .any(|f| f.net == back && f.layer == next && is_inside(&f.outline, p))
        };
        // Tracks and zones of other nets would cut the plane up.
        let taken = |p: Point| {
            let track = |t: &Track| {
                t.net != back
                    && t.layer == next
                    && off_line(p, t.from, t.to) < t.width / 2.0 + PLANE_GAP_MM
            };
            let fill = |f: &Fill| f.net != back && f.layer == next && is_inside(&f.outline, p);
            layout.tracks.iter().any(track) || layout.fills.iter().any(fill)
        };
        let (mut open, mut cut) = (0, 0);
        for i in 0..10 {
            for j in 0..10 {
                let at =
                    |k: usize, n: i32| low[k] + (high[k] - low[k]) * (f64::from(n) + 0.5) / 10.0;
                let p = [at(0, i), at(1, j)];
                open += i32::from(!covered(p));
                cut += i32::from(taken(p));
            }
        }
        if open > 30 && cut < 10 {
            let outline = vec![low, [high[0], low[1]], high, [low[0], high[1]]];
            let mut changed = layout.clone();
            let mut local = nearby(layout, out.at, reach);
            changed.fills.push(Fill {
                net: back,
                layer: next,
                outline: outline.clone(),
            });
            let grounds: Vec<&Pad> = loop_pads
                .iter()
                .copied()
                .filter(|p| p.net == Some(back))
                .collect();
            let mut joined = 0;
            for p in grounds {
                joined += if p.hole > 0.0 {
                    1
                } else {
                    add_vias(&mut changed, &mut local, p).min(1)
                };
            }
            if joined >= 2 {
                tries.push((
                    FixKind::AddPlane,
                    layout.layers[next].name.clone(),
                    changed,
                    placed.clone(),
                    vec![outline],
                    next,
                ));
            }
        }
    }

    let count = tries.len().max(1);
    let mut fixes = Vec::new();
    #[allow(clippy::cast_precision_loss)]
    for (k, (kind, what, changed, then, outline, layer)) in tries.into_iter().enumerate() {
        let share = |f: f64| (k as f64 + f) / count as f64;
        let solved = match solve(doc, &changed, &then, &mut |f| progress(share(f))) {
            Err(why) if why.is_empty() => return None,
            Err(_) => continue,
            Ok(s) => s,
        };
        // Capacitors count as well: a smaller one next to the switches may beat the copper of a large one.
        let whole = |c: &LoopCopper| c.nanohenries + c.capacitors_nh;
        if now.is_some_and(|now| whole(&solved) > 0.9 * whole(now)) {
            continue;
        }
        let nanohenries = solved.nanohenries;
        let map = solved.map.clone();
        let then = judge(doc, &report.stage, given, then.bodies_nh, Ok(solved));
        fixes.push(Fix {
            kind,
            what,
            beside: report.beside(),
            nanohenries,
            ringing: then.ringing,
            verdict: then.verdict,
            outline,
            layer,
            map,
        });
    }
    fixes.sort_by(|a, b| a.nanohenries.total_cmp(&b.nanohenries));
    Some(fixes)
}

/// Voltage of the rail a stage switches, if its name or a source across it says so.
#[must_use]
pub fn rail_volts(doc: &SchematicDocument, stage: &Stage) -> Option<f64> {
    crate::supply_names::named_supplies(doc)
        .into_iter()
        .find(|(net, _)| *net == stage.rail)
        .and_then(|(_, v)| v)
        .or_else(|| {
            // A source across it says it as well.
            parts_on(doc, stage.rail)
                .into_iter()
                .filter(|c| ComponentClass::classify(c) == ComponentClass::Source)
                .filter(|c| pins_of(doc, c).any(|p| p.net.is_some_and(|n| is_ground(doc, n))))
                .find_map(|c| {
                    let text = c.value.trim().trim_start_matches("dc").trim();
                    probio_core::value::parse_kicad_component_value(text, false)
                        .ok()
                        .map(|v| v.value.abs())
                        .filter(|v| *v > 0.0)
                })
        })
}

#[cfg(test)]
mod tests {
    use super::overshoot;

    /// A coil and a capacitor without loss behind a voltage that rises in `cycles` of their period.
    fn stepped(cycles: f64) -> f64 {
        let (steps, tau) = (20_000_u32, std::f64::consts::TAU);
        let dt = (cycles + 1.5) / f64::from(steps);
        let (mut v, mut dv, mut most) = (0.0, 0.0, 0.0_f64);
        for k in 0..steps {
            let from = (f64::from(k) * dt / cycles.max(1e-9)).min(1.0);
            dv += tau * tau * (from - v) * dt;
            v += dv * dt;
            most = most.max(v - 1.0);
        }
        most
    }

    #[test]
    fn overshoot_is_what_a_circuit_does() {
        for cycles in [0.01, 0.1, 0.3, 0.5] {
            let (ours, real) = (overshoot(cycles), stepped(cycles));
            assert!((ours - real).abs() < 0.01, "{cycles}: {ours} {real}");
        }
        // Longer edges may end anywhere in a cycle. Never more than this.
        for k in 5..60 {
            let cycles = f64::from(k) / 10.0;
            assert!(stepped(cycles) <= overshoot(cycles) + 0.01, "{cycles}");
        }
    }
}
