//! The board around a change of layers, solved in three dimensions: the via or both vias of a pair with
//! their tracks, planes, openings and ground vias as they are on the board.

use std::f64::consts::TAU;
use std::fmt::Write;
use std::sync::{Arc, PoisonError};

use probio_field::ports::{line, Circuit, Matrix};
use probio_field::waves::{Laminate, Waves};
use probio_field::Complex64;
use probio_kicad::layout::{distance, is_inside, BoardLayout, Fill, Point};
use serde::Serialize;

use probio_wave::{clip, Body, Port, Reduced, Shape, Window};

use super::channel::{loose, Through};
use super::holes::{barrel_of, laminate, Crossing};
use super::impedance::{Slicer, USUAL_FOIL};
use super::route::Route;
use super::wiring::USUAL_PERMITTIVITY;
use super::{BoardCopper, PLATING_MM};

/// From the vias to the sides of the window, and how coarse the mesh is, in the order they are tried.
const TRIES: [(f64, f64); 3] = [(2.0, 1.0), (1.6, 1.4), (1.2, 1.8)];
/// Of the factor. A computer with 8 GB has room for this beside everything else.
const MOST_BYTES: usize = 400_000_000;
const MOST_UNKNOWNS: usize = 220_000;
/// Ports stay this far from the sides.
const RIM_MM: f64 = 0.35;
/// A shorter track beside the via has no field of its own.
const SHORTEST_LEAD_MM: f64 = 0.15;
/// Tracks in the window are looked at so often.
const LOOK_MM: f64 = 0.1;
/// Air above and below the board, by distance from it.
const AIR_MM: [f64; 3] = [0.1, 0.4, 1.1];
/// Middle of what is solved for, and solutions for each port.
const MIDDLE_GHZ: f64 = 15.0;
const ROUNDS: usize = 8;

/// The same change of layers of one net, or of both halves of a pair.
pub(super) struct Transition<'a> {
    pub sides: Vec<(Crossing, &'a Route)>,
    pub is_drilled: bool,
}

pub(super) type Key = Vec<usize>;
/// What was solved, or why it was not.
pub(super) type Found = Result<Arc<Passage>, &'static str>;

impl Transition<'_> {
    pub fn key(&self) -> Key {
        let of = |c: &Crossing| [c.via, c.layers[0], c.layers[1]];
        let sides = self.sides.iter().flat_map(|s| of(&s.0));
        sides.chain([usize::from(self.is_drilled)]).collect()
    }
}

/// What a window does between the places of its vias: ports where its tracks come in, then where they go out.
/// The channel has the tracks up to the vias, so the pieces in the window are taken off again.
#[derive(Debug)]
pub struct Passage {
    seen: Reduced,
    /// Tracks in the window by port.
    leads: Vec<Vec<(Arc<Waves>, f64)>>,
    pub unknowns: usize,
    pub triangles: usize,
}

impl Passage {
    /// Nets that go through it.
    #[must_use]
    pub fn lanes(&self) -> usize {
        self.leads.len() / 2
    }

    #[must_use]
    pub fn admittance(&self, s: Complex64) -> Option<Matrix> {
        let ports = self.leads.len();
        let extra: usize = self.leads.iter().map(|l| l.len().max(1) - 1).sum();
        let mut circuit = Circuit::new(2 * ports + extra);
        let inner: Vec<usize> = (ports..2 * ports).collect();
        circuit.add(&self.seen.impedance(s)?.inverse()?, &inner);
        let mut next = 2 * ports;
        for (p, lead) in self.leads.iter().enumerate() {
            let mut from = p;
            for (i, (waves, mm)) in lead.iter().enumerate() {
                let to = if i + 1 == lead.len() {
                    ports + p
                } else {
                    next += 1;
                    next - 1
                };
                let (z, y) = waves.at(s);
                circuit.add(&line(&z, &y, -mm)?, &[from, to]);
                from = to;
            }
        }
        circuit
            .seen_from(&(0..ports).collect::<Vec<_>>())?
            .inverse()
    }
}

fn circle(at: Point, radius: f64, corners: u32) -> Vec<Point> {
    // As much area as the circle.
    let turn = TAU / f64::from(corners);
    let r = radius * (turn / turn.sin()).sqrt();
    (0..corners)
        .map(|k| ((f64::from(k) + 0.5) * turn).sin_cos())
        .map(|(sin, cos)| [at[0] + r * cos, at[1] + r * sin])
        .collect()
}

/// A track from one point to another. Rounded at its end, if it goes on.
fn strip(from: Point, to: Point, width: f64) -> Vec<Point> {
    let long = distance(from, to).max(1e-9);
    let across = [
        -(to[1] - from[1]) / long * width / 2.0,
        (to[0] - from[0]) / long * width / 2.0,
    ];
    let at = |p: Point, k: f64| [p[0] + k * across[0], p[1] + k * across[1]];
    vec![at(from, -1.0), at(to, -1.0), at(to, 1.0), at(from, 1.0)]
}

/// An outline without the corners that move it by less than `off` at their place.
fn simpler(outline: &[Point], off: &dyn Fn(Point) -> f64) -> Vec<Point> {
    let n = outline.len();
    let mut out = Vec::new();
    let mut at = 0;
    while at < n {
        out.push(outline[at]);
        let a = outline[at];
        let mut next = at + 1;
        while next < n {
            let b = outline[(next + 1) % n];
            let long = distance(a, b);
            let is_near = |p: &Point| {
                let area = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
                let along = (b[0] - a[0]) * (p[0] - a[0]) + (b[1] - a[1]) * (p[1] - a[1]);
                long > 1e-6 && area.abs() / long < off(*p) && (0.0..=long * long).contains(&along)
            };
            if !outline[at + 1..=next].iter().all(is_near) {
                break;
            }
            next += 1;
        }
        at = next;
    }
    out
}

/// Depths of all levels, and what is between them.
struct Levels {
    depths: Vec<f64>,
    between: Vec<Option<usize>>,
    laminates: Vec<Laminate>,
    /// Levels of both faces of each copper layer.
    faces: Vec<(usize, usize)>,
}

impl Levels {
    fn new(layout: &BoardLayout, fineness: f64) -> Self {
        let usual = laminate(layout);
        let layers = &layout.layers;
        let mut out = Self {
            depths: Vec::new(),
            between: Vec::new(),
            laminates: Vec::new(),
            faces: Vec::new(),
        };
        let thick = |k: usize| layers[k].thickness_mm.max(0.01);
        let top = layers[0].depth_mm - thick(0) / 2.0;
        out.depths.extend(AIR_MM.iter().rev().map(|a| top - a));
        out.depths.push(top);
        out.between = vec![None; AIR_MM.len()];
        for k in 0..layers.len() {
            let face = out.depths.len() - 1;
            out.faces.push((face, face + 1));
            out.depths.push(out.depths[face] + thick(k));
            let Some(below) = layers.get(k + 1) else {
                out.between.push(None);
                break;
            };
            // Next to the first and last layer is air, and resin next to the others.
            out.between.push((k > 0).then_some(k));
            let of = layers[k].below;
            out.laminates.push(Laminate {
                permittivity: of.map_or(USUAL_PERMITTIVITY, |d| d.permittivity),
                loss_tangent: of.map_or(usual.loss_tangent, |d| d.loss_tangent),
                ..usual
            });
            let from = out.depths[face + 1];
            let gap = (below.depth_mm - thick(k + 1) / 2.0 - from).max(0.02);
            let count = if gap < 0.07 {
                1.0
            } else {
                (gap / (0.3 * fineness)).ceil().max(2.0)
            };
            let mut i = 1.0;
            while i <= count {
                out.depths.push(from + gap * i / count);
                out.between.push(Some(k));
                i += 1.0;
            }
        }
        let bottom = out.depths[out.depths.len() - 1];
        out.depths.extend(AIR_MM.iter().map(|a| bottom + a));
        out.between.extend(AIR_MM.map(|_| None));
        out
    }

    /// The level nearest to a depth.
    fn at(&self, depth: f64) -> usize {
        let far = |k: &usize| (self.depths[*k] - depth).abs();
        (0..self.depths.len())
            .min_by(|a, b| far(a).total_cmp(&far(b)))
            .unwrap_or(0)
    }
}

/// Part of a track on the way from the via.
#[derive(Clone, Copy)]
struct Piece {
    track: usize,
    from: Point,
    to: Point,
}

/// The way from a crossing on its layer, up to some length.
fn lead_of(way: &Route, c: &Crossing, is_out: bool, most: f64) -> Vec<Piece> {
    let layer = c.layers[usize::from(is_out)];
    let mut done = 0.0;
    let before = way
        .steps
        .iter()
        .take_while(|s| {
            done += s.mm();
            done <= c.mm + 1e-6
        })
        .count();
    let steps: Vec<Piece> = if is_out {
        way.steps[before..]
            .iter()
            .take_while(|s| s.layer == layer)
            .map(|s| Piece {
                track: s.track,
                from: s.from,
                to: s.to,
            })
            .collect()
    } else {
        way.steps[..before]
            .iter()
            .rev()
            .take_while(|s| s.layer == layer)
            .map(|s| Piece {
                track: s.track,
                from: s.to,
                to: s.from,
            })
            .collect()
    };
    let mut left = most;
    let mut out = Vec::new();
    for mut p in steps {
        let long = distance(p.from, p.to);
        if left < 1e-3 {
            break;
        }
        if long > left {
            let k = left / long;
            p.to = [0, 1].map(|a| p.from[a] + k * (p.to[a] - p.from[a]));
        }
        if long > 1e-3 {
            out.push(p);
        }
        left -= long;
    }
    out
}

/// Everything of the board that a window needs.
struct Drawing<'a> {
    layout: &'a BoardLayout,
    levels: Levels,
    /// Copper of planes in the window, and of what else is filled.
    fills: Vec<(&'a Fill, Vec<Point>)>,
    bodies: Vec<Body>,
    ports: Vec<Port>,
    leads: Vec<Vec<Piece>>,
    /// Where the mesh is fine: a line, half of its width, and the size there.
    fine: Vec<([Point; 2], f64, f64)>,
}

impl Drawing<'_> {
    fn is_plane(&self, layer: usize, p: Point) -> bool {
        self.fills
            .iter()
            .any(|(f, cut)| f.layer == layer && is_inside(cut, p))
    }

    /// The nearest planes above and below a line across a track, as levels of plane and track.
    fn planes_at(&self, layer: usize, ends: [Point; 2]) -> Vec<(usize, usize)> {
        let middle = [0, 1].map(|a| (ends[0][a] + ends[1][a]) / 2.0);
        let is_over = |l: &usize| {
            let all = [ends[0], middle, ends[1]];
            all.iter().all(|p| self.is_plane(*l, *p))
        };
        let faces = &self.levels.faces;
        let above = (0..layer)
            .rev()
            .find(is_over)
            .map(|l| (faces[l].1, faces[layer].0));
        let below = (layer + 1..faces.len())
            .find(is_over)
            .map(|l| (faces[l].0, faces[layer].1));
        above.into_iter().chain(below).collect()
    }

    /// Tracks from the via with a port at their end.
    fn add_lead(
        &mut self,
        c: &Crossing,
        way: &Route,
        is_out: bool,
        most: f64,
    ) -> Result<(), &'static str> {
        let layer = c.layers[usize::from(is_out)];
        let pad = self.layout.vias[c.via].size / 2.0;
        let mut most = most;
        let (pieces, port) = loop {
            let pieces = lead_of(way, c, is_out, most);
            let long: f64 = pieces.iter().map(|p| distance(p.from, p.to)).sum();
            let Some(last) = pieces.last().filter(|_| long > pad + SHORTEST_LEAD_MM) else {
                return Err("no track over a plane next to the via");
            };
            let end = strip(last.from, last.to, self.layout.tracks[last.track].width);
            let levels = self.planes_at(layer, [end[1], end[2]]);
            if !levels.is_empty() && distance(last.from, last.to) > 0.02 {
                let port = Port {
                    from: end[1],
                    to: end[2],
                    levels,
                };
                break (pieces, port);
            }
            most = long.min(most) - 0.1;
        };
        let faces = self.levels.faces[layer];
        let depth = |l: usize| self.levels.depths[l];
        let high = port
            .levels
            .iter()
            .map(|l| (depth(l.0) - depth(l.1)).abs())
            .fold(f64::INFINITY, f64::min);
        for (i, p) in pieces.iter().enumerate() {
            let width = self.layout.tracks[p.track].width;
            self.fine.push((
                [p.from, p.to],
                width / 2.0,
                (0.6 * width.min(high)).max(0.06),
            ));
            self.bodies.push(Body {
                outline: strip(p.from, p.to, width),
                holes: Vec::new(),
                levels: faces,
            });
            if let Some(next) = pieces.get(i + 1) {
                if distance(p.to, next.from) > 1e-3 {
                    self.bodies.push(Body {
                        outline: strip(p.to, next.from, width),
                        holes: Vec::new(),
                        levels: faces,
                    });
                }
                self.bodies.push(Body {
                    outline: circle(p.to, width / 2.0, 8),
                    holes: Vec::new(),
                    levels: faces,
                });
            }
        }
        self.ports.push(port);
        self.leads.push(pieces);
        Ok(())
    }

    fn add_via(&mut self, c: &Crossing, is_drilled: bool) {
        let layout = self.layout;
        let via = &layout.vias[c.via];
        let radius = via.drill / 2.0 + PLATING_MM;
        let barrel = barrel_of(layout, c, is_drilled).map(|d| self.levels.at(d));
        self.bodies.push(Body {
            outline: circle(via.at, radius, 16),
            holes: Vec::new(),
            levels: (barrel[0], barrel[1]),
        });
        for l in via.layers.0..=via.layers.1 {
            let faces = self.levels.faces[l];
            if faces.0 >= barrel[0] && faces.1 <= barrel[1] {
                self.bodies.push(Body {
                    outline: circle(via.at, via.size / 2.0, 16),
                    holes: Vec::new(),
                    levels: faces,
                });
            }
        }
        self.fine
            .push(([via.at; 2], via.size / 2.0, (0.8 * radius).max(0.08)));
    }

    /// Plated holes of the planes bring the current back.
    fn add_grounds(&mut self, low: Point, high: Point) {
        let is_near = |p: Point, r: f64| (0..2).all(|a| p[a] > low[a] + r && p[a] < high[a] - r);
        let layout = self.layout;
        let last = layout.layers.len() - 1;
        let vias = layout
            .vias
            .iter()
            .map(|v| (Some(v.net), v.at, v.drill, v.layers));
        let pads = layout
            .pads
            .iter()
            .filter(|p| p.hole > 0.0)
            .map(|p| (p.net, p.at, p.hole, (0, last)));
        for (net, at, hole, layers) in vias.chain(pads) {
            let radius = hole / 2.0 + PLATING_MM;
            let is_return = net.is_some_and(|n| self.fills.iter().any(|f| f.0.net == n));
            if !is_return || !is_near(at, radius + 0.02) {
                continue;
            }
            let faces = &self.levels.faces;
            self.bodies.push(Body {
                outline: circle(at, radius, 8),
                holes: Vec::new(),
                levels: (faces[layers.0].0, faces[layers.1].1),
            });
            self.fine.push(([at; 2], radius, (0.9 * radius).max(0.1)));
        }
    }
}

/// A window with its ports in order, and the tracks to them.
type Drawn = (Window, Vec<Vec<Piece>>);

fn draw(
    layout: &BoardLayout,
    what: &Transition,
    margin: f64,
    fineness: f64,
) -> Result<Drawn, &'static str> {
    let at: Vec<Point> = what.sides.iter().map(|s| layout.vias[s.0.via].at).collect();
    let low = [0, 1].map(|a| at.iter().map(|p| p[a]).fold(f64::INFINITY, f64::min) - margin);
    let high = [0, 1].map(|a| at.iter().map(|p| p[a]).fold(f64::NEG_INFINITY, f64::max) + margin);
    let own: Vec<usize> = what
        .sides
        .iter()
        .map(|s| layout.vias[s.0.via].net)
        .collect();
    // Openings near the vias are drawn as they are, the ones further away roughly.
    let off = |p: Point| {
        let far = at
            .iter()
            .map(|a| distance(*a, p))
            .fold(f64::INFINITY, f64::min);
        (0.01 + 0.03 * (far - 0.6).max(0.0)).min(0.05) * fineness
    };
    let fills = layout
        .fills
        .iter()
        .filter(|f| !own.contains(&f.net))
        .map(|f| (f, simpler(&clip(&f.outline, low, high), &off)))
        .filter(|f| f.1.len() > 2)
        .collect();
    let mut drawing = Drawing {
        layout,
        levels: Levels::new(layout, fineness),
        fills,
        bodies: Vec::new(),
        ports: Vec::new(),
        leads: Vec::new(),
        fine: Vec::new(),
    };
    for is_out in [false, true] {
        for (c, way) in &what.sides {
            drawing.add_lead(c, way, is_out, margin - RIM_MM)?;
        }
    }
    for (c, _) in &what.sides {
        drawing.add_via(c, what.is_drilled);
    }
    drawing.add_grounds(low, high);
    for (fill, outline) in std::mem::take(&mut drawing.fills) {
        drawing.bodies.push(Body {
            outline,
            holes: Vec::new(),
            levels: drawing.levels.faces[fill.layer],
        });
    }
    let fine = drawing.fine;
    let size = |p: Point| -> f64 {
        let of = |([a, b], half, least): &([Point; 2], f64, f64)| {
            least + 0.3 * (super::route::along(*a, *b, p).1 - half).max(0.0)
        };
        fine.iter().map(of).fold(0.5, f64::min) * fineness
    };
    let shape = Shape {
        low,
        high,
        levels: drawing.levels.depths,
        between: drawing.levels.between,
        laminates: drawing.levels.laminates,
        foil: USUAL_FOIL,
        bodies: drawing.bodies,
        ports: drawing.ports,
        is_open: true,
    };
    let window = Window::new(&shape, &size).ok_or("the copper around the via cannot be meshed")?;
    Ok((window, drawing.leads))
}

/// The lines that the channel takes a lead for.
fn lines_of(layout: &BoardLayout, slicer: &Slicer, lead: &[Piece]) -> Vec<(Arc<Waves>, f64)> {
    let mut out: Vec<(super::impedance::Shape, Arc<Waves>, f64)> = Vec::new();
    for p in lead {
        let long = distance(p.from, p.to);
        let count = (long / LOOK_MM).ceil();
        let mut k = 0.5;
        while k < count {
            let at = [0, 1].map(|a| p.from[a] + k / count * (p.to[a] - p.from[a]));
            let shape = slicer.beside(&layout.tracks[p.track], at, None, 0.0).0;
            if let Some(last) = out.last_mut().filter(|l| l.0 == shape) {
                last.2 += long / count;
            } else {
                let waves = slicer.waves(&shape);
                let waves = waves.unwrap_or_else(|| Arc::new(loose(None)));
                out.push((shape, waves, long / count));
            }
            k += 1.0;
        }
    }
    out.into_iter().map(|(_, waves, mm)| (waves, mm)).collect()
}

fn solve(
    layout: &BoardLayout,
    slicer: &Slicer,
    what: &Transition,
) -> Result<Passage, &'static str> {
    let mut last = "the copper around the via is too fine for the memory";
    for (margin, fineness) in TRIES {
        let (window, pieces) = match draw(layout, what, margin, fineness) {
            Ok(drawn) => drawn,
            Err(why) => {
                last = why;
                continue;
            }
        };
        if window.unknowns() > MOST_UNKNOWNS || window.cost().bytes > MOST_BYTES {
            continue;
        }
        let Some(seen) = window.reduce(TAU * MIDDLE_GHZ, ROUNDS) else {
            last = "the equations have no solution";
            continue;
        };
        let leads = pieces.iter().map(|l| lines_of(layout, slicer, l)).collect();
        let cost = window.unknowns();
        return Ok(Passage {
            seen,
            leads,
            unknowns: cost,
            triangles: window.triangles(),
        });
    }
    Err(last)
}

/// Solved once for each place of a board.
pub(super) fn passage(copper: &BoardCopper, slicer: &Slicer, what: &Transition) -> Found {
    let key = what.key();
    let known = || {
        copper
            .windows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    if let Some(found) = known().get(&key) {
        return found.clone();
    }
    let found = solve(&copper.layout, slicer, what).map(Arc::new);
    known().insert(key, found.clone());
    found
}

impl Through {
    /// Share of a wave that goes on through one lane of it, in 50 Ω.
    pub fn passes(&self, ghz: f64, lane: usize) -> Option<f64> {
        let s = Complex64::new(0.0, TAU * ghz);
        // A via by itself has one lane, also where it is one of a pair.
        let (y, lane) = match self {
            Self::Via(via) => (via.admittance(s)?, 0),
            // With its pieces of track, as it would be measured.
            Self::Window(of) => (of.seen.impedance(s)?.inverse()?, lane),
        };
        let s = probio_field::ports::scattering_of_y(&y, 50.0)?;
        Some(s[(y.size() / 2 + lane, lane)].norm())
    }
}

/// What the window around a via took and gave.
#[derive(Debug, Clone, Serialize)]
pub struct WindowReport {
    pub unknowns: usize,
    /// What is lost through it, in dB at 5 and 10 GHz.
    pub loss_db: Option<[f64; 2]>,
    /// Why there is none, so that the via counts as round.
    pub why_not: Option<&'static str>,
}

impl WindowReport {
    pub(super) fn new(found: &Found, lane: usize) -> Self {
        let of = found.as_ref().ok().map(|w| Through::Window(Arc::clone(w)));
        let loss = |ghz: f64| Some(-20.0 * of.as_ref()?.passes(ghz, lane)?.log10());
        Self {
            unknowns: found.as_ref().map_or(0, |w| w.unknowns),
            loss_db: loss(5.0).zip(loss(10.0)).map(|(a, b)| [a, b]),
            why_not: found.as_ref().err().copied(),
        }
    }
}

/// What the reader has to know about vias that were asked for in 3D.
pub(super) fn note<'a>(all: impl Iterator<Item = Option<&'a WindowReport>>) -> String {
    let all: Vec<_> = all.flatten().collect();
    let failed: Vec<_> = all.iter().filter_map(|w| w.why_not).collect();
    let mut out = match all.len() {
        0 => return "The net changes no layers, so nothing is solved in 3D.".into(),
        n => format!(
            "{} of {n} vias are solved in 3D, with the planes, openings and ground vias of the board. Copper of other signals is left out.",
            n - failed.len()
        ),
    };
    if let Some(why) = failed.first() {
        let _ = write!(out, " The others count as round vias: {why}.");
    }
    out
}
